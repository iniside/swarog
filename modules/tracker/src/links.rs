//! The comment and link ops (`trackerapi::Items::comment`, `link`, `unlink`), the item keys a
//! text mentions and the scope of projects a caller reads. Each op checks its caps, reads the item
//! (NotFound when unreadable), needs [`WRITE`] on its project, resolves `on_behalf_of` and, for an
//! item at the other end, reads that item too (NotFound when unreadable), before its one statement
//! (`link_schema.rs`). A mention links only items the writer reads, in the writing transaction. The kinds of
//! `DOC_LINK_PAIRS` are a document sync's own: link and unlink refuse them, and so the milestone kind, which only
//! `create_item`, `set_item_milestone` and the merge write.

use std::collections::{HashMap, HashSet};

use authzapi::{Actions, Principal};
use opsapi::Error;
use trackerapi::{
    Comment, Link, DOC_LINK_PAIRS, LINK_IMPLEMENTED_BY, LINK_KINDS, LINK_MILESTONE, LINK_PAIRS, MAX_COMMENT_BYTES,
    MAX_MENTIONS, MAX_REF_BYTES, OBJECT_ITEM, OBJECT_KINDS, OBJECT_LORE_REVISION, READ, SOURCE_MANUAL, WRITE,
};

use crate::commit_links::is_revision_ref;
use crate::item_store::ItemRow;
use crate::items::{check_handles, check_model, id_of, parse_key, purged, shown, Named, MAY_NOT_WRITE, UNKNOWN_ITEM};
use crate::link_store::{self, CommentRow, LinkRow, LinkWritten, Mentions, Scope, Writer};
use crate::members::UNKNOWN_USER_NAME;
use crate::service::{holds, internal, Projects};

pub(crate) const LINK_EXISTS: &str = "tracker: the item already has this link";
pub(crate) const NO_LINK: &str = "tracker: the item has no such link";
pub(crate) const SELF_LINK: &str = "to: an item may not link to itself";
pub(crate) const AUTOMATIC_LINK: &str =
    "kind: implemented-by is linked from pushes and merge requests only, part-of and addresses by a document sync only";
pub(crate) const MILESTONE_LINK: &str = "kind: milestone is set by create_item, set_item_milestone and the merge only";
pub(crate) const REVISION_REF: &str = "to: a lore-revision is <repository>:<signature>, 32 and 64 lowercase hex digits";

/// The arguments of a link or unlink after the identity.
pub(crate) struct LinkWrite {
    pub(crate) key: String,
    pub(crate) kind: String,
    pub(crate) to_kind: String,
    pub(crate) to: String,
    pub(crate) on_behalf_of: String,
    pub(crate) model: String,
}

/// The item keys `text` names, as project keys and numbers: a project key (`[A-Z]{2,10}`), a dash and
/// a number, with no ASCII letter or digit on either side; the first `cap` distinct ones ([`MAX_MENTIONS`] for
/// an item's text, `trackerapi::MAX_DOC_MENTIONS` for a document body).
pub(crate) fn mentioned(text: &str, cap: usize) -> (Vec<String>, Vec<i64>) {
    let bytes = text.as_bytes();
    let (mut keys, mut ns) = (Vec::new(), Vec::new());
    let mut seen = HashSet::new();
    let mut i = 0;
    while i < bytes.len() && keys.len() < cap {
        if !bytes[i].is_ascii_uppercase() || (i > 0 && bytes[i - 1].is_ascii_alphanumeric()) {
            i += 1;
            continue;
        }
        let start = i;
        while i < bytes.len() && bytes[i].is_ascii_uppercase() {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b'-' {
            continue;
        }
        let mut end = i + 1;
        while end < bytes.len() && bytes[end].is_ascii_digit() {
            end += 1;
        }
        let bounded = end == bytes.len() || !bytes[end].is_ascii_alphanumeric();
        if let (true, Some((project, n))) = (bounded, parse_key(&text[start..end])) {
            if seen.insert((project, n)) {
                keys.push(project.to_string());
                ns.push(n);
            }
        }
        i = end;
    }
    (keys, ns)
}

/// The from item of a link or unlink and its far end.
struct Target {
    item: ItemRow,
    project: String,
    /// The far end as stored: an item's id, else the value.
    to_id: String,
    /// The far item's project; empty for an external value.
    to_project: String,
    /// The far end as shown: an item's key, else the value.
    to: String,
    on_behalf_of: Option<Named>,
}

/// `"kind -> to_kind"` for every pair of [`LINK_PAIRS`].
fn allowed_pairs() -> String {
    LINK_PAIRS
        .iter()
        .map(|(kind, to)| format!("{kind} -> {to}"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Every cap of a link or unlink, checked before its first pool, authz or directory call; the
/// `to_kind` it names (an empty one is an item).
fn check_link(write: &LinkWrite) -> Result<&'static str, Error> {
    if !LINK_KINDS.contains(&write.kind.as_str()) {
        return Err(Error::invalid(format!("kind: not one of {}", LINK_KINDS.join(", "))));
    }
    if DOC_LINK_PAIRS.iter().any(|(_, kind, _)| *kind == write.kind) {
        return Err(Error::invalid(AUTOMATIC_LINK));
    }
    if write.kind == LINK_MILESTONE {
        return Err(Error::invalid(MILESTONE_LINK));
    }
    let to_kind = match write.to_kind.as_str() {
        "" => OBJECT_ITEM,
        given => match OBJECT_KINDS.iter().find(|kind| **kind == given) {
            Some(kind) => kind,
            None => {
                return Err(Error::invalid(format!(
                    "to_kind: not one of {}",
                    OBJECT_KINDS.join(", ")
                )))
            }
        },
    };
    if !LINK_PAIRS.contains(&(write.kind.as_str(), to_kind)) {
        return Err(Error::invalid(format!(
            "kind: with this to_kind not one of {}",
            allowed_pairs()
        )));
    }
    if write.to.is_empty() || write.to.len() > MAX_REF_BYTES {
        return Err(Error::invalid(format!("to: 1 to {MAX_REF_BYTES} bytes")));
    }
    if to_kind == OBJECT_LORE_REVISION && !is_revision_ref(&write.to) {
        return Err(Error::invalid(REVISION_REF));
    }
    check_model(&write.model)?;
    check_handles(&[("on_behalf_of", &write.on_behalf_of)])?;
    Ok(to_kind)
}

fn check_comment(body: &str, model: &str, on_behalf_of: &str) -> Result<(), Error> {
    if body.is_empty() || body.len() > MAX_COMMENT_BYTES {
        return Err(Error::invalid(format!("body: 1 to {MAX_COMMENT_BYTES} bytes")));
    }
    check_model(model)?;
    check_handles(&[("on_behalf_of", on_behalf_of)])
}

/// A user a comment or link stored: none is empty, a deleted one (`None` where one is always
/// stored, or a set `_deleted` mark) the deleted user.
pub(crate) fn person(handles: &HashMap<String, String>, id: &Option<String>, always: bool, deleted: bool) -> String {
    if deleted || (always && id.is_none()) {
        return UNKNOWN_USER_NAME.to_string();
    }
    shown(handles, id)
}

pub(crate) fn comment_of(row: CommentRow, handles: &HashMap<String, String>) -> Comment {
    Comment {
        author: person(handles, &row.author, true, false),
        on_behalf_of: person(handles, &row.on_behalf_of, false, row.on_behalf_of_deleted),
        id: row.id,
        model: row.model,
        body: row.body,
        created_at: row.created_at,
    }
}

pub(crate) fn link_of(row: LinkRow, handles: &HashMap<String, String>) -> Link {
    Link {
        created_by: person(handles, &row.created_by, true, false),
        on_behalf_of: person(handles, &row.on_behalf_of, false, row.on_behalf_of_deleted),
        from: row.from,
        kind: row.kind,
        to_kind: row.to_kind,
        to: row.to,
        source: row.source,
        source_ref: row.source_ref,
        model: row.model,
        created_at: row.created_at,
    }
}

/// The answer of a comment, link or unlink statement that did not land.
fn refused(written: LinkWritten, caller: &Principal, on_behalf_of: &str) -> Error {
    match written {
        LinkWritten::Purged(user) => purged(&user, caller, &[("on_behalf_of", on_behalf_of)]),
        LinkWritten::Gone | LinkWritten::GoneTo => Error::not_found(UNKNOWN_ITEM),
        LinkWritten::Exists => Error::invalid(LINK_EXISTS),
        LinkWritten::NoLink => Error::not_found(NO_LINK),
        LinkWritten::Done { .. } | LinkWritten::Unexpected(_) => {
            tracing::error!(answer = ?written, "tracker: a link write answered an unknown status");
            Error::internal("tracker: a link write answered an unknown status")
        }
    }
}

impl Projects {
    /// The projects `caller` reads beyond the public ones, `held` being what it holds on `own`:
    /// all with [`READ`] global, else its read grants and `own`.
    pub(crate) async fn read_scope(&self, caller: &Principal, held: &Actions, own: &str) -> Result<Scope, Error> {
        self.read_scope_to(Some(caller), held, own).await
    }

    /// [`Self::read_scope`], `None` being the anonymous caller: it reads no project beyond the
    /// public ones, so its scope is empty and authz is not asked.
    pub(crate) async fn read_scope_to(
        &self,
        caller: Option<&Principal>,
        held: &Actions,
        own: &str,
    ) -> Result<Scope, Error> {
        let Some(caller) = caller else {
            return Ok(Scope::default());
        };
        if held.global.iter().any(|action| action == READ) {
            return Ok(Scope {
                all: true,
                readable: Vec::new(),
            });
        }
        Ok(match self.read_grants(caller).await? {
            None => Scope {
                all: true,
                readable: Vec::new(),
            },
            Some(mut readable) => {
                readable.push(own.to_string());
                Scope { all: false, readable }
            }
        })
    }

    /// The first `cap` item keys `text` mentions, with the scope they are kept to; no authz call without a key.
    pub(crate) async fn mentions(
        &self,
        caller: &Principal,
        held: &Actions,
        own: &str,
        text: &str,
        cap: usize,
    ) -> Result<Mentions, Error> {
        let (keys, ns) = mentioned(text, cap);
        if keys.is_empty() {
            return Ok(Mentions::default());
        }
        let scope = self.read_scope(caller, held, own).await?;
        Ok(Mentions { keys, ns, scope })
    }

    pub(crate) async fn item_comment(
        &self,
        caller: Principal,
        key: String,
        body: String,
        on_behalf_of: String,
        model: String,
    ) -> Result<Comment, Error> {
        check_comment(&body, &model, &on_behalf_of)?;
        let (project, held, item) = self.readable_item(&caller, &key).await?;
        if !holds(&held, WRITE) {
            return Err(Error::forbidden(MAY_NOT_WRITE));
        }
        let on_behalf_of = self
            .effective_member("on_behalf_of", &project.id, &caller, on_behalf_of)
            .await?;
        let mentions = self.mentions(&caller, &held, &project.id, &body, MAX_MENTIONS).await?;
        let handles = self.handles(vec![caller.id.clone()]).await?;
        let obo = id_of(&on_behalf_of);
        let by = Writer {
            actor: &caller.id,
            on_behalf_of: &obo,
            model: &model,
        };
        let written = link_store::add_comment(&self.pipe, &item.id, &project.id, &body, &by, &mentions)
            .await
            .map_err(internal)?;
        let LinkWritten::Done { id, at } = written else {
            return Err(refused(written, &caller, &obo));
        };
        tracing::info!(item = %item.key, by = %caller.id, comment = %id, "tracker: comment added");
        Ok(Comment {
            id,
            author: handles
                .get(&caller.id)
                .cloned()
                .unwrap_or_else(|| UNKNOWN_USER_NAME.to_string()),
            on_behalf_of: on_behalf_of.map(|n| n.handle).unwrap_or_default(),
            model,
            body,
            created_at: at,
        })
    }

    /// The from item and the far end of a checked link or unlink.
    async fn link_target(&self, caller: &Principal, write: &LinkWrite, to_kind: &str) -> Result<Target, Error> {
        let (project, held, item) = self.readable_item(caller, &write.key).await?;
        if !holds(&held, WRITE) {
            return Err(Error::forbidden(MAY_NOT_WRITE));
        }
        let (to_id, to_project, to) = if to_kind == OBJECT_ITEM {
            let (to_project, _, target) = self.readable_item(caller, &write.to).await?;
            if target.id == item.id {
                return Err(Error::invalid(SELF_LINK));
            }
            (target.id, to_project.id, target.key)
        } else {
            (write.to.clone(), String::new(), write.to.clone())
        };
        let on_behalf_of = self
            .effective_member("on_behalf_of", &project.id, caller, write.on_behalf_of.clone())
            .await?;
        Ok(Target {
            item,
            project: project.id,
            to_id,
            to_project,
            to,
            on_behalf_of,
        })
    }

    pub(crate) async fn item_link(&self, caller: Principal, write: LinkWrite) -> Result<Link, Error> {
        let to_kind = check_link(&write)?;
        if write.kind == LINK_IMPLEMENTED_BY {
            return Err(Error::invalid(AUTOMATIC_LINK));
        }
        let Target {
            item,
            project,
            to_id,
            to_project,
            to,
            on_behalf_of,
        } = self.link_target(&caller, &write, to_kind).await?;
        let handles = self.handles(vec![caller.id.clone()]).await?;
        let obo = id_of(&on_behalf_of);
        let by = Writer {
            actor: &caller.id,
            on_behalf_of: &obo,
            model: &write.model,
        };
        let edge = (write.kind.as_str(), to_kind, to_id.as_str());
        let written = link_store::add_link(&self.pipe, &item.id, &project, edge, &to_project, &by)
            .await
            .map_err(internal)?;
        let LinkWritten::Done { at, .. } = written else {
            return Err(refused(written, &caller, &obo));
        };
        tracing::info!(item = %item.key, by = %caller.id, kind = %write.kind, to = %to, "tracker: link added");
        Ok(Link {
            from: item.key,
            kind: write.kind,
            to_kind: to_kind.to_string(),
            to,
            source: SOURCE_MANUAL.to_string(),
            source_ref: String::new(),
            created_by: handles
                .get(&caller.id)
                .cloned()
                .unwrap_or_else(|| UNKNOWN_USER_NAME.to_string()),
            on_behalf_of: on_behalf_of.map(|n| n.handle).unwrap_or_default(),
            model: write.model,
            created_at: at,
        })
    }

    pub(crate) async fn item_unlink(&self, caller: Principal, write: LinkWrite) -> Result<(), Error> {
        let to_kind = check_link(&write)?;
        let Target {
            item,
            project,
            to_id,
            to,
            on_behalf_of,
            ..
        } = self.link_target(&caller, &write, to_kind).await?;
        let obo = id_of(&on_behalf_of);
        let by = Writer {
            actor: &caller.id,
            on_behalf_of: &obo,
            model: &write.model,
        };
        let edge = (write.kind.as_str(), to_kind, to_id.as_str());
        let written = link_store::remove_link(&self.pipe, &item.id, &project, edge, &by)
            .await
            .map_err(internal)?;
        if !matches!(written, LinkWritten::Done { .. }) {
            return Err(refused(written, &caller, &obo));
        }
        tracing::info!(item = %item.key, by = %caller.id, kind = %write.kind, to = %to, "tracker: link removed");
        Ok(())
    }
}

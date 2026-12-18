//! The item create and read (`trackerapi::Items`; the other writes are `item_writes.rs`). Every
//! handle a write names resolves, and its user's role on the project is checked, before the write's
//! one statement (`tracker.create_item`), which locks the users, checks their tombstones, locks the
//! project row and checks the vocabulary and the area. The item keys its body mentions are linked
//! in that statement (`links.rs`); `get` adds the comments and links (`link_store.rs`) and the
//! decisions (`decision_store.rs`).

#![allow(clippy::too_many_arguments)]

use std::collections::HashMap;

use async_trait::async_trait;
use authzapi::{Actions, Principal, PrincipalKind};
use opsapi::{Error, Identity};
use trackerapi::{
    check_key, Claim, Comment, CommentPage, CommitPage, CreateResult, Decision, DecisionPage, DocSection, DocStep,
    DocumentDetail, DocumentPage, DocumentStatusChange, DocumentSynced, Item, ItemDetail, ItemHistoryPage, ItemPage,
    Items, Link, LinkPage, LinkedItems, RevisionPage, AUTHZ_KIND, MAX_BODY_BYTES, MAX_FLAGS, MAX_HANDLE_BYTES,
    MAX_MENTIONS, MAX_MODEL_BYTES, MAX_REASON_BYTES, MAX_TITLE_BYTES, STATE_OPEN, WRITE,
};

use crate::claims::check_token;
use crate::commits::CommitFilter;
use crate::decision_store;
use crate::decisions::{decision_of, decision_users, DocumentDecision, ListDecisions, RecordDecision};
use crate::document_reads::ListDocuments;
use crate::document_status::SetDocumentStatus;
use crate::documents::SyncDocument;
use crate::item_list::ListItems;
use crate::item_store::{self, Created, ItemRow, NewItem, Refusal};
use crate::item_writes::{SetFields, SetState};
use crate::link_store;
use crate::links::{comment_of, link_of, LinkWrite};
use crate::members::UNKNOWN_USER_NAME;
use crate::query::{check_cursor_cap, decode_ts_cursor, encode_ts_cursor, page_limit};
use crate::service::{
    authz, holds, internal, is_project_action, is_uuid, user, Projects, REGISTRATION_PENDING, UNKNOWN_PROJECT,
    USER_PURGED,
};
use crate::store::ProjectRow;

const COMMENTS_CURSOR_TAG: &str = "comments";
const LINKS_CURSOR_TAG: &str = "links";

pub(crate) const UNKNOWN_ITEM: &str = "tracker: unknown item";
pub(crate) const MAY_NOT_WRITE: &str = "tracker: this needs write on the project";
pub(crate) const AGENT_FOR_OWNER: &str = "an agent writes on behalf of its owner";
pub(crate) const AGENTS_UNAVAILABLE: &str = "tracker: the agent lookup is unavailable";
pub(crate) const REPEATED_FLAG: &str = "flags: a flag is repeated";
pub(crate) const MALFORMED_AREA: &str = "area: not an area id";
pub(crate) const NO_ACTIVE_CLAIM: &str = "claim_token: no unlapsed claim of the caller on an item it reads";

/// The arguments of [`Items::create_item`] after the identity.
pub(crate) struct CreateItem {
    pub(crate) project: String,
    pub(crate) title: String,
    pub(crate) body: String,
    pub(crate) item_type: String,
    pub(crate) priority: String,
    pub(crate) flags: Vec<String>,
    pub(crate) area: String,
    pub(crate) owner: String,
    pub(crate) delegate: String,
    pub(crate) on_behalf_of: String,
    pub(crate) model: String,
    pub(crate) distinct_because: String,
    pub(crate) claim_token: String,
}

/// The item fields a write may give; an empty one is not given.
pub(crate) struct GivenFields<'a> {
    pub(crate) title: &'a str,
    pub(crate) body: &'a str,
    pub(crate) flags: &'a [String],
    pub(crate) area: &'a str,
    pub(crate) owner: &'a str,
    pub(crate) delegate: &'a str,
}

pub(crate) fn check_title(title: &str) -> Result<(), Error> {
    if title.len() > MAX_TITLE_BYTES {
        return Err(Error::invalid(format!("title: 1 to {MAX_TITLE_BYTES} bytes")));
    }
    Ok(())
}

pub(crate) fn check_model(model: &str) -> Result<(), Error> {
    if model.len() > MAX_MODEL_BYTES {
        return Err(Error::invalid(format!("model: at most {MAX_MODEL_BYTES} bytes")));
    }
    Ok(())
}

pub(crate) fn check_handles(handles: &[(&str, &str)]) -> Result<(), Error> {
    for (field, handle) in handles {
        if handle.len() > MAX_HANDLE_BYTES {
            return Err(Error::invalid(format!("{field}: at most {MAX_HANDLE_BYTES} bytes")));
        }
    }
    Ok(())
}

/// Every cap of the fields a create or a field write gives, checked before its first pool, authz
/// or directory call.
pub(crate) fn check_fields(given: &GivenFields, model: &str, on_behalf_of: &str) -> Result<(), Error> {
    check_title(given.title)?;
    if given.body.len() > MAX_BODY_BYTES {
        return Err(Error::invalid(format!("body: at most {MAX_BODY_BYTES} bytes")));
    }
    if given.flags.len() > MAX_FLAGS {
        return Err(Error::invalid(format!("flags: at most {MAX_FLAGS}")));
    }
    if given
        .flags
        .iter()
        .enumerate()
        .any(|(i, flag)| given.flags[..i].contains(flag))
    {
        return Err(Error::invalid(REPEATED_FLAG));
    }
    check_model(model)?;
    check_handles(&[
        ("owner", given.owner),
        ("delegate", given.delegate),
        ("on_behalf_of", on_behalf_of),
    ])?;
    if !given.area.is_empty() && !is_uuid(given.area) {
        return Err(Error::invalid(MALFORMED_AREA));
    }
    Ok(())
}

fn check_create(new: &CreateItem) -> Result<(), Error> {
    if new.title.is_empty() {
        return Err(Error::invalid(format!("title: 1 to {MAX_TITLE_BYTES} bytes")));
    }
    if new.distinct_because.len() > MAX_REASON_BYTES {
        return Err(Error::invalid(format!(
            "distinct_because: at most {MAX_REASON_BYTES} bytes"
        )));
    }
    check_token("claim_token", &new.claim_token)?;
    let given = GivenFields {
        title: &new.title,
        body: &new.body,
        flags: &new.flags,
        area: &new.area,
        owner: &new.owner,
        delegate: &new.delegate,
    };
    check_fields(&given, &new.model, &new.on_behalf_of)
}

/// `KEY-n` as the project key and `n`; `None` for anything else.
pub(crate) fn parse_key(key: &str) -> Option<(&str, i64)> {
    let (project, n) = key.rsplit_once('-')?;
    check_key(project).ok()?;
    if n.is_empty() || n.starts_with('0') || !n.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    n.parse().ok().filter(|n| *n > 0).map(|n| (project, n))
}

/// The refusal of a live-row check: `what` names the field, `live` the rows it may name.
pub(crate) fn refused(what: Refusal, live: &str) -> Error {
    let live = if live.is_empty() { "none" } else { live };
    Error::invalid(match what {
        Refusal::Type => format!("item_type: not one of {live}"),
        Refusal::Priority => format!("priority: not one of {live}"),
        Refusal::Flags => format!("flags: each one of {live}"),
        Refusal::AreaArchived => format!("area: archived; one of {live}"),
        Refusal::Area => format!("area: not one of {live}"),
    })
}

/// A user a write names, resolved: its id and handle.
#[derive(Clone)]
pub(crate) struct Named {
    pub(crate) id: String,
    pub(crate) handle: String,
}

/// Flags are a set, stored sorted so their order is never a change.
pub(crate) fn flag_set(mut flags: Vec<String>) -> Vec<String> {
    flags.sort();
    flags
}

pub(crate) fn id_of(named: &Option<Named>) -> String {
    named.as_ref().map(|n| n.id.clone()).unwrap_or_default()
}

/// The refusal of a write whose statement found `user` deleted: Forbidden for the caller, else
/// Invalid naming the first field of `stored` (field, stored id) holding the user.
pub(crate) fn purged(user: &str, caller: &Principal, stored: &[(&str, &str)]) -> Error {
    if user == caller.id {
        return Error::forbidden(USER_PURGED);
    }
    let field = stored
        .iter()
        .find(|(_, id)| *id == user)
        .map(|(field, _)| *field)
        .unwrap_or("a user");
    Error::invalid(format!("{field}: the user is deleted"))
}

pub(crate) fn shown(handles: &HashMap<String, String>, id: &Option<String>) -> String {
    match id {
        Some(id) => handles
            .get(id)
            .cloned()
            .unwrap_or_else(|| UNKNOWN_USER_NAME.to_string()),
        None => String::new(),
    }
}

impl Projects {
    /// The user whose handle is `handle`, holding a role on `project`; `None` for an empty handle.
    pub(crate) async fn named_member(
        &self,
        field: &str,
        project: &str,
        handle: String,
    ) -> Result<Option<Named>, Error> {
        if handle.is_empty() {
            return Ok(None);
        }
        let Some(found) = self.users.find_by_handle(handle).await? else {
            return Err(Error::invalid(format!("{field}: no user has the handle")));
        };
        self.check_project_role(field, project, &found.user_id).await?;
        Ok(Some(Named {
            id: found.user_id,
            handle: found.handle,
        }))
    }

    /// The `delegate` a create or set-fields names: [`Self::named_member`], except that an agent is
    /// accepted when its parent holds a role on `project` (an agent's claim names it delegate, and
    /// the portal's edit form sends the stored delegate back). A failed agent lookup is Unavailable.
    pub(crate) async fn delegate_member(&self, project: &str, handle: String) -> Result<Option<Named>, Error> {
        if handle.is_empty() {
            return Ok(None);
        }
        let Some(found) = self.users.find_by_handle(handle).await? else {
            return Err(Error::invalid("delegate: no user has the handle"));
        };
        let principal = Principal {
            kind: PrincipalKind::User,
            id: found.user_id.clone(),
        };
        let member = self
            .parent_of(&principal)
            .await?
            .unwrap_or_else(|| found.user_id.clone());
        self.check_project_role("delegate", project, &member).await?;
        Ok(Some(Named {
            id: found.user_id,
            handle: found.handle,
        }))
    }

    /// Invalid unless `user` holds a role on `project`.
    async fn check_project_role(&self, field: &str, project: &str, user: &str) -> Result<(), Error> {
        let principal = Principal {
            kind: PrincipalKind::User,
            id: user.to_string(),
        };
        let held = self
            .query
            .actions(principal, AUTHZ_KIND.into(), Some(project.to_string()))
            .await
            .map_err(authz)?;
        // A global role on the kind is no role on the project.
        if !held.resource.iter().any(|action| is_project_action(action)) {
            return Err(Error::invalid(format!("{field}: holds no role on the project")));
        }
        Ok(())
    }

    /// The id of an agent caller's parent; `None` for a human caller. A failed lookup is Unavailable.
    pub(crate) async fn parent_of(&self, caller: &Principal) -> Result<Option<String>, Error> {
        let parents = self.agents.parents_of(vec![caller.id.clone()]).await.map_err(|e| {
            tracing::warn!(error = %e, caller = %caller.id, "tracker: the agent lookup failed");
            Error::unavailable(AGENTS_UNAVAILABLE)
        })?;
        Ok(parents
            .into_iter()
            .find(|p| p.agent_id == caller.id)
            .map(|p| p.parent_id))
    }

    /// [`Self::named_member`] for a field an agent caller fills for its parent (`on_behalf_of`,
    /// `claimed_for`, `decided_by`): for an
    /// agent an empty handle names the parent, the parent's handle is accepted and any other handle is
    /// Invalid; the parent must then hold a role on `project`. A human caller's handle goes to
    /// `named_member` unchanged. A failed agent lookup is Unavailable, never read as a human caller.
    pub(crate) async fn effective_member(
        &self,
        field: &str,
        project: &str,
        caller: &Principal,
        handle: String,
    ) -> Result<Option<Named>, Error> {
        let parent = self.parent_of(caller).await?;
        self.member_for(field, project, parent, handle).await
    }

    /// [`Self::effective_member`] with the caller's parent already looked up (`None`: a human caller).
    pub(crate) async fn member_for(
        &self,
        field: &str,
        project: &str,
        parent: Option<String>,
        handle: String,
    ) -> Result<Option<Named>, Error> {
        let Some(parent) = parent else {
            return self.named_member(field, project, handle).await;
        };
        let for_owner = || Error::invalid(format!("{field}: {AGENT_FOR_OWNER}"));
        let handle = if handle.is_empty() {
            self.handles(vec![parent.clone()])
                .await?
                .remove(&parent)
                .ok_or_else(for_owner)?
        } else {
            match self.users.find_by_handle(handle.clone()).await? {
                Some(found) if found.user_id == parent => handle,
                _ => return Err(for_owner()),
            }
        };
        self.named_member(field, project, handle).await
    }

    pub(crate) async fn item_create(&self, caller: Principal, new: CreateItem) -> Result<CreateResult, Error> {
        check_create(&new)?;
        let (row, held) = self.visible(&caller, &new.project).await?;
        if !row.granted {
            return Err(Error::unavailable(REGISTRATION_PENDING));
        }
        if !holds(&held, WRITE) {
            return Err(Error::forbidden(MAY_NOT_WRITE));
        }
        let on_behalf_of = self
            .effective_member("on_behalf_of", &row.id, &caller, new.on_behalf_of)
            .await?;
        let delegate = self.delegate_member(&row.id, new.delegate).await?;
        let owner = match self.named_member("owner", &row.id, new.owner).await? {
            Some(owner) => Some(owner),
            None => on_behalf_of.clone(),
        };
        let mut mentions = self.mentions(&caller, &held, &row.id, &new.body, MAX_MENTIONS).await?;
        // The claimed item must be one the caller reads, as a mentioned one.
        if !new.claim_token.is_empty() && mentions.keys.is_empty() {
            mentions.scope = self.read_scope(&caller, &held, &row.id).await?;
        }
        let creator = self.handles(vec![caller.id.clone()]).await?.remove(&caller.id);
        let creator = Named {
            id: caller.id.clone(),
            handle: creator.unwrap_or_else(|| UNKNOWN_USER_NAME.to_string()),
        };
        let owner = owner.unwrap_or_else(|| creator.clone());
        let handle_of = |named: &Option<Named>| named.as_ref().map(|n| n.handle.clone()).unwrap_or_default();
        let stored = NewItem {
            project: row.id.clone(),
            title: new.title,
            body: new.body,
            item_type: new.item_type,
            priority: new.priority,
            flags: flag_set(new.flags),
            area: new.area,
            owner: owner.id.clone(),
            delegate: id_of(&delegate),
            actor: caller.id.clone(),
            on_behalf_of: id_of(&on_behalf_of),
            model: new.model,
            distinct_because: new.distinct_because,
            mentions,
            claim_token: new.claim_token,
        };
        let (id, key, at) = match item_store::create(&self.pipe, &stored).await.map_err(internal)? {
            Created::Item { id, key, at } => (id, key, at),
            Created::Similar(candidates) => {
                return Ok(CreateResult {
                    created: None,
                    candidates,
                })
            }
            Created::Purged(user) => {
                let named = [
                    ("on_behalf_of", &*stored.on_behalf_of),
                    ("owner", &*stored.owner),
                    ("delegate", &*stored.delegate),
                ];
                return Err(purged(&user, &caller, &named));
            }
            Created::Gone => return Err(Error::not_found(UNKNOWN_PROJECT)),
            Created::Pending => return Err(Error::unavailable(REGISTRATION_PENDING)),
            Created::NoClaim => return Err(Error::invalid(NO_ACTIVE_CLAIM)),
            Created::Refused { what, live } => return Err(refused(what, &live)),
            Created::Unexpected(status) => {
                tracing::error!(status = %status, "tracker: create_item answered an unknown status");
                return Err(Error::internal(format!("tracker: create_item answered {status}")));
            }
        };
        tracing::info!(project = %row.id, by = %caller.id, item = %key, "tracker: item created");
        let item = Item {
            id,
            key,
            project: stored.project,
            title: stored.title,
            body: stored.body,
            item_type: stored.item_type,
            priority: stored.priority,
            flags: stored.flags,
            area: stored.area,
            state: STATE_OPEN.to_string(),
            decision_subject: String::new(),
            owner: owner.handle,
            delegate: handle_of(&delegate),
            version: 1,
            created_by: creator.handle,
            on_behalf_of: handle_of(&on_behalf_of),
            model: stored.model,
            created_at: at.clone(),
            updated_at: at,
            claimed_by: String::new(),
            claimed_for: String::new(),
            claim_model: String::new(),
            claim_expires_at: String::new(),
            milestone: None,
        };
        Ok(CreateResult {
            created: Some(item),
            candidates: Vec::new(),
        })
    }

    /// [`Self::readable_item_to`] for a user.
    pub(crate) async fn readable_item(
        &self,
        caller: &Principal,
        key: &str,
    ) -> Result<(ProjectRow, Actions, ItemRow), Error> {
        self.readable_item_to(Some(caller), key).await
    }

    /// The item `key`, its project's row and what `caller` holds there, when the caller can read
    /// it; NotFound otherwise. `None` is the anonymous caller.
    pub(crate) async fn readable_item_to(
        &self,
        caller: Option<&Principal>,
        key: &str,
    ) -> Result<(ProjectRow, Actions, ItemRow), Error> {
        let Some((project_key, n)) = parse_key(key) else {
            return Err(Error::not_found(UNKNOWN_ITEM));
        };
        let Some((project, item)) = item_store::by_key(&self.pipe, project_key, n).await.map_err(internal)? else {
            return Err(Error::not_found(UNKNOWN_ITEM));
        };
        let (project, held) = self.readable_to(caller, project).await.map_err(|e| match e.status {
            opsapi::Status::NotFound => Error::not_found(UNKNOWN_ITEM),
            _ => e,
        })?;
        Ok((project, held, item))
    }

    /// The handles of every user `item` names.
    pub(crate) async fn item_handles(&self, item: &ItemRow) -> Result<HashMap<String, String>, Error> {
        let ids = [
            &item.owner,
            &item.delegate,
            &item.created_by,
            &item.on_behalf_of,
            &item.claimed_by,
            &item.claimed_for,
        ];
        let mut ids: Vec<String> = ids.into_iter().flatten().cloned().collect();
        ids.sort();
        ids.dedup();
        self.handles(ids).await
    }

    /// The item with its newest comments and decisions and the links whose other end the caller
    /// reads, the projects it reads looked up once. `None` is the anonymous caller.
    pub(crate) async fn item_get(&self, caller: Option<&Principal>, key: String) -> Result<ItemDetail, Error> {
        let (project, held, item) = self.readable_item_to(caller, &key).await?;
        let scope = self.read_scope_to(caller, &held, &project.id).await?;
        let ((comments, more_comments), (links, more_links), (decisions, more_decisions)) = tokio::try_join!(
            link_store::comments(&self.pipe, &item.id),
            link_store::links(&self.pipe, &item.id, &item.key, &scope),
            decision_store::of_item(&self.pipe, &item.id),
        )
        .map_err(internal)?;
        let plan_step = self.plan_step_of(&item.id).await?;
        let users = [
            &item.owner,
            &item.delegate,
            &item.created_by,
            &item.on_behalf_of,
            &item.claimed_by,
            &item.claimed_for,
        ]
        .into_iter()
        .cloned();
        let users = users
            .chain(comments.iter().flat_map(|c| [c.author.clone(), c.on_behalf_of.clone()]))
            .chain(
                links
                    .iter()
                    .flat_map(|l| [l.created_by.clone(), l.on_behalf_of.clone()]),
            );
        let mut ids: Vec<String> = users.flatten().chain(decision_users(&decisions)).collect();
        ids.sort();
        ids.dedup();
        let handles = self.handles(ids).await?;
        let next_comments = if more_comments {
            comments
                .first()
                .map(|c| encode_ts_cursor(&item.id, COMMENTS_CURSOR_TAG, c.created_at_us, &c.id))
                .unwrap_or_default()
        } else {
            String::new()
        };
        let next_links = if more_links {
            links
                .last()
                .map(|l| encode_ts_cursor(&item.id, LINKS_CURSOR_TAG, l.created_at_us, &l.id))
                .unwrap_or_default()
        } else {
            String::new()
        };
        Ok(ItemDetail {
            item: item_of(item, &handles),
            comments: comments.into_iter().map(|c| comment_of(c, &handles)).collect(),
            more_comments,
            links: links.into_iter().map(|l| link_of(l, &handles)).collect(),
            more_links,
            decisions: decisions
                .into_iter()
                .map(|d| decision_of(d, &project.key, &handles))
                .collect(),
            more_decisions,
            next_comments,
            next_links,
            plan_step,
        })
    }

    /// One page of `key`'s comments, oldest first within each page while paging from newest to older.
    pub(crate) async fn item_comments_page(
        &self,
        caller: Option<&Principal>,
        key: String,
        cursor: String,
        limit: i64,
    ) -> Result<CommentPage, Error> {
        check_cursor_cap(&cursor)?;
        let limit = page_limit(limit)?;
        let (_, _, item) = self.readable_item_to(caller, &key).await?;
        let before = decode_ts_cursor(&cursor, &item.id, COMMENTS_CURSOR_TAG)?;
        let mut rows = link_store::comments_page(
            &self.pipe,
            &item.id,
            before.as_ref().map(|(us, id)| (*us, id.as_str())),
            limit + 1,
        )
        .await
        .map_err(internal)?;
        let has_more = rows.len() as i64 > limit;
        if has_more {
            rows.truncate(limit as usize);
        }
        let next = if has_more {
            rows.last()
                .map(|r| encode_ts_cursor(&item.id, COMMENTS_CURSOR_TAG, r.created_at_us, &r.id))
                .unwrap_or_default()
        } else {
            String::new()
        };
        rows.reverse();
        let mut ids: Vec<String> = rows
            .iter()
            .flat_map(|c| [c.author.clone(), c.on_behalf_of.clone()])
            .flatten()
            .collect();
        ids.sort();
        ids.dedup();
        let handles = self.handles(ids).await?;
        let comments = rows.into_iter().map(|c| comment_of(c, &handles)).collect();
        Ok(CommentPage { comments, next })
    }

    /// One page of `key`'s links (both ways, readable ends only), oldest first.
    pub(crate) async fn item_links_page(
        &self,
        caller: Option<&Principal>,
        key: String,
        cursor: String,
        limit: i64,
    ) -> Result<LinkPage, Error> {
        check_cursor_cap(&cursor)?;
        let limit = page_limit(limit)?;
        let (project, held, item) = self.readable_item_to(caller, &key).await?;
        let after = decode_ts_cursor(&cursor, &item.id, LINKS_CURSOR_TAG)?;
        let scope = self.read_scope_to(caller, &held, &project.id).await?;
        let mut rows = link_store::links_page(
            &self.pipe,
            &item.id,
            &item.key,
            &scope,
            after.as_ref().map(|(us, id)| (*us, id.as_str())),
            limit + 1,
        )
        .await
        .map_err(internal)?;
        let has_more = rows.len() as i64 > limit;
        if has_more {
            rows.truncate(limit as usize);
        }
        let next = if has_more {
            rows.last()
                .map(|r| encode_ts_cursor(&item.id, LINKS_CURSOR_TAG, r.created_at_us, &r.id))
                .unwrap_or_default()
        } else {
            String::new()
        };
        let mut ids: Vec<String> = rows
            .iter()
            .flat_map(|l| [l.created_by.clone(), l.on_behalf_of.clone()])
            .flatten()
            .collect();
        ids.sort();
        ids.dedup();
        let handles = self.handles(ids).await?;
        let links = rows.into_iter().map(|l| link_of(l, &handles)).collect();
        Ok(LinkPage { links, next })
    }
}

pub(crate) fn item_of(row: ItemRow, handles: &HashMap<String, String>) -> Item {
    let created_by = match row.created_by {
        None => UNKNOWN_USER_NAME.to_string(),
        some => shown(handles, &some),
    };
    Item {
        owner: shown(handles, &row.owner),
        delegate: shown(handles, &row.delegate),
        on_behalf_of: match row.on_behalf_of_deleted {
            true => UNKNOWN_USER_NAME.to_string(),
            false => shown(handles, &row.on_behalf_of),
        },
        created_by,
        claimed_by: shown(handles, &row.claimed_by),
        claimed_for: shown(handles, &row.claimed_for),
        claim_model: row.claim_model,
        claim_expires_at: row.claim_expires_at,
        id: row.id,
        key: row.key,
        project: row.project,
        title: row.title,
        body: row.body,
        item_type: row.item_type,
        priority: row.priority,
        flags: row.flags,
        area: row.area,
        state: row.state,
        decision_subject: row.decision_subject,
        version: row.version,
        model: row.model,
        created_at: row.created_at,
        updated_at: row.updated_at,
        // Read from the item's milestone link by step 5a (SWG-346).
        milestone: None,
    }
}

/// The answer of an F2 op (tracker-f2-milestones) not served yet; steps 3 to 7 (SWG-344 to SWG-349) replace
/// each placeholder body with the op.
pub(crate) fn f2_pending() -> Error {
    Error::unavailable("not served yet")
}

#[async_trait]
impl Items for Projects {
    // Placeholder bodies of the F2 item ops: steps 5a, 6 and 7 (SWG-346, SWG-348, SWG-349) replace them.
    async fn set_item_milestone(
        &self,
        _identity: Identity,
        _key: String,
        _expected_version: i64,
        _milestone: String,
        _on_behalf_of: String,
        _model: String,
    ) -> Result<Item, Error> {
        Err(f2_pending())
    }

    async fn duplicate_pairs(
        &self,
        _identity: Identity,
        _project: String,
        _cursor: String,
        _limit: i64,
    ) -> Result<trackerapi::DuplicatePairs, Error> {
        Err(f2_pending())
    }

    async fn resolve_pair(
        &self,
        _identity: Identity,
        _project: String,
        _pair: String,
        _action: String,
        _on_behalf_of: String,
        _model: String,
    ) -> Result<trackerapi::DuplicatePair, Error> {
        Err(f2_pending())
    }

    async fn merge_items(
        &self,
        _identity: Identity,
        _from: String,
        _into: String,
        _expected_from_version: i64,
        _expected_into_version: i64,
        _on_behalf_of: String,
        _model: String,
    ) -> Result<trackerapi::Merged, Error> {
        Err(f2_pending())
    }

    async fn create_item(
        &self,
        identity: Identity,
        project: String,
        title: String,
        body: String,
        item_type: String,
        priority: String,
        flags: Vec<String>,
        area: String,
        owner: String,
        delegate: String,
        on_behalf_of: String,
        model: String,
        distinct_because: String,
        claim_token: String,
    ) -> Result<CreateResult, Error> {
        let new = CreateItem {
            project,
            title,
            body,
            item_type,
            priority,
            flags,
            area,
            owner,
            delegate,
            on_behalf_of,
            model,
            distinct_because,
            claim_token,
        };
        self.item_create(user(&identity)?, new).await
    }

    async fn get_item(&self, identity: Identity, key: String) -> Result<ItemDetail, Error> {
        self.item_get(Some(&user(&identity)?), key).await
    }

    async fn public_item(&self, key: String) -> Result<ItemDetail, Error> {
        self.item_get(None, key).await
    }

    async fn item_history(
        &self,
        identity: Identity,
        key: String,
        cursor: String,
        limit: i64,
    ) -> Result<ItemHistoryPage, Error> {
        self.item_history_page(Some(&user(&identity)?), key, cursor, limit)
            .await
    }

    async fn public_item_history(&self, key: String, cursor: String, limit: i64) -> Result<ItemHistoryPage, Error> {
        self.item_history_page(None, key, cursor, limit).await
    }

    async fn item_comments(
        &self,
        identity: Identity,
        key: String,
        cursor: String,
        limit: i64,
    ) -> Result<CommentPage, Error> {
        self.item_comments_page(Some(&user(&identity)?), key, cursor, limit)
            .await
    }

    async fn public_item_comments(&self, key: String, cursor: String, limit: i64) -> Result<CommentPage, Error> {
        self.item_comments_page(None, key, cursor, limit).await
    }

    async fn item_links(&self, identity: Identity, key: String, cursor: String, limit: i64) -> Result<LinkPage, Error> {
        self.item_links_page(Some(&user(&identity)?), key, cursor, limit).await
    }

    async fn public_item_links(&self, key: String, cursor: String, limit: i64) -> Result<LinkPage, Error> {
        self.item_links_page(None, key, cursor, limit).await
    }

    async fn items_linked_to(
        &self,
        identity: Identity,
        project: String,
        to_kind: String,
        to: String,
    ) -> Result<LinkedItems, Error> {
        self.linked_items(Some(&user(&identity)?), project, to_kind, to).await
    }

    async fn public_items_linked_to(&self, project: String, to_kind: String, to: String) -> Result<LinkedItems, Error> {
        self.linked_items(None, project, to_kind, to).await
    }

    async fn list_items(
        &self,
        identity: Identity,
        project: String,
        query: String,
        fields: Vec<String>,
        cursor: String,
        limit: i64,
    ) -> Result<ItemPage, Error> {
        self.item_list(
            Some(&user(&identity)?),
            ListItems {
                project,
                query,
                fields,
                cursor,
                limit,
            },
        )
        .await
    }

    async fn public_items(
        &self,
        project: String,
        query: String,
        fields: Vec<String>,
        cursor: String,
        limit: i64,
    ) -> Result<ItemPage, Error> {
        self.item_list(
            None,
            ListItems {
                project,
                query,
                fields,
                cursor,
                limit,
            },
        )
        .await
    }

    async fn comment(
        &self,
        identity: Identity,
        key: String,
        body: String,
        on_behalf_of: String,
        model: String,
    ) -> Result<Comment, Error> {
        self.item_comment(user(&identity)?, key, body, on_behalf_of, model)
            .await
    }

    async fn record_decision(
        &self,
        identity: Identity,
        key: String,
        decided_by: String,
        what: String,
        quote: String,
        on_behalf_of: String,
        model: String,
    ) -> Result<Decision, Error> {
        let write = RecordDecision {
            key,
            decided_by,
            what,
            quote,
            on_behalf_of,
            model,
        };
        self.item_record_decision(user(&identity)?, write).await
    }

    async fn document_decision(
        &self,
        identity: Identity,
        project: String,
        slug: String,
        decided_by: String,
        what: String,
        quote: String,
        on_behalf_of: String,
        model: String,
    ) -> Result<Decision, Error> {
        let write = DocumentDecision {
            project,
            slug,
            decided_by,
            what,
            quote,
            on_behalf_of,
            model,
        };
        self.doc_record_decision(user(&identity)?, write).await
    }

    async fn set_document_status(
        &self,
        identity: Identity,
        project: String,
        slug: String,
        from_status: String,
        status: String,
        on_behalf_of: String,
        model: String,
    ) -> Result<DocumentStatusChange, Error> {
        let write = SetDocumentStatus {
            project,
            slug,
            from_status,
            status,
            on_behalf_of,
            model,
        };
        self.doc_set_status(user(&identity)?, write).await
    }

    async fn decisions(
        &self,
        identity: Identity,
        project: String,
        query: String,
        cursor: String,
        limit: i64,
    ) -> Result<DecisionPage, Error> {
        self.item_decisions(
            Some(&user(&identity)?),
            ListDecisions {
                project,
                query,
                cursor,
                limit,
            },
        )
        .await
    }

    async fn public_decisions(
        &self,
        project: String,
        query: String,
        cursor: String,
        limit: i64,
    ) -> Result<DecisionPage, Error> {
        self.item_decisions(
            None,
            ListDecisions {
                project,
                query,
                cursor,
                limit,
            },
        )
        .await
    }

    async fn link(
        &self,
        identity: Identity,
        key: String,
        kind: String,
        to_kind: String,
        to: String,
        on_behalf_of: String,
        model: String,
    ) -> Result<Link, Error> {
        self.item_link(
            user(&identity)?,
            LinkWrite {
                key,
                kind,
                to_kind,
                to,
                on_behalf_of,
                model,
            },
        )
        .await
    }

    async fn unlink(
        &self,
        identity: Identity,
        key: String,
        kind: String,
        to_kind: String,
        to: String,
        on_behalf_of: String,
        model: String,
    ) -> Result<(), Error> {
        self.item_unlink(
            user(&identity)?,
            LinkWrite {
                key,
                kind,
                to_kind,
                to,
                on_behalf_of,
                model,
            },
        )
        .await
    }

    async fn set_fields(
        &self,
        identity: Identity,
        key: String,
        expected_version: i64,
        title: String,
        body: String,
        item_type: String,
        priority: String,
        flags: Vec<String>,
        area: String,
        owner: String,
        delegate: String,
        clear: Vec<String>,
        on_behalf_of: String,
        model: String,
    ) -> Result<Item, Error> {
        let write = SetFields {
            key,
            expected_version,
            title,
            body,
            item_type,
            priority,
            flags,
            area,
            owner,
            delegate,
            clear,
            on_behalf_of,
            model,
        };
        self.item_set_fields(user(&identity)?, write).await
    }

    async fn set_state(
        &self,
        identity: Identity,
        key: String,
        expected_version: i64,
        state: String,
        subject: String,
        decided_by: String,
        what: String,
        quote: String,
        on_behalf_of: String,
        model: String,
    ) -> Result<Item, Error> {
        let write = SetState {
            key,
            expected_version,
            state,
            subject,
            decided_by,
            what,
            quote,
            on_behalf_of,
            model,
        };
        self.item_set_state(user(&identity)?, write).await
    }

    async fn ready(&self, identity: Identity, project: String, limit: i64) -> Result<ItemPage, Error> {
        self.item_ready(user(&identity)?, project, limit).await
    }

    async fn claim(
        &self,
        identity: Identity,
        key: String,
        claimed_for: String,
        model: String,
        ttl_secs: i64,
    ) -> Result<Claim, Error> {
        self.item_claim(user(&identity)?, key, claimed_for, model, ttl_secs)
            .await
    }

    async fn renew(&self, identity: Identity, key: String, token: String, ttl_secs: i64) -> Result<Item, Error> {
        self.item_renew(user(&identity)?, key, token, ttl_secs).await
    }

    async fn unclaim(&self, identity: Identity, key: String, token: String) -> Result<Item, Error> {
        self.item_unclaim(user(&identity)?, key, token).await
    }

    async fn my_claims(&self, identity: Identity, cursor: String, limit: i64) -> Result<ItemPage, Error> {
        self.item_my_claims(user(&identity)?, cursor, limit).await
    }

    async fn commits(
        &self,
        identity: Identity,
        project: String,
        pushed_by: String,
        model: String,
        agent_type: String,
        kind: String,
        task: String,
        item: String,
        repository: String,
        plan: String,
        cursor: String,
        limit: i64,
    ) -> Result<CommitPage, Error> {
        let filter = CommitFilter {
            pushed_by,
            model,
            agent_type,
            kind,
            task,
            item,
            repository,
            plan,
        };
        self.commit_page(Some(&user(&identity)?), project, filter, cursor, limit)
            .await
    }

    async fn public_commits(
        &self,
        project: String,
        pushed_by: String,
        model: String,
        agent_type: String,
        kind: String,
        task: String,
        item: String,
        repository: String,
        plan: String,
        cursor: String,
        limit: i64,
    ) -> Result<CommitPage, Error> {
        let filter = CommitFilter {
            pushed_by,
            model,
            agent_type,
            kind,
            task,
            item,
            repository,
            plan,
        };
        self.commit_page(None, project, filter, cursor, limit).await
    }

    async fn sync_document(
        &self,
        identity: Identity,
        project: String,
        slug: String,
        doc_type: String,
        // Ignored: a sync never writes a document's status.
        _status: String,
        title: String,
        body: String,
        steps: Vec<DocStep>,
        expected_version: i64,
        on_behalf_of: String,
        model: String,
        priority: String,
        area: String,
        sections: Vec<DocSection>,
    ) -> Result<DocumentSynced, Error> {
        let sync = SyncDocument {
            project,
            slug,
            doc_type,
            title,
            body,
            steps,
            expected_version,
            on_behalf_of,
            model,
            priority,
            area,
            sections,
        };
        self.document_sync(user(&identity)?, sync).await
    }

    async fn get_document(&self, identity: Identity, project: String, slug: String) -> Result<DocumentDetail, Error> {
        self.document_get(Some(&user(&identity)?), project, slug).await
    }

    async fn public_document(&self, project: String, slug: String) -> Result<DocumentDetail, Error> {
        self.document_get(None, project, slug).await
    }

    async fn list_documents(
        &self,
        identity: Identity,
        project: String,
        doc_type: String,
        query: String,
        cursor: String,
        limit: i64,
    ) -> Result<DocumentPage, Error> {
        self.document_list(
            Some(&user(&identity)?),
            ListDocuments {
                project,
                doc_type,
                query,
                cursor,
                limit,
            },
        )
        .await
    }

    async fn public_documents(
        &self,
        project: String,
        doc_type: String,
        query: String,
        cursor: String,
        limit: i64,
    ) -> Result<DocumentPage, Error> {
        self.document_list(
            None,
            ListDocuments {
                project,
                doc_type,
                query,
                cursor,
                limit,
            },
        )
        .await
    }

    async fn document_revisions(
        &self,
        identity: Identity,
        project: String,
        slug: String,
        cursor: String,
        limit: i64,
    ) -> Result<RevisionPage, Error> {
        self.revision_page(Some(&user(&identity)?), project, slug, cursor, limit)
            .await
    }

    async fn public_document_revisions(
        &self,
        project: String,
        slug: String,
        cursor: String,
        limit: i64,
    ) -> Result<RevisionPage, Error> {
        self.revision_page(None, project, slug, cursor, limit).await
    }
}

//! The items linked to a merge request or a revision (`trackerapi::Items::items_linked_to` and its public
//! variant): `to_kind` and `to` are checked before any I/O, then the project is read (NotFound when
//! unreadable), and one statement on `links_to_idx` reads the `implemented-by` links to the target whose item
//! the caller's scope reads, with the document step each item is the task of.

use authzapi::Principal;
use opsapi::Error;
use pgpipe::tokio_postgres::types::Type;
use trackerapi::{
    LinkedItem, LinkedItems, LINK_IMPLEMENTED_BY, MAX_REF_BYTES, MAX_SHOWN, OBJECT_LORE_REVIEW, OBJECT_LORE_REVISION,
};

use crate::commit_links::is_revision_ref;
use crate::links::REVISION_REF;
use crate::service::{internal, Projects, REGISTRATION_PENDING};

/// The kinds of target [`trackerapi::Items::items_linked_to`] looks up.
pub(crate) const LINKED_TO_KINDS: [&str; 2] = [OBJECT_LORE_REVIEW, OBJECT_LORE_REVISION];

/// [`MAX_SHOWN`] and one more, to tell whether more exist.
const LINKED_LIMIT: i64 = MAX_SHOWN as i64 + 1;

/// `to_kind` and `to` of a lookup, before any I/O.
pub(crate) fn check_linked_to(to_kind: &str, to: &str) -> Result<(), Error> {
    if !LINKED_TO_KINDS.contains(&to_kind) {
        return Err(Error::invalid(format!(
            "to_kind: one of {}",
            LINKED_TO_KINDS.join(", ")
        )));
    }
    if to.is_empty() || to.len() > MAX_REF_BYTES {
        return Err(Error::invalid(format!("to: 1 to {MAX_REF_BYTES} bytes")));
    }
    if to_kind == OBJECT_LORE_REVISION && !is_revision_ref(to) {
        return Err(Error::invalid(REVISION_REF));
    }
    Ok(())
}

impl Projects {
    /// The items linked `implemented-by` to (`to_kind`, `to`) that `caller` reads, `project` being one it reads;
    /// `None` is the anonymous caller.
    pub(crate) async fn linked_items(
        &self,
        caller: Option<&Principal>,
        project: String,
        to_kind: String,
        to: String,
    ) -> Result<LinkedItems, Error> {
        check_linked_to(&to_kind, &to)?;
        let (row, held) = self.visible_to(caller, &project).await?;
        if !row.granted {
            return Err(Error::unavailable(REGISTRATION_PENDING));
        }
        let scope = self.read_scope_to(caller, &held, &row.id).await?;
        let sql = "SELECT p.key || '-' || i.n, i.title, i.state, coalesce(d.slug, ''), coalesce(s.step_id, '') \
                   FROM tracker.links l \
                   JOIN tracker.items i ON i.id = CASE WHEN l.from_kind = 'item' THEN l.from_id::uuid END \
                   JOIN tracker.projects p ON p.id = i.project_id \
                   LEFT JOIN tracker.document_steps s ON s.item_id = i.id \
                   LEFT JOIN tracker.documents d ON d.id = s.document_id \
                   WHERE l.to_kind = $1 AND l.to_id = $2 AND l.kind = $3 AND l.from_kind = 'item' \
                     AND tracker.project_readable(p.granted, p.public, p.id, $4, $5::text[]::uuid[]) \
                   ORDER BY p.key, i.n LIMIT $6";
        let kind = LINK_IMPLEMENTED_BY;
        let limit = LINKED_LIMIT;
        let rows = self
            .pipe
            .query(
                sql,
                &[
                    (&to_kind, Type::TEXT),
                    (&to, Type::TEXT),
                    (&kind, Type::TEXT),
                    (&scope.all, Type::BOOL),
                    (&scope.readable, Type::TEXT_ARRAY),
                    (&limit, Type::INT8),
                ],
            )
            .await
            .map_err(internal)?;
        let mut items: Vec<LinkedItem> = rows
            .iter()
            .map(|r| LinkedItem {
                key: r.get(0),
                title: r.get(1),
                state: r.get(2),
                plan: r.get(3),
                step: r.get(4),
            })
            .collect();
        let more = items.len() > MAX_SHOWN;
        items.truncate(MAX_SHOWN);
        Ok(LinkedItems { items, more })
    }
}

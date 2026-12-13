//! The links of pushed revisions. `lore.branch_pushed` and `lore.branch_created` carry the revisions a
//! push put on a branch; each item key a revision's message names (`links::mentioned`) of an item in
//! the project linked to the repository gets an `implemented-by` link to that `lore-revision` in the
//! delivery transaction (`tracker.add_commit_links`, `link_schema.rs`). A redelivery, or a rewind
//! carrying revisions already seen, adds nothing; a link a user removed comes back on a redelivery.

use bus::{Delivery, Error as BusError};
use futures::future::BoxFuture;
use loreevents::PushedRevision;
use sqlx::PgConnection;
use trackerapi::MAX_REF_BYTES;

use crate::links::mentioned;

/// `AfterRegistration`: a push retained from before the subscription links nothing.
pub(crate) const PUSHED_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "tracker.commit-links-pushed.v1",
    start: bus::StartPosition::AfterRegistration,
};

/// As [`PUSHED_SUB`].
pub(crate) const CREATED_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "tracker.commit-links-created.v1",
    start: bus::StartPosition::AfterRegistration,
};

pub(crate) fn on_branch_pushed<'a>(
    mut delivery: Delivery<'a>,
    e: loreevents::BranchPushed,
) -> BoxFuture<'a, Result<(), BusError>> {
    Box::pin(async move {
        let conn = delivery.tx.downcast::<PgConnection>()?;
        link_tx(conn, &e.repository, &e.revisions, e.pushed_by.as_deref()).await.map(drop).map_err(BusError::transport)
    })
}

pub(crate) fn on_branch_created<'a>(
    mut delivery: Delivery<'a>,
    e: loreevents::BranchCreated,
) -> BoxFuture<'a, Result<(), BusError>> {
    Box::pin(async move {
        let conn = delivery.tx.downcast::<PgConnection>()?;
        link_tx(conn, &e.repository, &e.revisions, e.pushed_by.as_deref()).await.map(drop).map_err(BusError::transport)
    })
}

/// Links what `revisions` name in the project linked to `repository`; answers the links it added. A
/// signature no link can hold (empty, over [`MAX_REF_BYTES`]) is skipped.
pub(crate) async fn link_tx(
    conn: &mut PgConnection,
    repository: &str,
    revisions: &[PushedRevision],
    pushed_by: Option<&str>,
) -> Result<i32, sqlx::Error> {
    let (mut refs, mut keys, mut ns) = (Vec::new(), Vec::new(), Vec::new());
    for revision in revisions {
        if revision.signature.is_empty() || revision.signature.len() > MAX_REF_BYTES {
            continue;
        }
        let (named_keys, named_ns) = mentioned(&revision.message);
        refs.extend(std::iter::repeat_n(revision.signature.clone(), named_keys.len()));
        keys.extend(named_keys);
        ns.extend(named_ns);
    }
    if refs.is_empty() {
        return Ok(0);
    }
    sqlx::query_scalar("SELECT tracker.add_commit_links($1, $2, $3, $4, $5)")
        .bind(repository)
        .bind(&refs)
        .bind(&keys)
        .bind(&ns)
        .bind(pushed_by)
        .fetch_one(conn)
        .await
}

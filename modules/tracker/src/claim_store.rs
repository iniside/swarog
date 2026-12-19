//! The claim rows (`claim_schema.rs`), one statement per function on the pgpipe handle, and the two
//! claim reads: an agent's work queue of a project and a user's claims across projects.

use pgpipe::tokio_postgres::types::Type;
use pgpipe::{Error, Pipe};

use crate::item_store::{with_milestone, written, ItemRow, Written};
use crate::link_store::Scope;
use crate::store::ProjectRow;

/// The item a claim write names: its id and key and its project's id.
pub(crate) struct Target<'a> {
    pub(crate) item: &'a str,
    pub(crate) key: &'a str,
    pub(crate) project: &'a str,
}

/// Claims the item for `actor` in `tracker.claim_item`'s one transaction; an empty `claimed_for` is
/// none, and an `agent` actor becomes the item's delegate. A landed claim answers its token.
pub(crate) async fn claim(
    pipe: &Pipe,
    target: &Target<'_>,
    actor: &str,
    claimed_for: &str,
    agent: bool,
    model: &str,
    ttl_secs: i64,
) -> Result<(Written, String), Error> {
    let sql = with_milestone!("tracker.claim_item($1::uuid, $2::uuid, $3::uuid, NULLIF($4, '')::uuid, $5, $6, $7)");
    let row = pipe
        .query_one(
            sql,
            &[
                (&target.item, Type::TEXT),
                (&target.project, Type::TEXT),
                (&actor, Type::TEXT),
                (&claimed_for, Type::TEXT),
                (&model, Type::TEXT),
                (&ttl_secs, Type::INT8),
                (&agent, Type::BOOL),
            ],
        )
        .await?;
    let token: Option<String> = row.get(2);
    Ok((written_after(&row, target), token.unwrap_or_default()))
}

/// Moves the lease `token`'s end in `tracker.renew_claim`'s one transaction.
pub(crate) async fn renew(
    pipe: &Pipe,
    target: &Target<'_>,
    actor: &str,
    token: &str,
    ttl_secs: i64,
) -> Result<Written, Error> {
    let sql = with_milestone!("tracker.renew_claim($1::uuid, $2::uuid, $3::uuid, $4::uuid, $5)");
    let row = pipe
        .query_one(
            sql,
            &[
                (&target.item, Type::TEXT),
                (&target.project, Type::TEXT),
                (&actor, Type::TEXT),
                (&token, Type::TEXT),
                (&ttl_secs, Type::INT8),
            ],
        )
        .await?;
    Ok(written_after(&row, target))
}

/// Releases the claim in `tracker.release_claim`'s one transaction; an empty `on_behalf_of` is none,
/// an empty `token` a release without it.
pub(crate) async fn release(
    pipe: &Pipe,
    target: &Target<'_>,
    actor: &str,
    on_behalf_of: &str,
    token: &str,
    may_admin: bool,
) -> Result<Written, Error> {
    let sql = with_milestone!(
        "tracker.release_claim($1::uuid, $2::uuid, $3::uuid, NULLIF($4, '')::uuid, NULLIF($5, '')::uuid, $6)"
    );
    let row = pipe
        .query_one(
            sql,
            &[
                (&target.item, Type::TEXT),
                (&target.project, Type::TEXT),
                (&actor, Type::TEXT),
                (&on_behalf_of, Type::TEXT),
                (&token, Type::TEXT),
                (&may_admin, Type::BOOL),
            ],
        )
        .await?;
    Ok(written_after(&row, target))
}

/// A claim write's row: status, detail and token, then the item.
fn written_after(row: &pgpipe::tokio_postgres::Row, target: &Target<'_>) -> Written {
    let status: String = row.get(0);
    if status != "ok" {
        return written(row, target.key, target.project);
    }
    Written::Item(Box::new(ItemRow::with_milestone(
        row,
        3,
        target.key.to_string(),
        target.project.to_string(),
    )))
}

/// The items of `project` a claim may take, by their priority's position (none last) then `n`, at
/// most `limit`.
pub(crate) async fn ready(pipe: &Pipe, project: &ProjectRow, limit: i64) -> Result<Vec<ItemRow>, Error> {
    let sql = "SELECT i.n, c.* FROM tracker.items i LEFT JOIN tracker.priorities pr ON pr.name = i.priority \
               CROSS JOIN LATERAL tracker.item_columns(i.id) c \
               WHERE i.project_id = $1::uuid AND (i.state = 'open' OR (i.state = 'in-progress' \
                     AND NOT tracker.lease_live(i.claim_token, i.claim_expires_at))) \
               ORDER BY pr.position NULLS LAST, i.n LIMIT $2";
    let rows = pipe
        .query(sql, &[(&project.id, Type::TEXT), (&limit, Type::INT8)])
        .await?;
    Ok(rows
        .iter()
        .map(|row| {
            let n: i64 = row.get(0);
            ItemRow::from_row(row, 1, format!("{}-{n}", project.key), project.id.clone())
        })
        .collect())
}

/// The items with a claim held by or for `user` in a project `scope` (or being public) reads, by
/// project id then `n`, after (`after_project`, `after_n`), at most `limit`; each with its `n`.
pub(crate) async fn of_user(
    pipe: &Pipe,
    user: &str,
    scope: &Scope,
    after_project: &str,
    after_n: i64,
    limit: i64,
) -> Result<Vec<(i64, ItemRow)>, Error> {
    let sql = "SELECT i.n, p.id::text, p.key, c.* FROM tracker.items i JOIN tracker.projects p ON p.id = i.project_id \
               CROSS JOIN LATERAL tracker.item_columns(i.id) c \
               WHERE i.claim_token IS NOT NULL AND (i.claimed_by = $1::uuid OR i.claimed_for = $1::uuid) \
                 AND tracker.project_readable(p.granted, p.public, p.id, $2, $3::text[]::uuid[]) \
                 AND (i.project_id, i.n) > ($4::uuid, $5) \
               ORDER BY i.project_id, i.n LIMIT $6";
    let rows = pipe
        .query(
            sql,
            &[
                (&user, Type::TEXT),
                (&scope.all, Type::BOOL),
                (&scope.readable, Type::TEXT_ARRAY),
                (&after_project, Type::TEXT),
                (&after_n, Type::INT8),
                (&limit, Type::INT8),
            ],
        )
        .await?;
    Ok(rows
        .iter()
        .map(|row| {
            let n: i64 = row.get(0);
            let project: String = row.get(1);
            let key: String = row.get(2);
            (n, ItemRow::from_row(row, 3, format!("{key}-{n}"), project))
        })
        .collect())
}

//! The statements of the merge operation and of what a merge request's view says about its merges.

use reviewapi::{
    MergeRefusal, MergeRequest, RunningMerge, PATH_BINARY, PATH_CONFLICT, PATH_LINK, PATH_LOCKED, STATE_MERGED,
    STATE_OPEN,
};
use sqlx::PgConnection;

use crate::merge_refusals::{self, Details, InTheWay};
use crate::store::{merge_request, rfc3339, Store, MR_COLUMNS};

/// What the view shows of a request's merges; at most one is there.
#[derive(Default)]
pub(crate) struct Standing {
    pub(crate) running: Option<RunningMerge>,
    pub(crate) refusal: Option<MergeRefusal>,
    /// The kind of the merge that merged it, empty when none asked for here did.
    pub(crate) merged_kind: String,
}

#[derive(sqlx::FromRow)]
struct LastAttempt {
    state: String,
    kind: String,
    reason: String,
    source_head: String,
    landed_revision: String,
    person_handle: String,
    created_at: String,
    settled_at: Option<String>,
    refused_paths: Vec<String>,
    refused_kinds: Vec<String>,
    refused_owners: Vec<String>,
    refused_total: i64,
}

fn path_kind(stored: &str) -> &'static str {
    match stored {
        PATH_BINARY => PATH_BINARY,
        PATH_LINK => PATH_LINK,
        PATH_LOCKED => PATH_LOCKED,
        _ => PATH_CONFLICT,
    }
}

/// The columns of a refusal's files, as one row holds them.
struct Lists {
    paths: Vec<String>,
    kinds: Vec<String>,
    owner_ids: Vec<String>,
    owners: Vec<String>,
}

fn lists(details: &Details) -> Lists {
    let column = |of: fn(&InTheWay) -> &str| details.paths.iter().map(|p| of(p).to_string()).collect();
    Lists {
        paths: column(|p| &p.path),
        kinds: column(|p| p.kind),
        owner_ids: column(|p| &p.owner_id),
        owners: column(|p| &p.owner_handle),
    }
}

impl Store {
    /// The merge request as `conn` sees it.
    pub(crate) async fn merge_request_tx(
        &self,
        conn: &mut PgConnection,
        id: &str,
    ) -> Result<Option<MergeRequest>, sqlx::Error> {
        let sql = format!("SELECT {} FROM review.merge_requests WHERE id = $1::uuid", *MR_COLUMNS);
        let row = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(id)
            .fetch_optional(conn)
            .await?;
        row.as_ref().map(merge_request).transpose()
    }

    /// The state of a merge request and whether a merge of it is under way.
    pub(crate) async fn state_and_merge(&self, id: &str) -> Result<Option<(String, bool)>, sqlx::Error> {
        sqlx::query_as(
            "SELECT state, EXISTS (SELECT 1 FROM review.merge_attempts a \
                                   WHERE a.merge_request_id = m.id AND a.state = 'open') \
             FROM review.merge_requests m WHERE id = $1::uuid",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
    }

    /// Keeps the files loreserver's refusal of an open attempt names.
    pub(crate) async fn note_refused_paths_tx(
        &self,
        conn: &mut PgConnection,
        attempt_id: &str,
        details: &Details,
    ) -> Result<(), sqlx::Error> {
        let lists = lists(details);
        sqlx::query(
            "UPDATE review.merge_attempts SET refused_paths = $2, refused_kinds = $3, refused_owner_ids = $4, \
             refused_owners = $5, refused_total = $6 WHERE id = $1::uuid AND state = 'open'",
        )
        .bind(attempt_id)
        .bind(lists.paths)
        .bind(lists.kinds)
        .bind(lists.owner_ids)
        .bind(lists.owners)
        .bind(details.total)
        .execute(conn)
        .await?;
        Ok(())
    }

    /// Keeps that `person`'s merge at `source_head` could not be built, in place of the request's earlier such row.
    pub(crate) async fn keep_unbuilt_tx(
        &self,
        conn: &mut PgConnection,
        merge_request: &MergeRequest,
        kind: &str,
        (person, person_handle): (&str, &str),
        (reason, details): (&str, &Details),
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "DELETE FROM review.merge_attempts \
             WHERE merge_request_id = $1::uuid AND state = 'closed' AND NOT sent AND revision = ''",
        )
        .bind(&merge_request.id)
        .execute(&mut *conn)
        .await?;
        let lists = lists(details);
        sqlx::query(
            "INSERT INTO review.merge_attempts \
               (id, merge_request_id, repository, kind, source_head, target_head, revision, person_id, person_handle, \
                start_by, not_before, state, sent, settled_at, reason, \
                refused_paths, refused_kinds, refused_owner_ids, refused_owners, refused_total) \
             VALUES (gen_random_uuid(), $1::uuid, $2, $3, $4, '', '', $5, $6, now(), now(), 'closed', false, \
                     clock_timestamp(), $7, $8, $9, $10, $11, $12)",
        )
        .bind(&merge_request.id)
        .bind(&merge_request.repository)
        .bind(kind)
        .bind(&merge_request.source_head)
        .bind(person)
        .bind(person_handle)
        .bind(reason)
        .bind(lists.paths)
        .bind(lists.kinds)
        .bind(lists.owner_ids)
        .bind(lists.owners)
        .bind(details.total)
        .execute(conn)
        .await?;
        Ok(())
    }

    /// The merge under way of `merge_request`, else why the last one at its source head did not happen while it is
    /// open, else the kind of the one that merged it.
    pub(crate) async fn merge_standing(&self, merge_request: &MergeRequest) -> Result<Standing, sqlx::Error> {
        let sql = format!(
            "SELECT state, kind, reason, source_head, landed_revision, person_handle, {} AS created_at, {} AS settled_at, \
                    refused_paths, refused_kinds, refused_owners, refused_total \
             FROM review.merge_attempts WHERE merge_request_id = $1::uuid \
             ORDER BY (state = 'open') DESC, (state = 'merged') DESC, created_at DESC, id LIMIT 1",
            rfc3339("created_at"),
            rfc3339("settled_at"),
        );
        let last: Option<LastAttempt> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(&merge_request.id)
            .fetch_optional(&self.pool)
            .await?;
        let Some(last) = last else {
            return Ok(Standing::default());
        };
        match last.state.as_str() {
            "open" => {
                let running = RunningMerge {
                    kind: last.kind,
                    by_handle: last.person_handle,
                    started_at: last.created_at,
                };
                Ok(Standing {
                    running: Some(running),
                    ..Standing::default()
                })
            }
            "closed" if merge_request.state == STATE_OPEN && last.source_head == merge_request.source_head => {
                let paths = last
                    .refused_paths
                    .into_iter()
                    .zip(last.refused_kinds)
                    .zip(last.refused_owners);
                let details = Details {
                    paths: paths
                        .map(|((path, kind), owner_handle)| InTheWay {
                            path,
                            kind: path_kind(&kind),
                            owner_id: String::new(),
                            owner_handle,
                        })
                        .collect(),
                    total: last.refused_total,
                };
                let at = last.settled_at.unwrap_or_default();
                let refusal = merge_refusals::view(&last.reason, &details, &last.kind, &last.person_handle, &at);
                Ok(Standing {
                    refusal: Some(refusal),
                    ..Standing::default()
                })
            }
            // One that landed under a request merged by another revision did not merge it.
            "merged" if merge_request.state == STATE_MERGED && last.landed_revision == merge_request.merge_revision => {
                Ok(Standing {
                    merged_kind: last.kind,
                    ..Standing::default()
                })
            }
            _ => Ok(Standing::default()),
        }
    }
}

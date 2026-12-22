//! The statements of the code owner reads (`review.owner_reads`), one row per merge request, and of the pauses of
//! repositories whose reads keep failing (`review.owner_read_pauses`).

use std::collections::HashMap;
use std::time::Duration;

use reviewapi::STATE_OPEN;
use sqlx::PgConnection;

use crate::merge_checks::{BACKOFF_BASE, BACKOFF_MAX};
use crate::store::Store;

/// How much longer than it did a request without an answer counts as waiting: it goes before the re-reads of the
/// last minutes, not before older ones.
const HEAD_START: Duration = Duration::from_secs(600);

/// A read as a worker claimed it: which of `patterns`, the list at `revision`, the merge of `source_head` into
/// `target_branch` touches.
#[derive(sqlx::FromRow)]
pub(crate) struct OwnerRead {
    pub(crate) merge_request_id: String,
    pub(crate) repository: String,
    pub(crate) target_branch: String,
    pub(crate) source_head: String,
    pub(crate) patterns: Vec<String>,
    pub(crate) claim: String,
    /// The reads of this head and list that failed before.
    pub(crate) failures: i32,
}

/// What the changed files of a merge request have to do with one rule.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "the merge gate does not read the answers yet")
)]
pub(crate) struct RuleTouch {
    /// How many changes the rule's pattern covers; 0 when none.
    pub(crate) count: i64,
    /// The start of one changed path; `None` exactly when `count` is 0. It names a file, so it is not for a log.
    pub(crate) example: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "the merge gate does not read the answers yet")
)]
pub(crate) enum TouchState {
    /// One entry per rule, by its position in the list.
    Known(Vec<RuleTouch>),
    /// No read of this head and list has ended.
    NotRead,
    /// The last read of this head and list failed; it is tried again.
    Failed,
}

/// What is stored for a merge request at its current `source_head` and its repository's list at `revision`.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "the merge gate does not read the answers yet")
)]
pub(crate) struct OwnersTouched {
    pub(crate) source_head: String,
    pub(crate) revision: i64,
    pub(crate) state: TouchState,
}

type TouchedRow = (String, String, i64, bool, bool, Option<Vec<i64>>, Option<Vec<String>>);

impl Store {
    /// Claims the next due read under a new claim token: an open merge request of a repository with rules that has
    /// no row, whose row is about another head or list, or whose row is due. It is not due again for `lease`.
    /// The one that waits longest goes first, and one without an answer counts as waiting [`HEAD_START`] longer
    /// until it failed. After a retry failed, the retries of that repository are held back until another due
    /// request had its turn. So a claim moves its request behind all that wait, and nothing waits for ever. The lock
    /// on the list's row makes a save that empties the list find the row this inserts.
    pub(crate) async fn claim_owner_read(&self, lease: Duration) -> Result<Option<OwnerRead>, sqlx::Error> {
        sqlx::query_as(
            "WITH due AS (\
                SELECT m.id, coalesce(r.not_before, m.created_at) - CASE \
                          WHEN NOT s.failed AND NOT s.answered THEN make_interval(secs => $3) \
                          ELSE interval '0' END AS waits_since, \
                       s.failed AND coalesce(p.after_retry, false) \
                          AND bool_or(NOT s.failed) OVER (PARTITION BY m.repository) AS held_back \
                FROM review.path_owners o \
                JOIN review.merge_requests m ON m.repository = o.repository AND m.state = $2 \
                LEFT JOIN review.owner_reads r ON r.merge_request_id = m.id \
                LEFT JOIN review.owner_read_pauses p ON p.repository = o.repository \
                CROSS JOIN LATERAL (SELECT \
                   coalesce(r.failures > 0 AND r.asked_head = m.source_head AND r.asked_revision = o.revision, false) \
                      AS failed, \
                   coalesce(r.read_head = m.source_head AND r.read_revision = o.revision, false) AS answered) s \
                WHERE cardinality(o.patterns) > 0 \
                  AND NOT EXISTS (SELECT 1 FROM review.purged_repositories g WHERE g.repository = o.repository) \
                  AND (p.repository IS NULL OR p.not_before <= now()) \
                  AND (r.merge_request_id IS NULL OR r.asked_head <> m.source_head OR r.asked_revision <> o.revision \
                       OR (r.due AND r.not_before <= now())) \
             ), next AS (\
                SELECT m.id, m.repository, m.target_branch, m.source_head, o.patterns, o.revision \
                FROM due d JOIN review.merge_requests m ON m.id = d.id \
                JOIN review.path_owners o ON o.repository = m.repository \
                WHERE NOT d.held_back AND m.state = $2 AND cardinality(o.patterns) > 0 \
                ORDER BY d.waits_since, d.id \
                LIMIT 1 FOR NO KEY UPDATE OF m SKIP LOCKED FOR SHARE OF o SKIP LOCKED\
             ), claimed AS (\
                INSERT INTO review.owner_reads AS r (merge_request_id, asked_head, asked_revision, claim, not_before) \
                SELECT id, source_head, revision, gen_random_uuid(), now() + make_interval(secs => $1) FROM next \
                ON CONFLICT (merge_request_id) DO UPDATE SET \
                   failures = CASE WHEN r.asked_head = EXCLUDED.asked_head \
                                    AND r.asked_revision = EXCLUDED.asked_revision THEN r.failures ELSE 0 END, \
                   asked_head = EXCLUDED.asked_head, asked_revision = EXCLUDED.asked_revision, \
                   claim = EXCLUDED.claim, due = true, not_before = EXCLUDED.not_before \
                WHERE r.asked_head <> EXCLUDED.asked_head OR r.asked_revision <> EXCLUDED.asked_revision \
                   OR (r.due AND r.not_before <= now()) \
                RETURNING merge_request_id, claim, failures\
             ) \
             SELECT n.id::text AS merge_request_id, n.repository, n.target_branch, n.source_head, n.patterns, \
                    c.claim::text AS claim, c.failures \
             FROM next n JOIN claimed c ON c.merge_request_id = n.id",
        )
        .bind(lease.as_secs_f64())
        .bind(STATE_OPEN)
        .bind(HEAD_START.as_secs_f64())
        .fetch_optional(&self.pool)
        .await
    }

    /// Stores the answer of `read`, `counts[i]` and `examples[i]` (empty for none) being those of rule `i`; false, storing nothing, once the claim is gone or the request, its head or the
    /// list has moved. Either way lorehub answered, which lifts the repository's pause. The caller holds the
    /// repository's lock.
    pub(crate) async fn store_owner_read_tx(
        &self,
        conn: &mut PgConnection,
        read: &OwnerRead,
        counts: &[i64],
        examples: &[String],
    ) -> Result<bool, sqlx::Error> {
        sqlx::query_scalar(
            "WITH stored AS (\
                UPDATE review.owner_reads r SET read_head = r.asked_head, read_revision = r.asked_revision, \
                   counts = $3, examples = $4, read_at = now(), claim = NULL, failures = 0, due = false, \
                   not_before = now() \
                FROM review.merge_requests m JOIN review.path_owners o ON o.repository = m.repository \
                WHERE r.merge_request_id = $1::uuid AND r.claim = $2::uuid AND m.id = r.merge_request_id \
                  AND m.state = $5 AND m.source_head = r.asked_head AND o.revision = r.asked_revision \
                RETURNING m.repository\
             ), lifted AS (\
                DELETE FROM review.owner_read_pauses WHERE repository = $6\
             ) SELECT EXISTS (SELECT 1 FROM stored)",
        )
        .bind(&read.merge_request_id)
        .bind(&read.claim)
        .bind(counts)
        .bind(examples)
        .bind(STATE_OPEN)
        .bind(&read.repository)
        .fetch_one(conn)
        .await
    }

    /// Makes `read` due again after `delay`; false, touching nothing, once the claim is gone. With
    /// `pause_repository` the whole repository pauses too, for longer with each failure of another request than the
    /// last one, so one request that never can be read holds up no other for long, also when the claim is gone.
    /// The caller holds the repository's lock.
    pub(crate) async fn fail_owner_read_tx(
        &self,
        conn: &mut PgConnection,
        read: &OwnerRead,
        delay: Duration,
        pause_repository: bool,
    ) -> Result<bool, sqlx::Error> {
        sqlx::query_scalar(
            "WITH failed AS (\
                UPDATE review.owner_reads SET failures = failures + 1, claim = NULL, \
                   not_before = now() + make_interval(secs => $3) \
                WHERE merge_request_id = $1::uuid AND claim = $2::uuid RETURNING merge_request_id\
             ), paused AS (\
                INSERT INTO review.owner_read_pauses AS p \
                   (repository, failures, last_request, after_retry, not_before) \
                SELECT o.repository, 1, $1::uuid, $8, now() + make_interval(secs => $6) \
                FROM review.path_owners o WHERE o.repository = $4 AND cardinality(o.patterns) > 0 AND $5 \
                ON CONFLICT (repository) DO UPDATE SET \
                   failures = p.failures + (p.last_request <> EXCLUDED.last_request)::int, \
                   last_request = EXCLUDED.last_request, after_retry = EXCLUDED.after_retry, \
                   not_before = now() + make_interval(secs => least($7, $6 * power(2, least(16, \
                      p.failures - (p.last_request = EXCLUDED.last_request)::int))))\
             ), turn_taken AS (\
                UPDATE review.owner_read_pauses SET after_retry = $8 WHERE repository = $4 AND NOT $5\
             ) SELECT EXISTS (SELECT 1 FROM failed)",
        )
        .bind(&read.merge_request_id)
        .bind(&read.claim)
        .bind(delay.as_secs_f64())
        .bind(&read.repository)
        .bind(pause_repository)
        .bind(BACKOFF_BASE.as_secs_f64())
        .bind(BACKOFF_MAX.as_secs_f64())
        .bind(read.failures > 0)
        .fetch_one(conn)
        .await
    }

    /// Makes the read of merge request `id` due now and takes a running claim away, so a worker that is reading
    /// stores nothing. The stored answer stands until the next one. A read that is due already keeps its place, so
    /// repeated pushes do not send it to the back.
    pub(crate) async fn reread_owners_tx(&self, conn: impl sqlx::PgExecutor<'_>, id: &str) -> Result<(), sqlx::Error> {
        sqlx::query(
            "UPDATE review.owner_reads SET due = true, claim = NULL, \
                not_before = CASE WHEN due THEN least(not_before, now()) ELSE now() END \
             WHERE merge_request_id = $1::uuid",
        )
        .bind(id)
        .execute(conn)
        .await?;
        Ok(())
    }

    /// [`Store::reread_owners_tx`] for every open merge request into `target_branch`, whose head has moved. The
    /// caller holds the repository's lock.
    pub(crate) async fn reread_owners_into_tx(
        &self,
        conn: &mut PgConnection,
        repository: &str,
        target_branch: &str,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "UPDATE review.owner_reads r SET due = true, claim = NULL, \
                not_before = CASE WHEN due THEN least(not_before, now()) ELSE now() END \
             FROM review.merge_requests m \
             WHERE m.id = r.merge_request_id AND m.repository = $1 AND m.target_branch = $2 AND m.state = $3",
        )
        .bind(repository)
        .bind(target_branch)
        .bind(STATE_OPEN)
        .execute(conn)
        .await?;
        Ok(())
    }

    /// Lifts the pause of `repository` after a save of its list, and deletes its reads when `emptied`. The caller
    /// holds the repository's lock.
    pub(crate) async fn owners_saved_tx(
        &self,
        conn: &mut PgConnection,
        repository: &str,
        emptied: bool,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "WITH lifted AS (DELETE FROM review.owner_read_pauses WHERE repository = $1) \
             DELETE FROM review.owner_reads r USING review.merge_requests m \
             WHERE $2 AND m.id = r.merge_request_id AND m.repository = $1",
        )
        .bind(repository)
        .bind(emptied)
        .execute(conn)
        .await?;
        Ok(())
    }

    /// What is stored for each of the merge requests `ids`, by id; one whose repository has no rules is absent.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "the merge gate does not read the answers yet")
    )]
    pub(crate) async fn owners_touched(&self, ids: &[String]) -> Result<HashMap<String, OwnersTouched>, sqlx::Error> {
        let rows: Vec<TouchedRow> = sqlx::query_as(
            "SELECT m.id::text, m.source_head, o.revision, \
                    coalesce(r.read_head = m.source_head AND r.read_revision = o.revision, false), \
                    coalesce(r.asked_head = m.source_head AND r.asked_revision = o.revision AND r.failures > 0, false), \
                    r.counts, r.examples \
             FROM review.merge_requests m \
             JOIN review.path_owners o ON o.repository = m.repository AND cardinality(o.patterns) > 0 \
             LEFT JOIN review.owner_reads r ON r.merge_request_id = m.id \
             WHERE m.id = ANY($1::uuid[])",
        )
        .bind(ids)
        .fetch_all(&self.pool)
        .await?;
        let touched = |(id, source_head, revision, known, failed, counts, examples): TouchedRow| {
            let state = if known {
                let rules = counts.unwrap_or_default().into_iter().zip(examples.unwrap_or_default());
                TouchState::Known(
                    rules
                        .map(|(count, example)| RuleTouch {
                            count,
                            example: (count > 0).then_some(example),
                        })
                        .collect(),
                )
            } else if failed {
                TouchState::Failed
            } else {
                TouchState::NotRead
            };
            let stored = OwnersTouched {
                source_head,
                revision,
                state,
            };
            (id, stored)
        };
        Ok(rows.into_iter().map(touched).collect())
    }
}

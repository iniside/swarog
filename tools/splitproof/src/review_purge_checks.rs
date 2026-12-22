//! `[DL16]`: what the purge of a deleted user leaves of review's rows.

use anyhow::{Context as _, Result};
use sqlx::PgPool;

use crate::lorehub_bridge_checks::{hex, id};
use crate::{cursor_at_or_past, pass_nonce, FriendUser, Proof};

/// The `[DL16]` fixture, seeded by SQL BEFORE the delete in a repository of this pass: `s`
/// (deleted) authors one merge request and `t` (the survivor) another; on `t`'s, `s` and `t`
/// each comment and mark a file viewed, and `s` is an approved reviewer. Returns the repository.
pub(crate) async fn seed_purge(pool: &PgPool, s: &FriendUser, t: &FriendUser, tag: &str) -> Result<String> {
    let repo = hex(&id(&format!("dl-review-{}", pass_nonce(tag))));
    let mut tx = pool.begin().await?;
    let mut ids = Vec::new();
    for (user, source) in [(s, "aa"), (t, "bb")] {
        let id: String = sqlx::query_scalar(
            "INSERT INTO review.merge_requests (id, repository, source_branch, target_branch, source_head, base_head, \
                     title, description, author_id, author_handle, state, draft, labels) \
             VALUES (gen_random_uuid(), $1, repeat($2, 16), repeat('cc', 16), repeat('1', 64), repeat('2', 64), \
                     'purge fixture', '', $3::uuid::text, $4, 'open', false, '{}') \
             RETURNING id::text",
        )
        .bind(&repo)
        .bind(source)
        .bind(&user.user_id)
        .bind(&user.handle)
        .fetch_one(&mut *tx)
        .await
        .context("seed a review purge merge request")?;
        ids.push(id);
    }
    let survivor = &ids[1];
    for user in [s, t] {
        sqlx::query(
            "INSERT INTO review.comments (id, merge_request_id, author_id, author_handle, body, file, line, revision) \
             VALUES (gen_random_uuid(), $1::uuid, $2::uuid::text, $3, 'purge fixture', '', 0, '')",
        )
        .bind(survivor)
        .bind(&user.user_id)
        .bind(&user.handle)
        .execute(&mut *tx)
        .await
        .context("seed a review purge comment")?;
        sqlx::query(
            "INSERT INTO review.viewed_files (merge_request_id, user_id, file, revision) \
             VALUES ($1::uuid, $2::uuid::text, 'Content/Fixture.umap', repeat('1', 64))",
        )
        .bind(survivor)
        .bind(&user.user_id)
        .execute(&mut *tx)
        .await
        .context("seed a review purge viewed file")?;
    }
    sqlx::query(
        "INSERT INTO review.reviewers (merge_request_id, user_id, handle, state, ord) \
         VALUES ($1::uuid, $2::uuid::text, $3, 'approved', 0)",
    )
    .bind(survivor)
    .bind(&s.user_id)
    .bind(&s.handle)
    .execute(&mut *tx)
    .await
    .context("seed a review purge reviewer")?;
    tx.commit().await?;
    Ok(repo)
}

/// `[DL16]`: `s`'s merge request and viewed file gone, `s`'s comment and reviewer row on `t`'s
/// merge request kept with the handle cleared, `t`'s rows untouched, the tombstone planted and
/// swept, and both cursors at or past the event that drove them. Deletes the fixture.
pub(crate) async fn check_purge(
    pool: &PgPool,
    p: &mut Proof,
    (s, t): (&FriendUser, &FriendUser),
    repo: &str,
    (planted, swept): (bool, bool),
    (deleted, fire): (&str, &str),
    tag: &str,
) -> Result<()> {
    let authored: Vec<(String, i64)> = sqlx::query_as(
        "SELECT author_id, count(*) FROM review.merge_requests WHERE repository = $1 GROUP BY author_id ORDER BY author_id",
    )
    .bind(repo)
    .fetch_all(pool)
    .await
    .context("count the purge fixture's merge requests")?;
    let mut handles: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT 'comment', c.author_id, c.author_handle FROM review.comments c JOIN review.merge_requests m ON m.id = c.merge_request_id \
          WHERE m.repository = $1 \
         UNION ALL SELECT 'reviewer', r.user_id, r.handle FROM review.reviewers r JOIN review.merge_requests m ON m.id = r.merge_request_id \
          WHERE m.repository = $1 \
         UNION ALL SELECT 'viewed', v.user_id, v.file FROM review.viewed_files v JOIN review.merge_requests m ON m.id = v.merge_request_id \
          WHERE m.repository = $1",
    )
    .bind(repo)
    .fetch_all(pool)
    .await
    .context("read the purge fixture's rows")?;
    handles.sort();
    let tomb = cursor_at_or_past(pool, "review.user-deleted.v1", deleted).await;
    let sweep = cursor_at_or_past(pool, "review.purge-on-scheduler.v1", fire).await;
    let canonical = |id: &str| id.to_lowercase();
    let (sid, tid) = (canonical(&s.user_id), canonical(&t.user_id));
    let mut want = vec![
        ("comment".to_string(), sid.clone(), String::new()),
        ("comment".to_string(), tid.clone(), t.handle.clone()),
        ("reviewer".to_string(), sid.clone(), String::new()),
        ("viewed".to_string(), tid.clone(), "Content/Fixture.umap".to_string()),
    ];
    want.sort();
    p.check(
        &format!("[DL16{tag}] review: the subject's merge request and viewed file gone, the subject's comment and reviewer row on the survivor's merge request kept with the handle cleared, the survivor's rows untouched, both cursors advanced"),
        authored == vec![(tid.clone(), 1)] && handles == want && planted && swept && tomb == 1 && sweep == 1,
        format!("authored={authored:?} rows={handles:?} planted={planted} swept={swept} tomb={tomb} sweep={sweep} repository={repo}"),
    );
    sqlx::query("DELETE FROM review.merge_requests WHERE repository = $1")
        .bind(repo)
        .execute(pool)
        .await
        .context("delete the purge fixture")?;
    Ok(())
}

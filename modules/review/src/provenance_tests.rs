//! The model and agent type of a verdict or comment: written beside it, refused before any write
//! when malformed, and removed with its merge request.

use reviewapi::{MAX_AGENT_TYPE_BYTES, MAX_MODEL_BYTES};

use super::*;

async fn review_with(
    f: &Fixture,
    caller: &str,
    merge_request_id: &str,
    verdict: &str,
    body: &str,
    model: &str,
    agent_type: &str,
) -> Result<Reviewer, Error> {
    f.svc
        .review(
            Identity::user(caller),
            merge_request_id.to_string(),
            verdict.to_string(),
            body.to_string(),
            String::new(),
            model.to_string(),
            agent_type.to_string(),
        )
        .await
}

async fn comment_with(
    f: &Fixture,
    caller: &str,
    merge_request_id: &str,
    model: &str,
    agent_type: &str,
) -> Result<ReviewComment, Error> {
    f.svc
        .comment(
            Identity::user(caller),
            merge_request_id.to_string(),
            "A note.".to_string(),
            String::new(),
            0,
            String::new(),
            String::new(),
            String::new(),
            model.to_string(),
            agent_type.to_string(),
        )
        .await
}

/// The (model, agent_type) of every `reviewed` timeline row of the merge request, oldest first.
async fn verdict_rows(pool: &PgPool, merge_request_id: &str) -> Vec<(String, String)> {
    sqlx::query_as(
        "SELECT p.model, p.agent_type FROM review.verdict_provenance p \
         JOIN review.timeline_events t ON t.id = p.timeline_event_id \
         WHERE t.merge_request_id = $1::uuid AND t.kind = 'reviewed' ORDER BY t.created_at",
    )
    .bind(merge_request_id)
    .fetch_all(pool)
    .await
    .unwrap()
}

async fn comment_row(pool: &PgPool, comment_id: &str) -> Option<(String, String)> {
    sqlx::query_as("SELECT model, agent_type FROM review.comment_provenance WHERE comment_id = $1::uuid")
        .bind(comment_id)
        .fetch_optional(pool)
        .await
        .unwrap()
}

async fn provenance_count(pool: &PgPool, merge_request_id: &str) -> i64 {
    sqlx::query_scalar(
        "SELECT (SELECT count(*) FROM review.verdict_provenance p \
                 JOIN review.timeline_events t ON t.id = p.timeline_event_id \
                 WHERE t.merge_request_id = $1::uuid) \
              + (SELECT count(*) FROM review.comment_provenance p \
                 JOIN review.comments c ON c.id = p.comment_id \
                 WHERE c.merge_request_id = $1::uuid)",
    )
    .bind(merge_request_id)
    .fetch_one(pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn a_verdict_and_a_comment_with_a_model_write_their_provenance() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let (author, reviewer) = (user(), user());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        f.authz.grant_write(&author, &repository);
        f.authz.grant_review(&reviewer, &repository);
        f.directory.insert(&author, "Ann#0001");
        f.directory.insert(&reviewer, "Rex#0002");
        let mr = create_plain(&f, &author, &repository, &lore_id(), &target)
            .await
            .unwrap();

        review_with(
            &f,
            &reviewer,
            &mr.id,
            "request_changes",
            "Fix it.",
            "claude-opus-5-5",
            "core-reviewer",
        )
        .await
        .unwrap();
        // Only one of the two values is enough for a row.
        review_with(&f, &reviewer, &mr.id, "approve", "", "claude-opus-5-5", "")
            .await
            .unwrap();
        assert_eq!(
            verdict_rows(&p, &mr.id).await,
            vec![
                ("claude-opus-5-5".to_string(), "core-reviewer".to_string()),
                ("claude-opus-5-5".to_string(), String::new()),
            ],
            "each verdict carries its own provenance"
        );
        let body_comment = events_of(&p, "review.reviewed", &mr.id).await[0]["comment_id"]
            .as_str()
            .unwrap()
            .to_string();
        assert_eq!(
            comment_row(&p, &body_comment).await,
            Some(("claude-opus-5-5".to_string(), "core-reviewer".to_string())),
            "the verdict's body comment carries the provenance too"
        );

        let comment = comment_with(&f, &reviewer, &mr.id, "", "core-reviewer").await.unwrap();
        assert_eq!(
            comment_row(&p, &comment.id).await,
            Some((String::new(), "core-reviewer".to_string()))
        );
    })
    .await;
}

#[tokio::test]
async fn a_verdict_and_a_comment_without_a_model_write_no_provenance() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let (author, reviewer) = (user(), user());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        f.authz.grant_write(&author, &repository);
        f.authz.grant_review(&reviewer, &repository);
        f.directory.insert(&author, "Ann#0001");
        f.directory.insert(&reviewer, "Rex#0002");
        let mr = create_plain(&f, &author, &repository, &lore_id(), &target)
            .await
            .unwrap();

        review_with(&f, &reviewer, &mr.id, "approve", "Looks good.", "", "")
            .await
            .unwrap();
        comment_with(&f, &reviewer, &mr.id, "", "").await.unwrap();
        assert_eq!(comment_count(&p, &mr.id).await, 2);
        assert_eq!(provenance_count(&p, &mr.id).await, 0);
    })
    .await;
}

#[tokio::test]
async fn a_malformed_model_or_agent_type_is_invalid_and_writes_nothing() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let (author, reviewer) = (user(), user());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        f.authz.grant_write(&author, &repository);
        f.authz.grant_review(&reviewer, &repository);
        f.directory.insert(&author, "Ann#0001");
        f.directory.insert(&reviewer, "Rex#0002");
        let mr = create_plain(&f, &author, &repository, &lore_id(), &target)
            .await
            .unwrap();
        review_with(&f, &reviewer, &mr.id, "approve", "", "", "").await.unwrap();
        let reviewer_row = || async {
            sqlx::query_as::<_, (String, String, i64)>(
                "SELECT state, verdict_comment, rounds FROM review.reviewers \
                 WHERE merge_request_id = $1::uuid AND user_id = $2",
            )
            .bind(&mr.id)
            .bind(&reviewer)
            .fetch_one(&p)
            .await
            .unwrap()
        };
        let before = reviewer_row().await;
        assert_eq!(before.0, REVIEWER_APPROVED);

        let at_model_cap = "m".repeat(MAX_MODEL_BYTES);
        let at_agent_cap = "a".repeat(MAX_AGENT_TYPE_BYTES);
        let over_model = "m".repeat(MAX_MODEL_BYTES + 1);
        let over_agent = "a".repeat(MAX_AGENT_TYPE_BYTES + 1);
        let refused: [(&str, &str, &str); 4] = [
            (&over_model, "", "model exceeds"),
            ("", &over_agent, "agent_type exceeds"),
            ("claude\nopus", "", "model must not contain a control character"),
            (
                "",
                "core\u{7f}reviewer",
                "agent_type must not contain a control character",
            ),
        ];
        for (model, agent_type, msg) in refused {
            assert_err(
                review_with(&f, &reviewer, &mr.id, "request_changes", "Fix it.", model, agent_type).await,
                Status::Invalid,
                msg,
                "review",
            );
            assert_err(
                comment_with(&f, &reviewer, &mr.id, model, agent_type).await,
                Status::Invalid,
                msg,
                "comment",
            );
        }
        assert_eq!(
            reviewer_row().await,
            before,
            "a refused verdict leaves the reviewer row"
        );
        assert_eq!(comment_count(&p, &mr.id).await, 0);
        assert_eq!(events_of(&p, "review.reviewed", &mr.id).await.len(), 1);
        assert_eq!(provenance_count(&p, &mr.id).await, 0);

        // Exactly at the caps is accepted.
        let comment = comment_with(&f, &reviewer, &mr.id, &at_model_cap, &at_agent_cap)
            .await
            .unwrap();
        assert_eq!(comment_row(&p, &comment.id).await, Some((at_model_cap, at_agent_cap)));
    })
    .await;
}

#[tokio::test]
async fn deleting_the_merge_request_removes_its_provenance() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let (author, reviewer) = (user(), user());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        f.authz.grant_write(&author, &repository);
        f.authz.grant_review(&reviewer, &repository);
        f.directory.insert(&author, "Ann#0001");
        f.directory.insert(&reviewer, "Rex#0002");
        let mr = create_plain(&f, &author, &repository, &lore_id(), &target)
            .await
            .unwrap();
        review_with(
            &f,
            &reviewer,
            &mr.id,
            "approve",
            "Ship it.",
            "claude-opus-5-5",
            "core-reviewer",
        )
        .await
        .unwrap();
        let comment = comment_with(&f, &reviewer, &mr.id, "claude-opus-5-5", "core-reviewer")
            .await
            .unwrap();
        assert_eq!(provenance_count(&p, &mr.id).await, 3);
        let ids: Vec<String> = sqlx::query_scalar(
            "SELECT timeline_event_id::text FROM review.verdict_provenance p \
             JOIN review.timeline_events t ON t.id = p.timeline_event_id WHERE t.merge_request_id = $1::uuid \
             UNION ALL SELECT comment_id::text FROM review.comment_provenance p \
             JOIN review.comments c ON c.id = p.comment_id WHERE c.merge_request_id = $1::uuid",
        )
        .bind(&mr.id)
        .fetch_all(&p)
        .await
        .unwrap();
        assert!(ids.contains(&comment.id));

        sqlx::query("DELETE FROM review.merge_requests WHERE id = $1::uuid")
            .bind(&mr.id)
            .execute(&p)
            .await
            .unwrap();
        let left: i64 = sqlx::query_scalar(
            "SELECT (SELECT count(*) FROM review.verdict_provenance WHERE timeline_event_id::text = ANY($1)) \
                  + (SELECT count(*) FROM review.comment_provenance WHERE comment_id::text = ANY($1))",
        )
        .bind(&ids)
        .fetch_one(&p)
        .await
        .unwrap();
        assert_eq!(left, 0, "the provenance cascades with its merge request");
    })
    .await;
}

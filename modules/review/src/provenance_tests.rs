//! The model and agent type of a verdict or comment: written beside it, refused before any write
//! when malformed, and removed with its merge request.

use reviewapi::{
    MAX_AGENT_TYPE_BYTES, MAX_MODEL_BYTES, MAX_TIMELINE_LIMIT, REVIEWER_APPROVED, REVIEWER_REQUESTED, TIMELINE_REVIEWED,
};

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
            Vec::new(),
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

/// A public repository with a merge request by Ann naming reviewer Rex, both holding `write`.
async fn public_request(f: &Fixture, repository: &str, author: &str, rex: &str) -> MergeRequest {
    for who in [author, rex] {
        f.authz.grant_write(who, repository);
    }
    f.directory.insert(author, "Ann#0001");
    f.directory.insert(rex, "Rex#0002");
    f.lore.repositories.lock().unwrap().push(repository.to_string());
    f.lore.public.lock().unwrap().push(repository.to_string());
    create_with(f, author, repository, &lore_id(), 0, &["Rex#0002"]).await
}

async fn get_view(f: &Fixture, caller: &str, merge_request_id: &str) -> reviewapi::MergeRequestView {
    f.svc
        .get(Identity::user(caller), merge_request_id.to_string(), String::new(), 0)
        .await
        .unwrap()
}

fn provenance_of(model: &str, agent_type: &str) -> (String, String) {
    (model.to_string(), agent_type.to_string())
}

/// (kind, model, agent_type) of every timeline event, oldest first.
fn timeline_provenance(page: &reviewapi::TimelinePage) -> Vec<(String, String, String)> {
    page.items
        .iter()
        .map(|e| (e.kind.clone(), e.model.clone(), e.agent_type.clone()))
        .collect()
}

#[tokio::test]
async fn every_read_shows_each_rounds_provenance_and_the_reviewer_the_latest() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let (author, rex) = (user(), user());
    with_cleanup(&pool, vec![repository.clone()], async move {
        let mr = public_request(&f, &repository, &author, &rex).await;

        let first = review_with(
            &f,
            &rex,
            &mr.id,
            "request_changes",
            "Fix it.",
            "model-a",
            "core-reviewer",
        )
        .await
        .unwrap();
        assert_eq!(
            provenance_of(&first.model, &first.agent_type),
            provenance_of("model-a", "core-reviewer")
        );
        let second = review_with(&f, &rex, &mr.id, "approve", "", "model-b", "core-reviewer")
            .await
            .unwrap();
        assert_eq!(
            provenance_of(&second.model, &second.agent_type),
            provenance_of("model-b", "core-reviewer"),
            "the review op returns the provenance of the verdict it wrote"
        );
        let note = comment_with(&f, &author, &mr.id, "model-c", "core-implementer")
            .await
            .unwrap();
        assert_eq!(
            provenance_of(&note.model, &note.agent_type),
            provenance_of("model-c", "core-implementer")
        );

        let view = get_view(&f, &author, &mr.id).await;
        assert_eq!(
            provenance_of(&view.reviewers[0].model, &view.reviewers[0].agent_type),
            provenance_of("model-b", "core-reviewer"),
            "get's reviewer shows the latest round"
        );
        let comments: Vec<_> = view
            .comments
            .iter()
            .map(|c| provenance_of(&c.model, &c.agent_type))
            .collect();
        assert_eq!(
            comments,
            vec![
                provenance_of("model-a", "core-reviewer"),
                provenance_of("model-c", "core-implementer")
            ],
            "the verdict's body comment and the plain comment keep their own"
        );

        let listed = f
            .svc
            .list(
                Identity::user(&author),
                repository.clone(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                0,
                true,
            )
            .await
            .unwrap();
        let state = &listed.review_states[0].reviewers[0];
        assert_eq!(
            provenance_of(&state.model, &state.agent_type),
            provenance_of("model-b", "core-reviewer")
        );

        let timeline = f
            .svc
            .timeline(
                Identity::user(&author),
                mr.id.clone(),
                String::new(),
                MAX_TIMELINE_LIMIT,
            )
            .await
            .unwrap();
        let reviewed: Vec<_> = timeline_provenance(&timeline)
            .into_iter()
            .filter(|(kind, _, _)| kind == TIMELINE_REVIEWED)
            .map(|(_, model, agent_type)| (model, agent_type))
            .collect();
        assert_eq!(
            reviewed,
            vec![
                provenance_of("model-a", "core-reviewer"),
                provenance_of("model-b", "core-reviewer")
            ],
            "the timeline shows both rounds"
        );
        assert!(
            timeline_provenance(&timeline)
                .iter()
                .all(|(kind, model, agent_type)| kind == TIMELINE_REVIEWED
                    || (model.is_empty() && agent_type.is_empty())),
            "only reviewed rows carry provenance"
        );

        let public = f.svc.public_get(mr.id.clone(), String::new(), 0).await.unwrap();
        assert_eq!(
            provenance_of(&public.reviewers[0].model, &public.reviewers[0].agent_type),
            provenance_of("model-b", "core-reviewer")
        );
        let public_comments: Vec<_> = public
            .comments
            .iter()
            .map(|c| provenance_of(&c.model, &c.agent_type))
            .collect();
        assert_eq!(public_comments, comments);
        let public_timeline = f
            .svc
            .public_timeline(mr.id.clone(), String::new(), MAX_TIMELINE_LIMIT)
            .await
            .unwrap();
        assert_eq!(timeline_provenance(&public_timeline), timeline_provenance(&timeline));
    })
    .await;
}

#[tokio::test]
async fn a_reviewer_back_at_requested_or_whose_latest_verdict_declared_none_shows_none() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let (author, rex) = (user(), user());
    with_cleanup(&pool, vec![repository.clone()], async move {
        let mr = public_request(&f, &repository, &author, &rex).await;
        review_with(&f, &rex, &mr.id, "approve", "", "model-a", "core-reviewer")
            .await
            .unwrap();

        // Removed and named again: requested, with the old verdict still on the timeline.
        for named in [Vec::new(), vec!["Rex#0002".to_string()]] {
            f.svc
                .set_reviewers(Identity::user(&author), mr.id.clone(), named)
                .await
                .unwrap();
        }
        let view = get_view(&f, &author, &mr.id).await;
        assert_eq!(view.reviewers[0].state, REVIEWER_REQUESTED);
        assert_eq!(
            provenance_of(&view.reviewers[0].model, &view.reviewers[0].agent_type),
            provenance_of("", "")
        );

        // A later verdict without provenance hides the earlier one.
        let latest = review_with(&f, &rex, &mr.id, "approve", "", "", "").await.unwrap();
        assert_eq!(provenance_of(&latest.model, &latest.agent_type), provenance_of("", ""));
        let view = get_view(&f, &author, &mr.id).await;
        assert_eq!(view.reviewers[0].state, REVIEWER_APPROVED);
        assert_eq!(
            provenance_of(&view.reviewers[0].model, &view.reviewers[0].agent_type),
            provenance_of("", "")
        );
    })
    .await;
}

//! What a merged or closed merge request still takes: a reply and a resolve, nothing else.

use reviewapi::{STATE_CLOSED, STATE_MERGED, TIMELINE_RESOLVED};

use super::purge::reader;
use super::*;

#[tokio::test]
async fn a_closed_or_merged_request_takes_a_reply_and_a_resolve_only() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let author = reader(&f, &repository, "Ann#0001");
        let reviewer = reader(&f, &repository, "Rex#0002");
        let starter = user();
        f.authz.grant_read(&starter, &repository);
        f.directory.insert(&starter, "Sam#0003");
        for state in [STATE_CLOSED, STATE_MERGED] {
            let mr = create_with(&f, &author, &repository, &lore_id(), 1, &[]).await;
            let own = comment_on(&f, &starter, &mr.id, "mine", "").await.unwrap();
            let other = comment_on(&f, &reviewer, &mr.id, "a finding", "").await.unwrap();
            set_state(&p, &mr.id, state).await;
            let (who, id) = (Identity::user(&author), mr.id.clone());
            let before = comment_count(&p, &mr.id).await;

            let conflicts = [
                ("a thread", comment_on(&f, &author, &id, "late", "").await.map(|_| ())),
                ("ready", f.svc.ready(who.clone(), id.clone()).await.map(|_| ())),
                (
                    "edit",
                    f.svc
                        .edit(who.clone(), id.clone(), "Late".into(), String::new())
                        .await
                        .map(|_| ()),
                ),
                ("reviewers", set_list(&f, &author, &id, &["Rex#0002"]).await.map(|_| ())),
                (
                    "a verdict",
                    f.svc
                        .review(
                            Identity::user(&reviewer),
                            id.clone(),
                            "approve".into(),
                            String::new(),
                            String::new(),
                            String::new(),
                            String::new(),
                            Vec::new(),
                        )
                        .await
                        .map(|_| ()),
                ),
                (
                    "a viewed file",
                    f.svc
                        .viewed(who.clone(), id.clone(), "src/a.rs".into(), rev('a'), 1)
                        .await
                        .map(|_| ()),
                ),
                ("close", f.svc.close(who.clone(), id.clone()).await.map(|_| ())),
            ];
            for (what, result) in conflicts {
                assert_err(result, Status::Conflict, NOT_OPEN, &format!("{what} when {state}"));
            }
            assert_eq!(comment_count(&p, &id).await, before);

            // The starter only reads: it answers, and resolves its own thread but not another's.
            let reply = comment_on(&f, &starter, &id, "still true", &other.id).await.unwrap();
            assert_eq!(reply.thread_root, other.id);
            let resolve = |by: &str, comment: &str| f.svc.resolve(Identity::user(by), id.clone(), comment.to_string());
            assert_err(resolve(&starter, &other.id).await, Status::Forbidden, NOT_WRITER, state);
            resolve(&starter, &own.id).await.unwrap();
            resolve(&author, &other.id).await.unwrap();
            assert_eq!(super::source_checks::rows(&p, &id, &[TIMELINE_RESOLVED]).await.len(), 2);
            let events = events_of(&p, "review.commented", &id).await;
            assert_eq!(events.last().unwrap()["comment_id"].as_str(), Some(reply.id.as_str()));

            let stranger = user();
            f.directory.insert(&stranger, "Out#0009");
            assert_err(
                comment_on(&f, &stranger, &id, "x", &other.id).await,
                Status::NotFound,
                NO_MERGE_REQUEST,
                "a stranger's reply",
            );
        }
    })
    .await;
}

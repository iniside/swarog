//! The webhooks source: the declaration, the public payloads (never the `reviewevents` structs), the
//! cut of long text and the dispatch each write requests in its transaction.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use reviewevents::{Change, Commented, Opened};
use webhooksevents::MAX_DATA_BYTES;

use super::*;
use crate::webhook_source::{self, Changed, Fact};

async fn dispatches(pool: &PgPool, repository: &str) -> Vec<serde_json::Value> {
    sqlx::query_scalar(
        "SELECT payload FROM asyncevents.events WHERE topic = 'webhooks.dispatch_requested' \
           AND payload->>'source' = 'review' AND payload->>'resource' = $1 ORDER BY created_at, tie_breaker",
    )
    .bind(repository)
    .fetch_all(pool)
    .await
    .unwrap()
}

fn opened(description: String) -> Opened {
    Opened {
        merge_request_id: "mr-1".into(),
        repository: lore_id(),
        number: 7,
        source_branch: lore_id(),
        target_branch: lore_id(),
        title: "Add the forest level".into(),
        description,
        author_id: user(),
        author_handle: "Ann#0001".into(),
        draft: 1,
        reviewer_ids: vec![user()],
    }
}

#[test]
fn the_declaration_lists_seven_types_of_the_lorehub_kind_with_its_manage_actions() {
    let declared = webhook_source::declaration();
    assert_eq!(
        (declared.source.as_str(), declared.kind.as_str()),
        ("review", "lorehub")
    );
    assert_eq!(declared.manage_actions, vec!["admin".to_string(), "owner".to_string()]);
    let names: Vec<_> = declared.event_types.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "merge_request.opened",
            "merge_request.updated",
            "merge_request.commented",
            "merge_request.reviewed",
            "merge_request.closed",
            "merge_request.reopened",
            "merge_request.merged",
        ]
    );
    assert!(declared
        .event_types
        .iter()
        .all(|t| t.version == 1 && t.read_action == "read"));
}

#[test]
fn a_long_description_is_cut_to_fit_with_its_flag() {
    // A control character is six bytes of JSON: 12 KiB of them is over the limit.
    let long = "\u{1}".repeat(12 * 1024);
    let event = opened(long.clone());
    let public = event.public().unwrap().expect("a cut payload still fits");
    assert_eq!(public.event_type, "merge_request.opened");
    assert_eq!(public.resource, event.repository);
    assert!(serde_json::to_vec(&public.data).unwrap().len() <= MAX_DATA_BYTES);
    assert_eq!(public.data["description_truncated"], true);
    let kept = public.data["description"].as_str().unwrap();
    assert!(!kept.is_empty() && kept.len() < long.len() && long.starts_with(kept));

    let short = opened("Closes TRK-12".into()).public().unwrap().unwrap();
    assert_eq!(short.data["description_truncated"], false);
    assert_eq!(short.data["description"], "Closes TRK-12");
    assert_eq!(short.data["draft"], true, "draft is a bool in the public payload");
    assert!(
        short.data.get("author_handle").is_none(),
        "only the fields the contract names"
    );
}

#[test]
fn a_comment_body_is_cut_on_a_char_boundary_and_a_payload_without_text_to_cut_is_not_sent() {
    let event = Commented {
        merge_request_id: "mr-1".into(),
        repository: lore_id(),
        number: 7,
        title: "T".into(),
        author_id: user(),
        comment_id: "c-2".into(),
        thread_root: String::new(),
        actor_id: user(),
        actor_handle: "Bob#5678".into(),
        body: "\u{20ac}".repeat(30_000),
        file: "a.rs".into(),
        line: 3,
        revision: rev('c'),
        draft: 0,
        reviewer_ids: Vec::new(),
        mentioned_ids: Vec::new(),
        side: "new".into(),
        review_id: String::new(),
    };
    let public = event.public().unwrap().unwrap();
    assert_eq!(public.data["body_truncated"], true);
    assert!(serde_json::to_vec(&public.data).unwrap().len() <= MAX_DATA_BYTES);

    let mut crowded = opened(String::new());
    crowded.reviewer_ids = (0..3000).map(|_| user()).collect();
    assert!(crowded.public().unwrap().is_none(), "nothing left to cut: not sent");
}

#[tokio::test]
async fn keep_declared_retries_with_backoff_then_redeclares_every_day_and_goes_red_when_that_fails() {
    let state = webhook_source::State::new();
    assert!(state.get().is_err(), "red until a declaration lands");
    let slept = std::sync::Mutex::new(Vec::new());
    let calls = AtomicUsize::new(0);
    let sleep = |d: Duration| {
        let n = {
            let mut slept = slept.lock().unwrap();
            slept.push((d, state.get().is_ok()));
            slept.len()
        };
        async move {
            if n >= 4 {
                std::future::pending::<()>().await;
            }
        }
    };
    let declare = || {
        let n = calls.fetch_add(1, Ordering::SeqCst);
        async move {
            if n < 2 || n == 3 {
                anyhow::bail!("bus down");
            }
            Ok(())
        }
    };
    let _ = tokio::time::timeout(
        Duration::from_secs(5),
        webhook_source::keep_declared(&state, sleep, declare),
    )
    .await;
    assert_eq!(calls.load(Ordering::SeqCst), 4);
    assert_eq!(
        *slept.lock().unwrap(),
        vec![
            (Duration::from_secs(1), false),
            (Duration::from_secs(2), false),
            (webhook_source::REDECLARE_EVERY, true),
            (Duration::from_secs(1), false),
        ],
        "backoff doubles, a landed declaration waits a day, a failing re-declaration is red and backs off"
    );
    assert!(state.get().is_err());
}

#[tokio::test]
async fn each_write_requests_one_dispatch_with_the_public_payload_in_its_transaction() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let (author, named) = (user(), user());
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        f.authz.grant_write(&author, &repository);
        f.authz.grant_write(&named, &repository);
        f.directory.insert(&author, "Ann#0001");
        f.directory.insert(&named, "Rex#0002");
        let mr = create_with(&f, &author, &repository, &target, 1, &["Rex#0002"]).await;
        let id = Identity::user(&author);
        f.svc.ready(id.clone(), mr.id.clone()).await.unwrap();
        f.svc
            .edit(id.clone(), mr.id.clone(), "Better".into(), "Why".into())
            .await
            .unwrap();
        let comment = f
            .svc
            .comment(
                Identity::user(&named),
                mr.id.clone(),
                "Why?".into(),
                "src/a.rs".into(),
                7,
                "new".into(),
                rev('c'),
                String::new(),
                String::new(),
                String::new(),
            )
            .await
            .unwrap();
        f.svc
            .review(
                Identity::user(&named),
                mr.id.clone(),
                "approve".into(),
                "Fine".into(),
                String::new(),
                String::new(),
                String::new(),
                Vec::new(),
            )
            .await
            .unwrap();
        f.svc.close(id.clone(), mr.id.clone()).await.unwrap();
        f.svc.reopen(id.clone(), mr.id.clone()).await.unwrap();
        // The only write with a non-empty `added_reviewer_ids`: Rex stays, Gus is new.
        let (gus, admin) = (user(), user());
        f.authz.grant_write(&gus, &repository);
        f.authz.grant_read(&admin, &repository);
        f.directory.insert(&gus, "Gus#0003");
        f.svc
            .set_reviewers(id.clone(), mr.id.clone(), vec!["Rex#0002".into(), "Gus#0003".into()])
            .await
            .unwrap();
        // The override posts a comment: the one `commented` webhook that has no caller-given text.
        f.authz
            .grant_action(&admin, Some(&repository), lorehubapi::ADMIN_ACTION);
        let wide = reviewapi::RepositoryRules {
            review_required: true,
            round_limit: 3,
            approvals_required: 1,
            override_allowed: true,
            revision: 0,
            required_checks: Default::default(),
            branch_cleanup: Default::default(),
            branch_approvals: Default::default(),
            path_owners: Default::default(),
        };
        f.svc
            .set_rules(Identity::user(&admin), repository.clone(), wide, 0)
            .await
            .unwrap();
        let overridden = f
            .svc
            .override_review(id.clone(), mr.id.clone(), mr.source_head.clone(), "away".into())
            .await
            .unwrap();

        let sent = dispatches(&p, &repository).await;
        let types: Vec<_> = sent.iter().map(|d| d["event_type"].as_str().unwrap()).collect();
        assert_eq!(
            types,
            [
                "merge_request.opened",
                "merge_request.updated",
                "merge_request.updated",
                "merge_request.commented",
                "merge_request.reviewed",
                "merge_request.closed",
                "merge_request.reopened",
                "merge_request.updated",
                "merge_request.commented",
            ]
        );
        for d in &sent {
            assert_eq!(
                (d["kind"].as_str(), d["event_version"].as_u64()),
                (Some("lorehub"), Some(1))
            );
            assert!(d["occurred_at"].as_str().unwrap().ends_with('Z'));
            let data = &d["data"];
            assert_eq!(
                (data["merge_request_id"].as_str(), data["number"].as_i64()),
                (Some(mr.id.as_str()), Some(mr.number))
            );
            assert_eq!(data["repository"].as_str(), Some(repository.as_str()));
            assert!(data["title"].is_string());
            assert_eq!(d["resource"].as_str(), Some(repository.as_str()));
        }
        let data = |i: usize| &sent[i]["data"];
        assert_eq!(data(0)["draft"], true);
        assert_eq!(data(0)["author_id"].as_str(), Some(author.as_str()));
        assert_eq!(data(0)["reviewer_ids"][0].as_str(), Some(named.as_str()));
        assert_eq!(data(0)["source_branch"].as_str(), Some(mr.source_branch.as_str()));
        assert_eq!(
            (data(1)["change"].as_str(), data(1)["draft"].as_bool()),
            (Some("ready"), Some(false))
        );
        assert_eq!(data(1)["actor_handle"], "Ann#0001");
        assert_eq!(
            (data(2)["change"].as_str(), data(2)["title"].as_str()),
            (Some("edited"), Some("Better"))
        );
        assert_eq!(data(2)["description"], "Why");
        assert_eq!(data(3)["comment_id"].as_str(), Some(comment.id.as_str()));
        assert_eq!(
            (
                data(3)["body"].as_str(),
                data(3)["file"].as_str(),
                data(3)["line"].as_i64(),
                data(3)["side"].as_str()
            ),
            (Some("Why?"), Some("src/a.rs"), Some(7), Some("new"))
        );
        assert_eq!(data(3)["actor_id"].as_str(), Some(named.as_str()));
        assert_eq!(
            (data(4)["verdict"].as_str(), data(4)["body"].as_str()),
            (Some("approve"), Some("Fine"))
        );
        assert_eq!(data(5)["actor_handle"], "Ann#0001");
        assert_eq!(data(6)["actor_id"].as_str(), Some(author.as_str()));
        assert_eq!(
            (data(7)["change"].as_str(), data(7)["actor_id"].as_str()),
            (Some("reviewers"), Some(author.as_str()))
        );
        assert_eq!(data(7)["actor_handle"], "Ann#0001");
        assert_eq!(data(7)["draft"], false);
        let mut reviewers: Vec<_> = data(7)["reviewer_ids"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r.as_str().unwrap())
            .collect();
        reviewers.sort_unstable();
        let mut both = [named.as_str(), gus.as_str()];
        both.sort_unstable();
        assert_eq!(reviewers, both);
        assert_eq!(
            data(7)["added_reviewer_ids"].as_array().unwrap().len(),
            1,
            "only the user who was not a reviewer before"
        );
        assert_eq!(data(7)["added_reviewer_ids"][0].as_str(), Some(gus.as_str()));
        assert_eq!(data(8)["comment_id"].as_str(), Some(overridden.id.as_str()));
        assert_eq!(
            (
                data(8)["body"].as_str(),
                data(8)["actor_id"].as_str(),
                data(8)["file"].as_str()
            ),
            (
                Some("merged despite changes requested: away"),
                Some(author.as_str()),
                Some("")
            )
        );
        assert_eq!(data(8)["actor_handle"], "Ann#0001");
        assert!(
            data(0).get("author_handle").is_none() && data(3).get("mentioned_ids").is_none(),
            "review's own payload, not the reviewevents struct"
        );
    })
    .await;
}

#[tokio::test]
async fn a_failing_append_leaves_no_dispatch_and_no_write() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired_with_failing_bus(&pool).await;
    let (repository, target) = (lore_id(), lore_id());
    let author = user();
    let p = pool.clone();
    with_cleanup(&pool, vec![repository.clone()], async move {
        f.authz.grant_write(&author, &repository);
        f.directory.insert(&author, "Ann#0001");
        assert!(create_plain(&f, &author, &repository, &lore_id(), &target)
            .await
            .is_err());
        assert_eq!(rows_in(&p, &repository).await, 0);
        assert!(dispatches(&p, &repository).await.is_empty());
    })
    .await;
}

#[test]
fn the_updated_change_is_review_s_own_enum_with_the_wire_strings_pinned() {
    for (change, wire) in [
        (Change::Ready, "ready"),
        (Change::Reviewers, "reviewers"),
        (Change::Edited, "edited"),
    ] {
        assert_eq!(serde_json::to_value(Changed::from(change)).unwrap(), wire);
    }
}

/// Every `review.*` emit goes through `webhook_source::emit`, which sends the webhook in the same
/// transaction: a bare bus emit compiles and sends none.
#[test]
fn only_the_webhook_source_emits() {
    // Built from parts, so this file holds no match of its own.
    let needles = [["emit", "_tx"].concat(), [".emit", "("].concat()];
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let helper = src.join("webhook_source.rs");
    fn sources(dir: &std::path::Path, found: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                sources(&path, found);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                found.push(path);
            }
        }
    }
    let mut files = Vec::new();
    sources(&src, &mut files);
    assert!(files.contains(&helper), "the scan sees {}", helper.display());
    assert!(files.contains(&src.join("service.rs")), "the scan sees service.rs");
    let mut bare = Vec::new();
    for file in files.iter().filter(|file| **file != helper) {
        let text = std::fs::read_to_string(file).unwrap();
        for (n, line) in text.lines().enumerate() {
            if needles.iter().any(|needle| line.contains(needle.as_str())) {
                bare.push(format!("{}:{}", file.display(), n + 1));
            }
        }
    }
    assert!(
        bare.is_empty(),
        "emit through webhook_source::emit, which requests the webhook in the same transaction: {bare:?}"
    );
    let own = std::fs::read_to_string(&helper).unwrap();
    assert!(
        own.contains(needles[0].as_str()),
        "the needle matches the helper's own emit"
    );
}

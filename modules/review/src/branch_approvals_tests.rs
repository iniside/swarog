//! `set_branch_approvals` and the number of the target branch in the merge gate.

use std::time::Duration;

use lorehubapi::ADMIN_ACTION;
use reviewapi::{
    BranchApproval, BranchApprovals, MergeRequestView, RepositoryRules, MAX_APPROVALS_REQUIRED, MAX_BRANCH_APPROVALS,
    VERDICT_APPROVE,
};
use tokio::sync::Notify;

use super::purge::{fired, reader, repository_changed, user_deleted, with_purge_cleanup};
use super::*;
use crate::branch_approvals::AT_ONCE;
use crate::checks::{APPROVALS_MOVED, BRANCHES_UNREADABLE, BRANCH_NAMED_TWICE, MAY_NOT_SET_APPROVALS, NO_SUCH_BRANCH};

/// The longest a test waits for a call that another one holds up.
const PATIENCE: Duration = Duration::from_secs(30);

fn admin(f: &Fixture, repository: &str) -> String {
    let id = user();
    f.authz.grant_read(&id, repository);
    f.authz.grant_action(&id, Some(repository), ADMIN_ACTION);
    id
}

async fn save(
    f: &Fixture,
    caller: &str,
    repository: &str,
    branches: &[(&str, i64)],
    revision: i64,
) -> Result<BranchApprovals, Error> {
    let branches = branches
        .iter()
        .map(|(branch, approvals)| BranchApproval {
            branch: branch.to_string(),
            approvals: *approvals,
        })
        .collect();
    f.svc
        .set_branch_approvals(Identity::user(caller), repository.to_string(), branches, revision)
        .await
}

async fn set_rules(f: &Fixture, caller: &str, repository: &str, rules: RepositoryRules) -> RepositoryRules {
    let revision = rules.revision;
    f.svc
        .set_rules(Identity::user(caller), repository.to_string(), rules, revision)
        .await
        .unwrap()
}

async fn stored(f: &Fixture, caller: &str, repository: &str) -> BranchApprovals {
    let rules = f.svc.rules(Identity::user(caller), repository.to_string()).await;
    rules.unwrap().branch_approvals
}

async fn approve(f: &Fixture, reviewer: &str, merge_request_id: &str) {
    f.svc
        .review(
            Identity::user(reviewer),
            merge_request_id.to_string(),
            VERDICT_APPROVE.to_string(),
            String::new(),
            String::new(),
            String::new(),
            String::new(),
            Vec::new(),
        )
        .await
        .unwrap();
}

/// What `get` answers, after checking that `publicGet` and the row of `list` say the same.
async fn agreed(f: &Fixture, caller: &str, merge_request: &MergeRequest) -> MergeRequestView {
    let id = &merge_request.id;
    let view = f
        .svc
        .get(Identity::user(caller), id.clone(), String::new(), 0)
        .await
        .unwrap();
    let public = f.svc.public_get(id.clone(), String::new(), 0).await.unwrap();
    assert_eq!(
        (public.approvals_required, public.merge_allowed, &public.merge_blockers),
        (view.approvals_required, view.merge_allowed, &view.merge_blockers),
        "publicGet"
    );
    let page = f
        .svc
        .list(
            Identity::user(caller),
            merge_request.repository.clone(),
            String::new(),
            String::new(),
            String::new(),
            String::new(),
            0,
            true,
        )
        .await
        .unwrap();
    let row = page.review_states.iter().find(|s| s.merge_request_id == *id).unwrap();
    assert_eq!(
        (row.approvals, row.merge_allowed),
        (view.approvals, view.merge_allowed),
        "list"
    );
    view
}

/// `(approvals_required, merge_allowed, merge_blockers)` as the three reads agree on.
async fn gate(f: &Fixture, caller: &str, merge_request: &MergeRequest) -> (Option<i64>, bool, Vec<String>) {
    let view = agreed(f, caller, merge_request).await;
    assert_eq!(view.review_blocked, !view.merge_allowed);
    (view.approvals_required, view.merge_allowed, view.merge_blockers)
}

fn waits(given: i64, asked: i64) -> (Option<i64>, bool, Vec<String>) {
    let line = format!("{given} of {asked} required approvals at the current head");
    (Some(asked), false, vec![line])
}

fn passes(asked: Option<i64>) -> (Option<i64>, bool, Vec<String>) {
    (asked, true, Vec::new())
}

#[tokio::test]
async fn the_number_of_the_target_replaces_the_repositorys() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    with_cleanup(&pool, vec![repository.clone()], async move {
        f.lore.public.lock().unwrap().push(repository.clone());
        let boss = admin(&f, &repository);
        let (ann, rex, max) = (
            reader(&f, &repository, "Ann#0001"),
            reader(&f, &repository, "Rex#0002"),
            reader(&f, &repository, "Max#0003"),
        );
        let two = RepositoryRules {
            approvals_required: 2,
            round_limit: 5,
            ..RepositoryRules::default()
        };
        set_rules(&f, &boss, &repository, two).await;
        let (higher, lower, zero, none) = (lore_id(), lore_id(), lore_id(), lore_id());
        let list = [(higher.as_str(), 3), (lower.as_str(), 1), (zero.as_str(), 0)];
        save(&f, &boss, &repository, &list, 0).await.unwrap();

        let mut opened = Vec::new();
        for target in [&higher, &lower, &zero, &none] {
            opened.push(create_with(&f, &ann, &repository, target, 0, &["Rex#0002", "Max#0003"]).await);
        }
        let [to_higher, to_lower, to_zero, to_none] = &opened[..] else {
            unreachable!()
        };
        assert_eq!(gate(&f, &ann, to_higher).await, waits(0, 3));
        assert_eq!(gate(&f, &ann, to_lower).await, waits(0, 1));
        assert_eq!(gate(&f, &ann, to_zero).await, passes(Some(0)));
        assert_eq!(gate(&f, &ann, to_none).await, waits(0, 2));

        for mr in &opened {
            approve(&f, &rex, &mr.id).await;
        }
        assert_eq!(gate(&f, &ann, to_lower).await, passes(Some(1)));
        assert_eq!(gate(&f, &ann, to_none).await, waits(1, 2));
        for mr in &opened {
            approve(&f, &max, &mr.id).await;
        }
        assert_eq!(gate(&f, &ann, to_higher).await, waits(2, 3));
        assert_eq!(gate(&f, &ann, to_none).await, passes(Some(2)));
    })
    .await;
}

#[tokio::test]
async fn review_off_an_override_and_the_round_limit_lift_the_number() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    with_cleanup(&pool, vec![repository.clone()], async move {
        f.lore.public.lock().unwrap().push(repository.clone());
        let boss = admin(&f, &repository);
        let (ann, rex) = (reader(&f, &repository, "Ann#0001"), reader(&f, &repository, "Rex#0002"));
        let main = lore_id();
        save(&f, &boss, &repository, &[(&main, 3)], 0).await.unwrap();
        let (overridden, reviewed) = (
            create_with(&f, &ann, &repository, &main, 0, &["Rex#0002"]).await,
            create_with(&f, &ann, &repository, &main, 0, &["Rex#0002"]).await,
        );
        f.svc
            .override_review(
                Identity::user(&ann),
                overridden.id.clone(),
                overridden.source_head.clone(),
                "nobody is here".into(),
            )
            .await
            .unwrap();
        assert_eq!(gate(&f, &ann, &overridden).await, passes(Some(3)));

        approve(&f, &rex, &reviewed.id).await;
        assert_eq!(
            gate(&f, &ann, &reviewed).await,
            waits(1, 3),
            "one verdict, two are the limit"
        );
        approve(&f, &rex, &reviewed.id).await;
        assert_eq!(
            gate(&f, &ann, &reviewed).await,
            passes(Some(3)),
            "the round limit, one approval"
        );

        let rules = RepositoryRules {
            review_required: false,
            ..RepositoryRules::default()
        };
        set_rules(&f, &boss, &repository, rules).await;
        let fresh = create_with(&f, &ann, &repository, &main, 0, &[]).await;
        assert_eq!(gate(&f, &ann, &fresh).await, passes(None));
        let view = agreed(&f, &ann, &fresh).await;
        let sent = serde_json::to_value(&view).unwrap();
        assert!(sent.get("approvals_required").is_none(), "absent, not null or 0");
    })
    .await;
}

#[tokio::test]
async fn a_save_needs_admin_or_owner_and_asks_lorehub_nothing_before() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let writer = reader(&f, &repository, "Ann#0001");
        let (boss, owner) = (admin(&f, &repository), user());
        f.authz.grant_read(&owner, &repository);
        f.authz.grant_action(&owner, None, lorehubapi::OWNER_ACTION);
        let main = lore_id();
        assert_err(
            save(&f, &writer, &repository, &[(&main, 2)], 0).await,
            Status::Forbidden,
            MAY_NOT_SET_APPROVALS,
            "a writer",
        );
        assert_err(
            save(&f, &user(), &repository, &[(&main, 2)], 0).await,
            Status::NotFound,
            NO_REPOSITORY,
            "a caller without read",
        );
        assert!(f.lore.head_calls.lock().unwrap().is_empty(), "no branch was read");
        assert_eq!(stored(&f, &writer, &repository).await, BranchApprovals::default());

        let first = save(&f, &boss, &repository, &[(&main, 2)], 0).await.unwrap();
        assert_eq!(first.revision, 1);
        assert_eq!(stored(&f, &writer, &repository).await, first, "a reader sees the list");
        assert_eq!(save(&f, &owner, &repository, &[], 1).await.unwrap().revision, 2);
        assert_eq!(
            stored(&f, &writer, &repository).await,
            BranchApprovals {
                branches: Vec::new(),
                revision: 2
            },
            "an emptied list keeps its revision"
        );
    })
    .await;
}

/// The first save has read the stored list and waits for lorehub while something else happens.
#[tokio::test]
async fn a_save_that_waited_for_lorehub_writes_only_over_the_list_and_the_right_it_started_with() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let (boss, second) = (admin(&f, &repository), admin(&f, &repository));
        let (main, stable) = (lore_id(), lore_id());
        // No stored list yet, then a stored one, then the right goes.
        for revision in 0..3 {
            let revoked = revision == 2;
            let (entered, release) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
            *f.lore.head_gate.lock().unwrap() = Some((entered.clone(), release.clone()));
            let (racer, who, on, branch) = (f.clone(), boss.clone(), repository.clone(), main.clone());
            let waiting = tokio::spawn(async move { save(&racer, &who, &on, &[(&branch, 2)], revision).await });
            tokio::time::timeout(PATIENCE, entered.notified()).await.unwrap();
            if revoked {
                f.authz.revoke_action(&boss, &repository, ADMIN_ACTION);
            } else {
                save(&f, &second, &repository, &[(&stable, 1)], revision).await.unwrap();
            }
            release.notify_one();
            let answer = tokio::time::timeout(PATIENCE, waiting).await.unwrap().unwrap();
            if revoked {
                assert_err(
                    answer,
                    Status::Forbidden,
                    MAY_NOT_SET_APPROVALS,
                    "the right was taken away",
                );
            } else {
                assert_err(answer, Status::Conflict, APPROVALS_MOVED, "the second save came first");
            }
            let kept = stored(&f, &second, &repository).await;
            assert_eq!(kept.revision, if revoked { revision } else { revision + 1 });
            assert_eq!(kept.branches[0].branch, stable);
        }
    })
    .await;
}

#[tokio::test]
async fn of_two_saves_at_once_one_wins() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let boss = admin(&f, &repository);
        let main = lore_id();
        for revision in [0, 1] {
            let (one, two) = ([(main.as_str(), 1)], [(main.as_str(), 2)]);
            let both = async {
                tokio::join!(
                    save(&f, &boss, &repository, &one, revision),
                    save(&f, &boss, &repository, &two, revision),
                )
            };
            let (one, two) = tokio::time::timeout(PATIENCE, both).await.unwrap();
            let (won, lost) = if one.is_ok() { (one, two) } else { (two, one) };
            let won = won.unwrap();
            assert_err(lost, Status::Conflict, APPROVALS_MOVED, "the later save");
            assert_eq!(won.revision, revision + 1);
            assert_eq!(stored(&f, &boss, &repository).await, won);
        }
    })
    .await;
}

#[tokio::test]
async fn an_older_callers_set_rules_leaves_the_numbers() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let boss = admin(&f, &repository);
        let main = lore_id();
        let list = save(&f, &boss, &repository, &[(&main, 2)], 0).await.unwrap();
        let old: RepositoryRules = serde_json::from_value(serde_json::json!({
            "review_required": true, "round_limit": 3, "approvals_required": 0, "override_allowed": false, "revision": 0,
        }))
        .unwrap();
        let answer = set_rules(&f, &boss, &repository, old).await;
        assert_eq!((answer.round_limit, answer.revision), (3, 1));
        assert_eq!(answer.branch_approvals, list, "set_rules answers the stored list");
        assert_eq!(stored(&f, &boss, &repository).await, list);
    })
    .await;
}

#[tokio::test]
async fn an_added_branch_must_exist_and_a_kept_one_need_not() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let boss = admin(&f, &repository);
        let (main, old, empty) = (lore_id(), lore_id(), lore_id());
        f.lore.no_head.lock().unwrap().push(empty.clone());
        let list = [(main.as_str(), 2), (old.as_str(), 1), (empty.as_str(), 1)];
        save(&f, &boss, &repository, &list, 0).await.unwrap();

        f.lore.unknown.lock().unwrap().push(old.clone());
        f.lore.head_calls.lock().unwrap().clear();
        let list = [(main.as_str(), 3), (old.as_str(), 1)];
        let kept = save(&f, &boss, &repository, &list, 1).await.unwrap();
        assert_eq!((kept.revision, kept.branches.len()), (2, 2), "the deleted branch stays");
        assert!(
            f.lore.head_calls.lock().unwrap().is_empty(),
            "a branch on the list is not read"
        );

        save(&f, &boss, &repository, &[(&main, 3)], 2).await.unwrap();
        assert_err(
            save(&f, &boss, &repository, &list, 2).await,
            Status::Conflict,
            APPROVALS_MOVED,
            "a caller who still saw the deleted branch hears of the other save, not of the branch",
        );
        assert_err(
            save(&f, &boss, &repository, &list, 3).await,
            Status::Invalid,
            &format!("{NO_SUCH_BRANCH} {old}"),
            "a deleted branch added again",
        );
        assert_eq!(*f.lore.head_calls.lock().unwrap(), [old.as_str()], "only the added one");
        assert_eq!(stored(&f, &boss, &repository).await.revision, 3);
    })
    .await;
}

#[tokio::test]
async fn an_unread_added_branch_is_unavailable_and_never_unknown() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let boss = admin(&f, &repository);
        let (main, other) = (lore_id(), lore_id());
        save(&f, &boss, &repository, &[(&main, 2)], 0).await.unwrap();
        let list = [(main.as_str(), 2), (other.as_str(), 1)];
        let failures: [fn() -> Error; 4] = [
            || Error::unavailable("lorehub: loreserver at 10.0.0.7 is away"),
            || Error::internal("lorehub: odd head"),
            || Error::not_found("no such method"),
            || Error::invalid("lorehub: odd id"),
        ];
        for failure in failures {
            *f.lore.head_failure.lock().unwrap() = Some(failure);
            let e = save(&f, &boss, &repository, &list, 1).await.unwrap_err();
            assert_eq!((e.status, e.msg.as_str()), (Status::Unavailable, BRANCHES_UNREADABLE));
        }
        let kept = save(&f, &boss, &repository, &[(&main, 1)], 1).await.unwrap();
        assert_eq!(kept.revision, 2, "a save that adds nothing needs no lorehub");

        *f.lore.head_failure.lock().unwrap() = None;
        *f.lore.head_gate.lock().unwrap() = Some((Arc::new(Notify::new()), Arc::new(Notify::new())));
        let added = [other.as_str()];
        let slow = f
            .svc
            .check_added_branches(&repository, &added, Duration::from_millis(100));
        let slow = tokio::time::timeout(PATIENCE, slow).await.unwrap();
        assert_err(
            slow,
            Status::Unavailable,
            BRANCHES_UNREADABLE,
            "a branch that is never answered",
        );
    })
    .await;
}

#[tokio::test]
async fn the_list_is_bounded_and_takes_ids_alone() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let boss = admin(&f, &repository);
        let ids: Vec<String> = (0..=MAX_BRANCH_APPROVALS).map(|_| lore_id()).collect();
        let many: Vec<(&str, i64)> = ids.iter().map(|id| (id.as_str(), MAX_APPROVALS_REQUIRED)).collect();
        let main = ids[0].as_str();
        type Refused<'a> = (&'a [(&'a str, i64)], i64, &'a str);
        let refused: [Refused<'_>; 6] = [
            (&many, 0, "at most 50 branches"),
            (&[("main", 1)], 0, "branch must be"),
            (&[(main, 1), (main, 2)], 0, BRANCH_NAMED_TWICE),
            (&[(main, MAX_APPROVALS_REQUIRED + 1)], 0, "approvals must be 0 to 10"),
            (&[(main, -1)], 0, "approvals must be 0 to 10"),
            (&[(main, 1)], -1, "revision must not be negative"),
        ];
        for (list, revision, why) in refused {
            assert_err(
                save(&f, &boss, &repository, list, revision).await,
                Status::Invalid,
                why,
                why,
            );
        }
        assert!(f.lore.head_calls.lock().unwrap().is_empty());

        let most = save(&f, &boss, &repository, &many[1..], 0).await.unwrap();
        assert_eq!(most.branches.len(), MAX_BRANCH_APPROVALS);
        let order: Vec<&str> = most.branches.iter().map(|b| b.branch.as_str()).collect();
        assert_eq!(order, ids[1..], "the order it was set in");
        assert_eq!(f.lore.head_calls.lock().unwrap().len(), MAX_BRANCH_APPROVALS);
        assert_eq!(f.lore.heads_in_flight.lock().unwrap().1, AT_ONCE);
    })
    .await;
}

#[tokio::test]
async fn a_purged_user_leaves_the_list_and_a_purged_repository_none() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let gone = user();
    let p = pool.clone();
    let users = vec![gone.clone()];
    with_purge_cleanup(&pool, vec![repository.clone()], users, async move {
        let _purges = PURGES.lock().await;
        let boss = admin(&f, &repository);
        f.authz.grant_read(&gone, &repository);
        f.authz.grant_action(&gone, Some(&repository), ADMIN_ACTION);
        let main = lore_id();
        let list = save(&f, &gone, &repository, &[(&main, 2)], 0).await.unwrap();

        user_deleted(&f, &p, &gone).await;
        fired(&f, &p, schedulerevents::schedule_names::USER_PURGE).await;
        let by = || async {
            sqlx::query_scalar::<_, String>("SELECT updated_by FROM review.branch_approvals WHERE repository = $1")
                .bind(&repository)
                .fetch_optional(&p)
                .await
                .unwrap()
        };
        assert_eq!(by().await.as_deref(), Some(""));
        assert_eq!(stored(&f, &boss, &repository).await, list, "the list stays");

        repository_changed(&f, &p, &repository, lorehubevents::CHANGE_UNREGISTERED).await;
        assert_err(
            save(&f, &boss, &repository, &[(&main, 1)], 1).await,
            Status::NotFound,
            NO_REPOSITORY,
            "a save in a repository being removed",
        );
        fired(&f, &p, schedulerevents::schedule_names::USER_PURGE).await;
        assert_eq!(by().await, None);
    })
    .await;
}

/// Counts the statements that read the numbers, as sqlx logs them on this thread.
struct Reads(Arc<AtomicUsize>);

struct NamesTheTable(bool);

impl tracing::field::Visit for NamesTheTable {
    fn record_debug(&mut self, _: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        self.0 |= format!("{value:?}").contains("review.branch_approvals");
    }
}

impl tracing::Subscriber for Reads {
    fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
        true
    }
    fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }
    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
    fn event(&self, event: &tracing::Event<'_>) {
        let mut names = NamesTheTable(false);
        event.record(&mut names);
        self.0.fetch_add(usize::from(names.0), Ordering::SeqCst);
    }
    fn enter(&self, _: &tracing::span::Id) {}
    fn exit(&self, _: &tracing::span::Id) {}
}

#[tokio::test]
async fn a_list_over_two_repositories_reads_the_numbers_once_for_each() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (first, second) = (lore_id(), lore_id());
    let reads = Arc::new(AtomicUsize::new(0));
    let _counting = tracing::subscriber::set_default(Reads(reads.clone()));
    with_cleanup(&pool, vec![first.clone(), second.clone()], async move {
        let ann = reader(&f, &first, "Ann#0001");
        f.authz.grant_write(&ann, &second);
        let main = lore_id();
        for (repository, approvals) in [(&first, 0), (&second, 2)] {
            let boss = admin(&f, repository);
            save(&f, &boss, repository, &[(&main, approvals)], 0).await.unwrap();
            for _ in 0..3 {
                create_with(&f, &ann, repository, &main, 0, &[]).await;
            }
        }
        // Another test's thread may have registered sqlx's log line as unwanted while this one subscribed.
        tracing::callsite::rebuild_interest_cache();
        reads.store(0, Ordering::SeqCst);
        let page = f
            .svc
            .list(
                Identity::user(&ann),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                String::new(),
                0,
                true,
            )
            .await
            .unwrap();
        assert_eq!(reads.load(Ordering::SeqCst), 2, "one read per repository, six rows");
        assert_eq!(page.items.len(), 6);
        for (item, state) in page.items.iter().zip(&page.review_states) {
            assert_eq!(
                state.merge_allowed,
                item.repository == first,
                "each row under its own repository's number"
            );
        }
    })
    .await;
}

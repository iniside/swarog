//! `set_path_owners`, what `rules` answers of the list, and what a purge leaves of it.

use std::time::Duration;

use lorehubapi::{ADMIN_ACTION, REVIEW_ACTION, WRITE_ACTION};
use reviewapi::{
    OwnerRule, PathOwners, RepositoryRules, RuleOwner, SetOwnerRule, MAX_DIFFERENT_OWNERS, MAX_OWNER_PATTERN_BYTES,
    MAX_OWNER_RULES, MAX_RULE_OWNERS,
};

use super::purge::{fired, reader, repository_changed, user_deleted, with_purge_cleanup};
use super::*;
use crate::checks::{
    MAY_NOT_REVIEW, MAY_NOT_SET_OWNERS, NAMED_TWICE, NOT_A_WILDCARD, NO_OWNER, NO_SUCH_OWNER, OWNERS_MOVED,
    OWNERS_UNREADABLE, PATTERN_REPEATED,
};
use crate::path_owners::OWNERS_AT_ONCE;

/// The longest a test waits for a call that another one holds up.
const PATIENCE: Duration = Duration::from_secs(30);

pub(super) type Listed<'a> = (&'a str, &'a [&'a str]);

pub(super) fn admin(f: &Fixture, repository: &str) -> String {
    let id = user();
    f.authz.grant_read(&id, repository);
    f.authz.grant_action(&id, Some(repository), ADMIN_ACTION);
    id
}

fn list_of(rules: &[Listed<'_>]) -> Vec<SetOwnerRule> {
    rules
        .iter()
        .map(|(pattern, owners)| SetOwnerRule {
            pattern: pattern.to_string(),
            owners: owners.iter().map(|h| h.to_string()).collect(),
        })
        .collect()
}

pub(super) async fn save(
    f: &Fixture,
    caller: &str,
    repository: &str,
    rules: &[Listed<'_>],
    revision: i64,
) -> Result<PathOwners, Error> {
    f.svc
        .set_path_owners(Identity::user(caller), repository.to_string(), list_of(rules), revision)
        .await
}

async fn stored(f: &Fixture, caller: &str, repository: &str) -> PathOwners {
    let rules = f.svc.rules(Identity::user(caller), repository.to_string()).await;
    rules.unwrap().path_owners
}

/// The list as an answer without rights holds it.
fn answered(rules: &[Listed<'_>], revision: i64) -> PathOwners {
    let owner = |handle: &&str| RuleOwner {
        handle: handle.to_string(),
        may_review: None,
        right_unread: false,
    };
    PathOwners {
        rules: rules
            .iter()
            .map(|(pattern, owners)| OwnerRule {
                pattern: pattern.to_string(),
                owners: owners.iter().map(owner).collect(),
            })
            .collect(),
        revision,
    }
}

fn rights(list: &PathOwners) -> Vec<(&str, Option<bool>)> {
    let owners = list.rules.iter().flat_map(|r| &r.owners);
    owners.map(|o| (o.handle.as_str(), o.may_review)).collect()
}

fn lookups(f: &Fixture) -> usize {
    f.directory.handle_lookups.load(Ordering::SeqCst)
}

#[tokio::test]
async fn only_an_admin_or_owner_saves_and_each_caller_sees_what_the_docs_say() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    with_cleanup(&pool, vec![repository.clone()], async move {
        f.lore.public.lock().unwrap().push(repository.clone());
        let (ann, bob) = (reader(&f, &repository, "Ann#0001"), user());
        f.authz.grant_review(&bob, &repository);
        f.directory.insert(&bob, "Bob#0002");
        let (boss, owner, viewer) = (admin(&f, &repository), user(), user());
        f.authz.grant_read(&owner, &repository);
        f.authz.grant_action(&owner, None, lorehubapi::OWNER_ACTION);
        f.authz.grant_read(&viewer, &repository);
        let list: [Listed<'_>; 2] = [
            ("Content/Maps/", &["Ann#0001", "Bob#0002"]),
            ("**/*.umap", &["Ann#0001"]),
        ];

        let writer = save(&f, &ann, &repository, &list, 0).await;
        assert_err(writer, Status::Forbidden, MAY_NOT_SET_OWNERS, "a writer");
        let stranger = save(&f, &user(), &repository, &list, 0).await;
        assert_err(stranger, Status::NotFound, NO_REPOSITORY, "a caller without read");
        let anonymous = f
            .svc
            .set_path_owners(Identity::none(), repository.clone(), list_of(&list), 0)
            .await;
        assert_err(anonymous, Status::Invalid, "missing user identity", "nobody signed in");
        assert_eq!(lookups(&f), 0, "nobody was looked up for them");
        assert_eq!(stored(&f, &viewer, &repository).await, PathOwners::default());

        let first = save(&f, &boss, &repository, &list, 0).await.unwrap();
        assert_eq!(first, answered(&list, 1));
        assert_eq!(
            stored(&f, &viewer, &repository).await,
            first,
            "a reader sees handles, no rights"
        );
        f.authz.revoke_action(&bob, &repository, REVIEW_ACTION);
        for editor in [&boss, &owner] {
            assert_eq!(
                rights(&stored(&f, editor, &repository).await),
                [
                    ("Ann#0001", Some(true)),
                    ("Bob#0002", Some(false)),
                    ("Ann#0001", Some(true))
                ]
            );
        }
        let rules = f.svc.rules(Identity::user(&boss), repository.clone()).await.unwrap();
        let sent = serde_json::to_string(&(&first, &rules)).unwrap();
        for id in [&ann, &bob, &boss] {
            assert!(!sent.contains(id.as_str()), "a user id in {sent}");
        }

        let hidden = f.svc.rules(Identity::none(), repository.clone()).await;
        assert_err(
            hidden,
            Status::Invalid,
            "missing user identity",
            "rules of nobody signed in",
        );
        let mr = create_with(&f, &author(&f, &repository), &repository, &lore_id(), 0, &[]).await;
        let public = f.svc.public_get(mr.id.clone(), String::new(), 0).await.unwrap();
        let page = f
            .svc
            .public_list(repository.clone(), String::new(), String::new(), 0)
            .await
            .unwrap();
        let sent = serde_json::to_string(&(&public, &page)).unwrap();
        assert!(!sent.contains("Bob#0002") && !sent.contains("path_owners"), "{sent}");

        let emptied = save(&f, &owner, &repository, &[], 1).await.unwrap();
        assert_eq!(emptied, answered(&[], 2), "an emptied list keeps its revision");
        assert_eq!(stored(&f, &viewer, &repository).await, emptied);
    })
    .await;
}

/// A writer who owns no path.
fn author(f: &Fixture, repository: &str) -> String {
    reader(f, repository, "Zed#0009")
}

#[tokio::test]
async fn of_two_saves_at_once_one_wins_and_a_stale_one_looks_nobody_up() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let boss = admin(&f, &repository);
        reader(&f, &repository, "Ann#0001");
        for revision in [0, 1] {
            let (one, two): ([Listed<'_>; 1], [Listed<'_>; 1]) = ([("a/", &["Ann#0001"])], [("b/", &["Ann#0001"])]);
            let both = async {
                tokio::join!(
                    save(&f, &boss, &repository, &one, revision),
                    save(&f, &boss, &repository, &two, revision),
                )
            };
            let (one, two) = tokio::time::timeout(PATIENCE, both).await.unwrap();
            let (won, lost) = if one.is_ok() { (one, two) } else { (two, one) };
            let won = won.unwrap();
            assert_err(lost, Status::Conflict, OWNERS_MOVED, "the later save");
            assert_eq!(won.revision, revision + 1);
            assert_eq!(f.svc.store.rules(&repository).await.unwrap().path_owners, won);
        }
        let asked = lookups(&f);
        for revision in [0, 1, 3] {
            let stale = save(&f, &boss, &repository, &[("c/", &["Nobody#0000"])], revision).await;
            assert_err(
                stale,
                Status::Conflict,
                OWNERS_MOVED,
                "another revision than the stored one",
            );
        }
        assert_eq!(lookups(&f), asked);
    })
    .await;
}

#[tokio::test]
async fn an_older_callers_set_rules_leaves_the_owners() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let boss = admin(&f, &repository);
        reader(&f, &repository, "Ann#0001");
        let list = save(&f, &boss, &repository, &[("a/", &["Ann#0001"])], 0).await.unwrap();
        let old: RepositoryRules = serde_json::from_value(serde_json::json!({
            "review_required": true, "round_limit": 3, "approvals_required": 0, "override_allowed": false, "revision": 0,
        }))
        .unwrap();
        let answer = f
            .svc
            .set_rules(Identity::user(&boss), repository.clone(), old, 0)
            .await
            .unwrap();
        assert_eq!((answer.round_limit, answer.revision), (3, 1));
        assert_eq!(answer.path_owners, list, "set_rules answers the stored list");
    })
    .await;
}

#[tokio::test]
async fn a_refused_rule_is_named_and_asks_nobody() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let boss = admin(&f, &repository);
        reader(&f, &repository, "Ann#0001");
        let ann: &[&str] = &["Ann#0001"];
        let long = "a".repeat(MAX_OWNER_PATTERN_BYTES + 1);
        let handle = "x".repeat(MAX_HANDLE_BYTES + 1);
        let pattern = |p: &str| p.to_string();
        let mut patterns = vec![
            (String::new(), "1 to 256 bytes"),
            (long, "1 to 256 bytes"),
            (pattern("/Content/"), "a repository-relative path"),
            (pattern("Content\\Maps"), "a backslash"),
            (pattern("a/../b"), "a .. segment"),
            (pattern("a\nb"), "a control character"),
            (pattern("OK/"), PATTERN_REPEATED),
            (pattern("ŻÓŁW/"), PATTERN_REPEATED),
        ];
        patterns.extend(["a?", "a[b", "a]", "{a", "a}"].map(|p| (p.to_string(), NOT_A_WILDCARD)));
        for (refused, why) in &patterns {
            let rules: [Listed<'_>; 3] = [("ok/", ann), ("żółw/", ann), (refused, ann)];
            let answer = save(&f, &boss, &repository, &rules, 0).await;
            assert_err(answer, Status::Invalid, &format!("rule 3: {why}"), refused);
        }
        let eleven: Vec<String> = (0..=MAX_RULE_OWNERS).map(|i| format!("U#{i:04}")).collect();
        let eleven: Vec<&str> = eleven.iter().map(String::as_str).collect();
        let owners: [(&[&str], &str); 5] = [
            (&[], NO_OWNER),
            (&eleven, "at most 10 owners"),
            (&[""], "an owner's handle must not be empty"),
            (&[&handle], "an owner's handle exceeds"),
            (&["a\0b"], "an owner's handle must not contain a NUL"),
        ];
        for (refused, why) in owners {
            let answer = save(&f, &boss, &repository, &[("ok/", ann), ("b/", refused)], 0).await;
            assert_err(answer, Status::Invalid, &format!("rule 2: {why}"), why);
        }

        let names: Vec<String> = (0..=MAX_OWNER_RULES).map(|i| format!("{i}/")).collect();
        let many: Vec<Listed<'_>> = names.iter().map(|p| (p.as_str(), ann)).collect();
        assert_err(
            save(&f, &boss, &repository, &many, 0).await,
            Status::Invalid,
            "at most 50 rules",
            "a rule too many",
        );
        let people: Vec<String> = (0..=MAX_DIFFERENT_OWNERS).map(|i| format!("U#{i:04}")).collect();
        let people: Vec<&str> = people.iter().map(String::as_str).collect();
        let crowd: Vec<Listed<'_>> = names
            .iter()
            .map(String::as_str)
            .zip(people.chunks(MAX_RULE_OWNERS))
            .collect();
        assert_err(
            save(&f, &boss, &repository, &crowd, 0).await,
            Status::Invalid,
            "at most 50 different owners",
            "an owner too many",
        );
        assert_err(
            save(&f, &boss, &repository, &[("a/", ann)], -1).await,
            Status::Invalid,
            "revision must not be negative",
            "a negative revision",
        );
        assert_eq!(lookups(&f), 0);
        assert_eq!(stored(&f, &boss, &repository).await, PathOwners::default());
    })
    .await;
}

#[tokio::test]
async fn a_full_list_is_kept_in_order_and_asks_a_few_at_a_time() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let boss = admin(&f, &repository);
        let people: Vec<String> = (0..MAX_DIFFERENT_OWNERS).map(|i| format!("U#{i:04}")).collect();
        for handle in &people {
            reader(&f, &repository, handle);
        }
        let people: Vec<&str> = people.iter().map(String::as_str).collect();
        // The most stars a pattern can hold, so that the largest list compiles.
        let names: Vec<String> = (0..MAX_OWNER_RULES)
            .map(|i| format!("{}{i:02}", "*a".repeat((MAX_OWNER_PATTERN_BYTES - 2) / 2)))
            .collect();
        let groups = people.chunks(MAX_RULE_OWNERS).cycle();
        let full: Vec<Listed<'_>> = names.iter().map(String::as_str).zip(groups).collect();
        f.authz.take_peak_in_flight();
        let saved = save(&f, &boss, &repository, &full, 0).await.unwrap();
        assert_eq!(saved, answered(&full, 1));
        assert_eq!(f.authz.take_peak_in_flight(), OWNERS_AT_ONCE);
        assert_eq!(lookups(&f), MAX_DIFFERENT_OWNERS, "each owner once, not once per rule");

        f.authz.asked.lock().unwrap().clear();
        let seen = stored(&f, &boss, &repository).await;
        assert!(rights(&seen).iter().all(|(_, may)| *may == Some(true)));
        assert_eq!(f.authz.take_peak_in_flight(), OWNERS_AT_ONCE);
        assert_eq!(f.authz.asked.lock().unwrap().len(), 1 + MAX_DIFFERENT_OWNERS);
    })
    .await;
}

#[tokio::test]
async fn an_added_owner_must_exist_and_may_review_and_a_kept_one_is_not_asked_about() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let boss = admin(&f, &repository);
        let (ann, tom) = (reader(&f, &repository, "Ann#0001"), user());
        f.authz.grant_read(&tom, &repository);
        f.directory.insert(&tom, "Tom#0002");
        let refused: [(&[&str], String); 3] = [
            (&["Ann#0001", "Eve#0404"], format!("rule 2: {NO_SUCH_OWNER} Eve#0404")),
            (&["Ann#0001", "tom#0002"], format!("rule 2: Tom#0002 {MAY_NOT_REVIEW}")),
            (&["Ann#0001", "ANN#0001"], format!("rule 2: ANN#0001 {NAMED_TWICE}")),
        ];
        for (owners, why) in &refused {
            let answer = save(&f, &boss, &repository, &[("a/", &["Ann#0001"]), ("b/", owners)], 0).await;
            assert_err(answer, Status::Invalid, why, why);
        }
        assert_eq!(stored(&f, &boss, &repository).await, PathOwners::default());

        let first = save(&f, &boss, &repository, &[("a/", &["ann#0001"])], 0).await.unwrap();
        assert_eq!(
            first,
            answered(&[("a/", &["Ann#0001"])], 1),
            "the directory's spelling is stored"
        );
        f.authz.revoke_action(&ann, &repository, WRITE_ACTION);
        f.directory.insert(&ann, "Anna#0001");
        let asked = lookups(&f);
        f.authz.asked.lock().unwrap().clear();
        let kept: [Listed<'_>; 2] = [("a/", &["ANN#0001"]), ("c/", &["Ann#0001"])];
        let second = save(&f, &boss, &repository, &kept, 1).await.unwrap();
        assert_eq!(second, answered(&[("a/", &["Ann#0001"]), ("c/", &["Ann#0001"])], 2));
        assert_eq!(lookups(&f), asked, "a kept owner is not looked up");
        assert!(!f.authz.asked.lock().unwrap().contains(&ann), "nor asked for the right");

        let renamed = save(&f, &boss, &repository, &[("a/", &["Anna#0001"])], 2)
            .await
            .unwrap();
        assert_eq!(
            renamed,
            answered(&[("a/", &["Anna#0001"])], 3),
            "the same user under a new handle is kept too"
        );
        save(&f, &boss, &repository, &[], 3).await.unwrap();
        assert_err(
            save(&f, &boss, &repository, &[("a/", &["Anna#0001"])], 4).await,
            Status::Invalid,
            MAY_NOT_REVIEW,
            "one taken off the list is an added one again",
        );
    })
    .await;
}

#[tokio::test]
async fn handles_that_differ_in_a_letter_outside_ascii_are_the_directorys_to_tell_apart() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let boss = admin(&f, &repository);
        let (upper, lower) = (reader(&f, &repository, "Ä#1234"), reader(&f, &repository, "ä#1234"));
        let ids = || async {
            let (_, list) = f.svc.store.rules_and_owners(&repository).await.unwrap();
            let owners = list.rules.into_iter().flat_map(|rule| rule.owners);
            owners.map(|owner| owner.user_id).collect::<Vec<_>>()
        };
        save(&f, &boss, &repository, &[("a/", &["Ä#1234"])], 0).await.unwrap();
        save(&f, &boss, &repository, &[("a/", &["ä#1234"])], 1).await.unwrap();
        assert_eq!(ids().await, std::slice::from_ref(&lower), "not the user on the list");

        save(&f, &boss, &repository, &[], 2).await.unwrap();
        save(&f, &boss, &repository, &[("a/", &["Ä#1234", "ä#1234"])], 3)
            .await
            .unwrap();
        assert_eq!(ids().await, [upper, lower], "both new in one save");
    })
    .await;
}

#[tokio::test]
async fn owners_that_cannot_be_read_change_nothing() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    with_cleanup(&pool, vec![repository.clone()], async move {
        let boss = admin(&f, &repository);
        let viewer = user();
        f.authz.grant_read(&viewer, &repository);
        let ann = reader(&f, &repository, "Ann#0001");
        let bob = reader(&f, &repository, "Bob#0002");
        let list = save(&f, &boss, &repository, &[("a/", &["Ann#0001"])], 0).await.unwrap();
        let more: [Listed<'_>; 1] = [("a/", &["Ann#0001", "Bob#0002"])];

        *f.directory.handle_lookups_down.lock().unwrap() = true;
        let e = save(&f, &boss, &repository, &more, 1).await.unwrap_err();
        assert_eq!(e.status, Status::Unavailable, "{}", e.msg);
        *f.directory.handle_lookups_down.lock().unwrap() = false;
        f.authz.unreachable_for(&bob);
        let e = save(&f, &boss, &repository, &more, 1).await.unwrap_err();
        assert_eq!(e.status, Status::Unavailable, "{}", e.msg);
        assert_eq!(f.svc.store.rules(&repository).await.unwrap().path_owners, list);

        f.authz.unreachable_for(&ann);
        let read = stored(&f, &boss, &repository).await;
        assert_eq!(read.revision, list.revision, "the rules are answered");
        let owners: Vec<&RuleOwner> = read.rules.iter().flat_map(|r| &r.owners).collect();
        assert!(!owners.is_empty());
        for owner in owners {
            let unread = owner.handle == "Ann#0001";
            assert_eq!(
                (owner.may_review, owner.right_unread),
                ((!unread).then_some(true), unread),
                "never an owner without the right"
            );
        }
        assert_eq!(
            stored(&f, &viewer, &repository).await,
            list,
            "a reader needs no rights read"
        );

        let slow = crate::path_owners::within(Duration::from_millis(50), std::future::pending::<Result<(), Error>>());
        assert_err(
            slow.await,
            Status::Unavailable,
            OWNERS_UNREADABLE,
            "an owner nobody answers for",
        );
    })
    .await;
}

/// The save has resolved its owners and waits for the lock of one whose account goes in the meantime.
#[tokio::test]
async fn an_owner_deleted_while_a_save_runs_is_refused_added_or_kept() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let (ann, bob) = (reader(&f, &repository, "Ann#0001"), reader(&f, &repository, "Bob#0002"));
    let p = pool.clone();
    let users = vec![ann.clone(), bob.clone()];
    with_purge_cleanup(&pool, vec![repository.clone()], users, async move {
        let _purges = PURGES.lock().await;
        let boss = admin(&f, &repository);
        let list = save(&f, &boss, &repository, &[("a/", &["Ann#0001"])], 0).await.unwrap();
        for (gone, handle) in [(&bob, "Bob#0002"), (&ann, "Ann#0001")] {
            let mut tx = p.begin().await.unwrap();
            let blocker: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
                .fetch_one(&mut *tx)
                .await
                .unwrap();
            f.svc.store.lock_users_tx(&mut tx, &[gone]).await.unwrap();
            f.svc.store.plant_purged_user_tx(&mut tx, gone).await.unwrap();
            let (racer, who, on) = (f.clone(), boss.clone(), repository.clone());
            let owner = handle.to_string();
            let saving =
                tokio::spawn(
                    async move { save(&racer, &who, &on, &[("b/", &["Ann#0001"]), ("c/", &[&owner])], 1).await },
                );
            wait_blocked_by(&p, blocker, &saving, "the save").await;
            tx.commit().await.unwrap();
            let answer = tokio::time::timeout(PATIENCE, saving).await.unwrap().unwrap();
            let named = if gone == &bob { 2 } else { 1 };
            assert_err(
                answer,
                Status::Invalid,
                &format!("rule {named}: {NO_SUCH_OWNER} {handle}"),
                "a deleted owner",
            );
            assert_eq!(f.svc.store.rules(&repository).await.unwrap().path_owners, list);
        }
    })
    .await;
}

#[tokio::test]
async fn a_purge_takes_the_user_out_and_moves_no_rule() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let (repository, other) = (lore_id(), lore_id());
    let gone = reader(&f, &repository, "Gone#0001");
    let p = pool.clone();
    let users = vec![gone.clone()];
    with_purge_cleanup(&pool, vec![repository.clone(), other.clone()], users, async move {
        let _purges = PURGES.lock().await;
        let boss = admin(&f, &repository);
        for action in [ADMIN_ACTION, WRITE_ACTION] {
            f.authz.grant_action(&gone, Some(&repository), action);
        }
        reader(&f, &repository, "Ann#0001");
        reader(&f, &repository, "Bob#0002");
        let list: [Listed<'_>; 4] = [
            ("alone/", &["Gone#0001"]),
            ("first/", &["Gone#0001", "Ann#0001", "Bob#0002"]),
            ("middle/", &["Bob#0002", "Gone#0001", "Ann#0001"]),
            ("without/", &["Ann#0001"]),
        ];
        save(&f, &gone, &repository, &list, 0).await.unwrap();
        let elsewhere = admin(&f, &other);
        f.authz.grant_write(&gone, &other);
        save(&f, &elsewhere, &other, &[("x/", &["Gone#0001"])], 0)
            .await
            .unwrap();

        user_deleted(&f, &p, &gone).await;
        fired(&f, &p, schedulerevents::schedule_names::USER_PURGE).await;
        let left: [Listed<'_>; 4] = [
            ("alone/", &[]),
            ("first/", &["Ann#0001", "Bob#0002"]),
            ("middle/", &["Bob#0002", "Ann#0001"]),
            ("without/", &["Ann#0001"]),
        ];
        let now = f.svc.store.rules(&repository).await.unwrap().path_owners;
        assert_eq!(now, answered(&left, 1), "the revision and every position stay");
        assert_eq!(
            f.svc.store.rules(&other).await.unwrap().path_owners,
            answered(&[("x/", &[])], 1)
        );
        let traces: i64 =
            sqlx::query_scalar("SELECT count(*) FROM review.path_owners WHERE $1 = ANY(owner_ids) OR updated_by = $1")
                .bind(&gone)
                .fetch_one(&p)
                .await
                .unwrap();
        assert_eq!(traces, 0, "nor as who saved last");

        for (refused, rule) in [("Alone/", 1), ("alone/*", 1), ("new/", 1)] {
            let answer = save(&f, &boss, &repository, &[(refused, &[])], 1).await;
            assert_err(answer, Status::Invalid, &format!("rule {rule}: {NO_OWNER}"), refused);
        }
        let dropped: [Listed<'_>; 2] = [("alone/", &[]), ("without/", &[])];
        assert_err(
            save(&f, &boss, &repository, &dropped, 1).await,
            Status::Invalid,
            &format!("rule 2: {NO_OWNER}"),
            "a rule that still has an owner",
        );
        let kept: [Listed<'_>; 2] = [("without/", &["Bob#0002"]), ("alone/", &[])];
        assert_eq!(
            save(&f, &boss, &repository, &kept, 1).await.unwrap(),
            answered(&kept, 2)
        );
        let filled: [Listed<'_>; 1] = [("alone/", &["Ann#0001"])];
        assert_eq!(
            save(&f, &boss, &repository, &filled, 2).await.unwrap(),
            answered(&filled, 3)
        );
        assert_err(
            save(&f, &boss, &repository, &[("alone/", &[])], 3).await,
            Status::Invalid,
            NO_OWNER,
            "a rule that got an owner back",
        );
    })
    .await;
}

#[tokio::test]
async fn a_purged_repository_or_caller_saves_nothing_and_the_sweep_deletes_the_list() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, f) = wired(&pool).await;
    let repository = lore_id();
    let gone = admin(&f, &repository);
    let p = pool.clone();
    let users = vec![gone.clone()];
    with_purge_cleanup(&pool, vec![repository.clone()], users, async move {
        let _purges = PURGES.lock().await;
        let boss = admin(&f, &repository);
        reader(&f, &repository, "Ann#0001");
        let list: [Listed<'_>; 1] = [("a/", &["Ann#0001"])];
        save(&f, &boss, &repository, &list, 0).await.unwrap();
        user_deleted(&f, &p, &gone).await;
        assert_err(
            save(&f, &gone, &repository, &list, 1).await,
            Status::NotFound,
            NO_REPOSITORY,
            "a deleted caller",
        );
        repository_changed(&f, &p, &repository, lorehubevents::CHANGE_UNREGISTERED).await;
        assert_err(
            save(&f, &boss, &repository, &list, 1).await,
            Status::NotFound,
            NO_REPOSITORY,
            "a repository being removed",
        );
        fired(&f, &p, schedulerevents::schedule_names::USER_PURGE).await;
        let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM review.path_owners WHERE repository = $1")
            .bind(&repository)
            .fetch_one(&p)
            .await
            .unwrap();
        assert_eq!(rows, 0);
    })
    .await;
}

//! The user lock reads over the local Postgres, the user ops' authz double and the fake
//! loreserver: locks of one repository and the caller's own locks across the repositories it reads.

use super::user::{as_user, assert_refused, insert_named, ops, Handles, Loreserver, NoAccounts, Ops, ANONYMOUS};
use super::*;
use crate::catalog::PUBLIC_ACTIONS;
use crate::revisions::{LorehubRevisions, PublicAccess};
use crate::service::READ;
use crate::store::Store;
use crate::user::MALFORMED_BRANCH;
use lorehubapi::{Lock, LockPage, Revisions, User, MAX_BRANCH_NAME_BYTES, STALE_LOCK_DAYS};
use std::sync::Arc;

/// `lorehub.branch_heads` rows of `repo`: branch id `[n; 16]` named `name`.
async fn branches(pool: &PgPool, repo: &RepositoryId, named: &[(u8, &str)]) {
    for (n, name) in named {
        sqlx::query("INSERT INTO lorehub.branch_heads (repository, branch, name, head) VALUES ($1, $2, $3, '\\x00')")
            .bind(&repo[..])
            .bind(vec![*n; 16])
            .bind(*name)
            .execute(pool)
            .await
            .unwrap();
    }
}

/// A lock in `repo` on branch id `[branch; 16]`, hash `[hash; 32]`, taken at `at` (SQL, or NULL).
async fn lock(pool: &PgPool, repo: &RepositoryId, branch: u8, hash: u8, owner: &str, at: &str) {
    let sql = format!(
        "INSERT INTO lorehub.locks (repository, branch, hash, path, owner, locked_at) VALUES ($1, $2, $3, $4, $5, {at})"
    );
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(&repo[..])
        .bind(vec![branch; 16])
        .bind(vec![hash; 32])
        .bind(format!("Content/{hash}.umap"))
        .bind(owner)
        .execute(pool)
        .await
        .unwrap();
}

/// The user ops with the fake loreserver and an accounts that knows no user.
async fn lock_ops() -> Option<Ops> {
    let mut t = ops(Loreserver::Silent, None).await?;
    t.user.users = Arc::new(Handles(Vec::new()));
    Some(t)
}

/// A granted repository named `name` that `p1` reads.
async fn readable(t: &Ops, name: &str) -> RepositoryId {
    let id = fresh_id(&t.pool).await;
    insert_named(&t.rows, &id, name).await;
    t.authz.holds_on("p1", &id, &[READ]);
    id
}

fn paths(page: &LockPage) -> Vec<&str> {
    page.locks.iter().map(|l| l.path.as_str()).collect()
}

/// Oldest first, timeless last, keyset paged; each row with its repository and branch names, the
/// owner's handle (empty for an owner accounts does not know) and the admin pages' stale rule.
#[tokio::test]
async fn locks_pages_a_repositorys_locks_oldest_first_with_names_handles_and_stale() {
    let Some(mut t) = ops(Loreserver::Silent, None).await else {
        return;
    };
    t.user.users = Arc::new(Handles(vec![("p1".into(), "Alice#0001".into())]));
    let id = readable(&t, "games/locked").await;
    branches(&t.pool, &id, &[(1, "main")]).await;
    lock(&t.pool, &id, 1, 1, "p1", "'2020-01-02 03:04:05.000006+00'").await;
    lock(&t.pool, &id, 1, 2, "operator", "now() - interval '1 hour'").await;
    lock(&t.pool, &id, 1, 3, "p1", "NULL").await;

    let first = t
        .user
        .locks(as_user("p1"), to_hex(&id), String::new(), String::new(), 2)
        .await
        .unwrap();
    assert_eq!(paths(&first), ["Content/1.umap", "Content/2.umap"]);
    assert_eq!(
        first.locks[0],
        Lock {
            repository: to_hex(&id),
            repository_name: "games/locked".into(),
            branch: "main".into(),
            path: "Content/1.umap".into(),
            owner_id: "p1".into(),
            owner_handle: "Alice#0001".into(),
            locked_at: Some("2020-01-02T03:04:05.000006Z".into()),
            stale: true,
        }
    );
    let recent = &first.locks[1];
    assert_eq!(
        (recent.owner_id.as_str(), recent.owner_handle.as_str(), recent.stale),
        ("operator", "", false)
    );
    assert!(recent.locked_at.is_some());
    assert!(!first.next.is_empty());

    let rest = t
        .user
        .locks(as_user("p1"), to_hex(&id), String::new(), first.next.clone(), 2)
        .await
        .unwrap();
    assert_eq!(paths(&rest), ["Content/3.umap"]);
    assert_eq!((rest.locks[0].locked_at.as_deref(), rest.locks[0].stale), (None, false));
    assert_eq!(rest.next, "", "the last page has no next");
}

/// `branch` keeps the locks of the live branches of that name; empty keeps every lock, one on a
/// branch lorehub knows no name for with an empty branch.
#[tokio::test]
async fn locks_filters_by_branch_name() {
    let Some(t) = lock_ops().await else { return };
    let id = readable(&t, "games/branched").await;
    branches(&t.pool, &id, &[(1, "main"), (2, "dev")]).await;
    lock(&t.pool, &id, 1, 1, "p1", "now()").await;
    lock(&t.pool, &id, 2, 2, "p1", "now()").await;
    lock(&t.pool, &id, 3, 3, "p1", "now()").await;
    let on = |branch: &str| {
        t.user
            .locks(as_user("p1"), to_hex(&id), branch.to_string(), String::new(), 10)
    };

    assert_eq!(paths(&on("main").await.unwrap()), ["Content/1.umap"]);
    assert_eq!(paths(&on("dev").await.unwrap()), ["Content/2.umap"]);
    assert!(on("gone").await.unwrap().locks.is_empty());
    let mut every: Vec<_> = on("")
        .await
        .unwrap()
        .locks
        .into_iter()
        .map(|l| (l.path, l.branch))
        .collect();
    every.sort();
    let want = [
        ("Content/1.umap", "main"),
        ("Content/2.umap", "dev"),
        ("Content/3.umap", ""),
    ];
    assert_eq!(every, want.map(|(p, b)| (p.to_string(), b.to_string())));
}

/// A repository the caller cannot read, an unknown one and a pending one are NotFound alike; a
/// malformed field is Invalid before any read.
#[tokio::test]
async fn locks_of_a_repository_the_caller_cannot_read_is_not_found_and_bad_fields_are_invalid() {
    let Some(t) = lock_ops().await else { return };
    let hidden = fresh_id(&t.pool).await;
    insert_named(&t.rows, &hidden, "games/hidden").await;
    lock(&t.pool, &hidden, 1, 1, "p1", "now()").await;
    let pending = fresh_id(&t.pool).await;
    t.rows.insert(&pending, "games/pending", false).await;
    t.authz.holds_on("p1", &pending, &[READ]);
    let unknown = fresh_id(&t.pool).await;
    let locks = |id: &RepositoryId, branch: &str, cursor: &str, limit: u32| {
        t.user
            .locks(as_user("p1"), to_hex(id), branch.to_string(), cursor.to_string(), limit)
    };
    for id in [&hidden, &pending, &unknown] {
        assert_refused(locks(id, "", "", 10).await, Status::NotFound, UNKNOWN_REPOSITORY);
    }
    let id = readable(&t, "games/open").await;
    assert_refused(locks(&id, "a\0b", "", 10).await, Status::Invalid, MALFORMED_BRANCH);
    let long = "b".repeat(MAX_BRANCH_NAME_BYTES + 1);
    assert_refused(locks(&id, &long, "", 10).await, Status::Invalid, MALFORMED_BRANCH);
    assert!(
        locks(&id, &"b".repeat(MAX_BRANCH_NAME_BYTES), "", 10).await.is_ok(),
        "a name at the cap is read"
    );
    assert_refused(
        locks(&id, "", "not-a-cursor", 10).await,
        Status::Invalid,
        MALFORMED_CURSOR,
    );
    assert_refused(locks(&id, "", "", 0).await, Status::Invalid, ZERO_LIMIT);
    let bad_id = t
        .user
        .locks(as_user("p1"), "xyz".into(), String::new(), String::new(), 10)
        .await;
    assert_refused(bad_id, Status::Invalid, MALFORMED_ID);
}

/// `my_locks` keeps the caller's own locks in the repositories it reads, across every page of
/// authz's answer, and never another user's or one in a repository it cannot read.
#[tokio::test]
async fn my_locks_are_the_callers_locks_in_every_readable_repository() {
    let Some(t) = lock_ops().await else { return };
    *t.authz.resources_page.lock().unwrap() = Some(1);
    // `games/b` holds none of the caller's locks: an authz page with nothing to show.
    let (a, _b, c) = (
        readable(&t, "games/a").await,
        readable(&t, "games/b").await,
        readable(&t, "games/c").await,
    );
    let hidden = fresh_id(&t.pool).await;
    insert_named(&t.rows, &hidden, "games/hidden").await;
    lock(&t.pool, &a, 1, 1, "p1", "now() - interval '3 hours'").await;
    lock(&t.pool, &a, 1, 2, "p2", "now() - interval '2 hours'").await;
    lock(&t.pool, &c, 1, 3, "p1", "now() - interval '1 hour'").await;
    lock(&t.pool, &hidden, 1, 4, "p1", "now()").await;

    let page = t.user.my_locks(as_user("p1"), String::new(), 10).await.unwrap();
    assert_eq!(paths(&page), ["Content/1.umap", "Content/3.umap"]);
    assert_eq!(page.locks[1].repository_name, "games/c", "the third authz page is read");

    let first = t.user.my_locks(as_user("p1"), String::new(), 1).await.unwrap();
    let rest = t.user.my_locks(as_user("p1"), first.next.clone(), 1).await.unwrap();
    assert_eq!(
        (paths(&first), paths(&rest), rest.next.as_str()),
        (vec!["Content/1.umap"], vec!["Content/3.umap"], "")
    );
}

/// A global `read` reads every repository, an unheld one included; no readable repository at all is
/// an empty page.
#[tokio::test]
async fn my_locks_with_a_global_read_spans_every_repository_and_with_none_is_empty() {
    let Some(t) = lock_ops().await else { return };
    let unheld = fresh_id(&t.pool).await;
    insert_named(&t.rows, &unheld, "games/unheld").await;
    lock(&t.pool, &unheld, 1, 1, "p1", "now()").await;
    assert!(t
        .user
        .my_locks(as_user("p1"), String::new(), 10)
        .await
        .unwrap()
        .locks
        .is_empty());

    t.authz.holds_globally("p1", &[READ]);
    let page = t.user.my_locks(as_user("p1"), String::new(), 10).await.unwrap();
    assert!(paths(&page).contains(&"Content/1.umap"), "{page:?}");
}

/// Without the bridge `lorehub.locks` is empty, so every lock read answers Unavailable, never an empty
/// page.
#[tokio::test]
async fn without_a_bridge_every_lock_read_is_unavailable() {
    let Some(t) = ops(Loreserver::Absent, Some(ANONYMOUS)).await else {
        return;
    };
    let id = readable(&t, "games/unbridged").await;
    t.authz.holds_on(&format!("client {ANONYMOUS}"), &id, &PUBLIC_ACTIONS);
    let locks = t
        .user
        .locks(as_user("p1"), to_hex(&id), String::new(), String::new(), 10)
        .await;
    assert_refused(locks, Status::Unavailable, crate::client::NO_LORESERVER);
    let mine = t.user.my_locks(as_user("p1"), String::new(), 10).await;
    assert_refused(mine, Status::Unavailable, crate::client::NO_LORESERVER);
    let public = t.user.public_locks(to_hex(&id), String::new(), String::new(), 10).await;
    assert_refused(public, Status::Unavailable, crate::client::NO_LORESERVER);
}

/// `public_locks` reads as the anonymous client: a repository it reads answers its locks with
/// `locks`' fields and branch filter, the owner's handle kept and its id cleared; one only a user
/// reads is NotFound.
#[tokio::test]
async fn public_locks_answers_the_locks_of_a_repository_the_anonymous_client_reads() {
    let Some(mut t) = ops(Loreserver::Silent, Some(ANONYMOUS)).await else {
        return;
    };
    t.user.users = Arc::new(Handles(vec![("p1".into(), "Alice#0001".into())]));
    let public = readable(&t, "games/public").await;
    t.authz
        .holds_on(&format!("client {ANONYMOUS}"), &public, &PUBLIC_ACTIONS);
    let private = readable(&t, "games/private").await;
    for id in [&public, &private] {
        branches(&t.pool, id, &[(1, "main"), (2, "dev")]).await;
        lock(&t.pool, id, 1, 1, "p1", "now()").await;
        lock(&t.pool, id, 2, 2, "p1", "now()").await;
    }
    let on = |id: &RepositoryId, branch: &str| t.user.public_locks(to_hex(id), branch.to_string(), String::new(), 10);

    let page = on(&public, "main").await.unwrap();
    assert_eq!(paths(&page), ["Content/1.umap"]);
    let first = &page.locks[0];
    let fields = (
        first.repository_name.as_str(),
        first.owner_id.as_str(),
        first.owner_handle.as_str(),
    );
    assert_eq!(fields, ("games/public", "", "Alice#0001"));
    assert_eq!(paths(&on(&public, "").await.unwrap()).len(), 2);
    assert_refused(on(&private, "").await, Status::NotFound, UNKNOWN_REPOSITORY);
    let bad_id = t
        .user
        .public_locks("xyz".into(), String::new(), String::new(), 10)
        .await;
    assert_refused(bad_id, Status::Invalid, MALFORMED_ID);
}

/// With no anonymous client configured nothing is public: every repository is NotFound.
/// Pins only that authz is never asked; that the no-caller check also comes before the
/// registration row read is not observable here (both orders answer NotFound).
#[tokio::test]
async fn public_locks_without_an_anonymous_client_is_not_found() {
    let Some(t) = ops(Loreserver::Silent, None).await else {
        return;
    };
    let id = readable(&t, "games/unset").await;
    t.authz.holds_on(&format!("client {ANONYMOUS}"), &id, &PUBLIC_ACTIONS);
    lock(&t.pool, &id, 1, 1, "p1", "now()").await;
    let asked = t.authz.actions_asked();
    let page = t.user.public_locks(to_hex(&id), String::new(), String::new(), 10).await;
    assert_refused(page, Status::NotFound, UNKNOWN_REPOSITORY);
    assert_eq!(t.authz.actions_asked(), asked, "no caller: authz is never asked");
}

/// `Revisions::public_read` over `t`'s registry rows and authz, with `public` as the anonymous client.
fn public_reads(t: &Ops, public: Option<&str>) -> LorehubRevisions {
    let revisions = LorehubRevisions::default();
    let access = PublicAccess {
        store: Store::new(t.pool.clone()),
        query: t.authz.clone(),
        public_client: public.map(str::to_owned),
    };
    revisions.wire_access(access).unwrap();
    revisions
}

/// With no bridge, `public_read` is true only for a granted repository the anonymous client reads:
/// false for one only a user reads, a pending row and an id with no row, each held by that client.
#[tokio::test]
async fn public_read_is_true_only_for_a_granted_repository_the_anonymous_client_reads() {
    let Some(t) = ops(Loreserver::Absent, Some(ANONYMOUS)).await else {
        return;
    };
    let anonymous = format!("client {ANONYMOUS}");
    let public = readable(&t, "games/open").await;
    t.authz.holds_on(&anonymous, &public, &PUBLIC_ACTIONS);
    let private = readable(&t, "games/closed").await;
    let (pending, unknown) = (fresh_id(&t.pool).await, fresh_id(&t.pool).await);
    t.rows.insert(&pending, "games/pending", false).await;
    for id in [&pending, &unknown] {
        t.authz.holds_on(&anonymous, id, &PUBLIC_ACTIONS);
    }
    let revisions = public_reads(&t, Some(ANONYMOUS));

    assert!(revisions.public_read(to_hex(&public)).await.unwrap(), "public");
    for (what, id) in [("private", &private), ("pending", &pending), ("unknown", &unknown)] {
        assert!(!revisions.public_read(to_hex(id)).await.unwrap(), "{what}");
    }
    let bad_id = revisions.public_read("xyz".into()).await;
    assert_eq!(bad_id.expect_err("a malformed id").status, Status::Invalid);
}

/// With no anonymous client configured nothing is public, and authz is never asked.
#[tokio::test]
async fn public_read_without_an_anonymous_client_is_false() {
    let Some(t) = ops(Loreserver::Absent, None).await else {
        return;
    };
    let id = readable(&t, "games/unset").await;
    t.authz.holds_on(&format!("client {ANONYMOUS}"), &id, &PUBLIC_ACTIONS);
    let asked = t.authz.actions_asked();
    assert!(!public_reads(&t, None).public_read(to_hex(&id)).await.unwrap());
    assert_eq!(t.authz.actions_asked(), asked, "no caller: authz is never asked");
}

/// An unreachable authz is Unavailable, never a public repository.
#[tokio::test]
async fn public_read_with_authz_down_is_unavailable() {
    let Some(t) = ops(Loreserver::Absent, Some(ANONYMOUS)).await else {
        return;
    };
    let id = readable(&t, "games/down").await;
    t.authz.holds_on(&format!("client {ANONYMOUS}"), &id, &PUBLIC_ACTIONS);
    *t.authz.actions_fail.lock().unwrap() = Some(opsapi::Error::unavailable("authz down"));
    assert_refused(
        public_reads(&t, Some(ANONYMOUS)).public_read(to_hex(&id)).await,
        Status::Unavailable,
        "authz down",
    );
}

/// A failed accounts lookup costs only the handles: the page still answers, the owner id kept.
#[tokio::test]
async fn locks_without_accounts_answer_with_empty_handles() {
    let Some(mut t) = ops(Loreserver::Silent, None).await else {
        return;
    };
    t.user.users = Arc::new(NoAccounts);
    let id = readable(&t, "games/a").await;
    lock(&t.pool, &id, 1, 1, "p1", "now()").await;
    let page = t
        .user
        .my_locks(as_user("p1"), String::new(), 10)
        .await
        .expect("answers without accounts");
    let owners: Vec<_> = page
        .locks
        .iter()
        .map(|l| (l.owner_id.as_str(), l.owner_handle.as_str()))
        .collect();
    assert_eq!(owners, [("p1", "")]);
}

#[test]
fn the_stale_interval_is_the_contracts_days() {
    assert_eq!(crate::admin_reads::STALE, format!("interval '{STALE_LOCK_DAYS} days'"));
}

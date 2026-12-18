//! `lorehub.users` over the local Postgres, the user ops' authz double and a counting accounts
//! double: who may ask, which ids are refused, and that every answer comes from one lookup.

use super::user::{as_user, assert_refused, insert_named, ops, Loreserver, NoAccounts, Ops, ANONYMOUS};
use super::*;
use crate::catalog::PUBLIC_ACTIONS;
use crate::service::READ;
use lorehubapi::reasons::{MALFORMED_USER, TOO_MANY_IDS};
use lorehubapi::{PublicUserHandles, User, UserProfile, UserProfiles, MAX_USER_IDS, MAX_USER_ID_BYTES};
use std::sync::Mutex;

/// accounts' user lookups over a fixed list, recording the ids of every `users_by_id` call.
struct Counted {
    known: Vec<UserSummary>,
    calls: Mutex<Vec<Vec<String>>>,
}

impl Counted {
    fn calls(&self) -> Vec<Vec<String>> {
        self.calls.lock().unwrap().clone()
    }
}

#[async_trait]
impl Directory for Counted {
    async fn users_by_id(&self, ids: Vec<String>) -> Result<Vec<UserSummary>, Error> {
        let found = self
            .known
            .iter()
            .filter(|p| ids.contains(&p.user_id))
            .cloned()
            .collect();
        self.calls.lock().unwrap().push(ids);
        Ok(found)
    }

    async fn find_by_handle(&self, _: String) -> Result<Option<UserSummary>, Error> {
        unreachable!("lorehub.users resolves users by id")
    }
}

fn summary(id: &str, name: &str) -> UserSummary {
    UserSummary {
        user_id: id.into(),
        display_name: name.into(),
        handle: format!("{name}#1234"),
        ..UserSummary::default()
    }
}

/// The user ops with no loreserver, accounts knowing `p1` (Ada) and `p2` (Bob), and a granted
/// repository `p1` reads.
async fn users_ops() -> Option<(Ops, Arc<Counted>, RepositoryId)> {
    users_ops_with(None).await
}

/// [`users_ops`] with `public` as the anonymous client.
async fn users_ops_with(public: Option<&str>) -> Option<(Ops, Arc<Counted>, RepositoryId)> {
    let mut t = ops(Loreserver::Absent, public).await?;
    let accounts = Arc::new(Counted {
        known: vec![summary("p1", "Ada"), summary("p2", "Bob")],
        calls: Mutex::new(Vec::new()),
    });
    t.user.users = accounts.clone();
    let id = fresh_id(&t.pool).await;
    insert_named(&t.rows, &id, "games/named").await;
    t.authz.holds_on("p1", &id, &[READ]);
    Some((t, accounts, id))
}

fn sorted(mut users: UserProfiles) -> Vec<UserProfile> {
    users.users.sort_by(|a, b| a.id.cmp(&b.id));
    users.users
}

fn ids(n: usize) -> Vec<String> {
    (0..n).map(|i| format!("id{i}")).collect()
}

#[tokio::test]
async fn users_names_the_known_ids_from_one_lookup_of_the_distinct_ids() {
    let Some((t, accounts, id)) = users_ops().await else {
        return;
    };
    let asked = vec!["p2".into(), "p1".into(), "gone".into(), "p2".into()];
    let found = t.user.users(as_user("p1"), to_hex(&id), asked).await.unwrap();
    assert_eq!(
        sorted(found),
        vec![
            UserProfile {
                id: "p1".into(),
                handle: "Ada#1234".into(),
                display_name: "Ada".into(),
                profile_name: None,
                show_profile_name: false
            },
            UserProfile {
                id: "p2".into(),
                handle: "Bob#1234".into(),
                display_name: "Bob".into(),
                profile_name: None,
                show_profile_name: false
            },
        ],
        "an unknown id is left out"
    );
    assert_eq!(
        accounts.calls(),
        vec![vec!["gone".to_string(), "p1".into(), "p2".into()]],
        "one lookup, each id once"
    );

    let none = t.user.users(as_user("p1"), to_hex(&id), Vec::new()).await.unwrap();
    assert_eq!(none, UserProfiles::default());
    assert_eq!(accounts.calls().len(), 1, "no ids asks accounts nothing");

    t.user
        .users(as_user("p1"), to_hex(&id), ids(MAX_USER_IDS))
        .await
        .unwrap();
    assert_eq!(accounts.calls().len(), 2, "the cap is one lookup");
}

#[tokio::test]
async fn users_refuses_too_many_or_malformed_ids_before_any_lookup() {
    let Some((t, accounts, id)) = users_ops().await else {
        return;
    };
    let ask = |ids: Vec<String>| t.user.users(as_user("p1"), to_hex(&id), ids);
    assert_refused(ask(ids(MAX_USER_IDS + 1)).await, Status::Invalid, TOO_MANY_IDS);
    assert_refused(
        ask(vec!["p1".into(), String::new()]).await,
        Status::Invalid,
        MALFORMED_USER,
    );
    assert_refused(
        ask(vec!["p".repeat(MAX_USER_ID_BYTES + 1)]).await,
        Status::Invalid,
        MALFORMED_USER,
    );
    let malformed = t.user.users(as_user("p1"), "not-hex".into(), vec!["p1".into()]).await;
    assert_refused(malformed, Status::Invalid, MALFORMED_ID);
    assert!(accounts.calls().is_empty());
}

#[tokio::test]
async fn users_is_not_found_for_a_repository_the_caller_cannot_read() {
    let Some((t, accounts, id)) = users_ops().await else {
        return;
    };
    let unread = t.user.users(as_user("p2"), to_hex(&id), vec!["p1".into()]).await;
    assert_refused(unread, Status::NotFound, UNKNOWN_REPOSITORY);

    let pending = fresh_id(&t.pool).await;
    insert_pending(&t.rows, &pending, "p1").await;
    t.authz.holds_on("p1", &pending, &[READ]);
    let refused = t.user.users(as_user("p1"), to_hex(&pending), vec!["p1".into()]).await;
    assert_refused(refused, Status::NotFound, UNKNOWN_REPOSITORY);

    let unknown = fresh_id(&t.pool).await;
    t.authz.holds_on("p1", &unknown, &[READ]);
    let refused = t.user.users(as_user("p1"), to_hex(&unknown), vec!["p1".into()]).await;
    assert_refused(refused, Status::NotFound, UNKNOWN_REPOSITORY);
    assert!(accounts.calls().is_empty(), "refused before accounts is asked");
}

#[tokio::test]
async fn users_answers_a_failed_lookup_as_its_error() {
    let Some((mut t, _, id)) = users_ops().await else {
        return;
    };
    t.user.users = Arc::new(NoAccounts);
    let failed = t.user.users(as_user("p1"), to_hex(&id), vec!["p1".into()]).await;
    assert_refused(failed, Status::Unavailable, "accounts unreachable");
}

/// [`users_ops`] with the anonymous client configured and holding `public-viewer` on a second
/// granted repository, returned last.
async fn public_users_ops() -> Option<(Ops, Arc<Counted>, RepositoryId, RepositoryId)> {
    let (t, accounts, private) = users_ops_with(Some(ANONYMOUS)).await?;
    let public = fresh_id(&t.pool).await;
    insert_named(&t.rows, &public, "games/public").await;
    t.authz
        .holds_on(&format!("client {ANONYMOUS}"), &public, &PUBLIC_ACTIONS);
    Some((t, accounts, private, public))
}

#[tokio::test]
async fn public_users_answers_a_handle_per_id_in_the_order_sent() {
    let Some((t, accounts, _, public)) = public_users_ops().await else {
        return;
    };
    let asked = vec!["p2".into(), "gone".into(), "p1".into(), "p2".into()];
    let answer = t.user.public_users(to_hex(&public), asked).await.unwrap();
    let PublicUserHandles { handles } = answer;
    assert_eq!(
        handles,
        ["Bob#1234", "", "Ada#1234", "Bob#1234"],
        "an unknown id is \"\", a repeated one answers each position"
    );
    assert_eq!(
        accounts.calls(),
        vec![vec!["gone".to_string(), "p1".into(), "p2".into()]],
        "one lookup, each id once"
    );

    let none = t.user.public_users(to_hex(&public), Vec::new()).await.unwrap();
    assert_eq!(none, PublicUserHandles::default());
    assert_eq!(accounts.calls().len(), 1, "no ids asks accounts nothing");
}

#[tokio::test]
async fn public_users_is_not_found_unless_the_anonymous_client_reads_the_repository() {
    let Some((t, accounts, private, _)) = public_users_ops().await else {
        return;
    };
    let ask = |id: &RepositoryId| t.user.public_users(to_hex(id), vec!["p1".into()]);
    assert_refused(ask(&private).await, Status::NotFound, UNKNOWN_REPOSITORY);

    let pending = fresh_id(&t.pool).await;
    insert_pending(&t.rows, &pending, "p1").await;
    t.authz
        .holds_on(&format!("client {ANONYMOUS}"), &pending, &PUBLIC_ACTIONS);
    assert_refused(ask(&pending).await, Status::NotFound, UNKNOWN_REPOSITORY);

    let unknown = fresh_id(&t.pool).await;
    t.authz
        .holds_on(&format!("client {ANONYMOUS}"), &unknown, &PUBLIC_ACTIONS);
    assert_refused(ask(&unknown).await, Status::NotFound, UNKNOWN_REPOSITORY);

    let Some((unset, unset_accounts, id)) = users_ops().await else {
        return;
    };
    unset
        .authz
        .holds_on(&format!("client {ANONYMOUS}"), &id, &PUBLIC_ACTIONS);
    let asked = unset.authz.actions_asked();
    let refused = unset.user.public_users(to_hex(&id), vec!["p1".into()]).await;
    assert_refused(refused, Status::NotFound, UNKNOWN_REPOSITORY);
    assert_eq!(
        unset.authz.actions_asked(),
        asked,
        "no anonymous client: authz is never asked"
    );

    assert!(accounts.calls().is_empty(), "refused before accounts is asked");
    assert!(unset_accounts.calls().is_empty());
}

#[tokio::test]
async fn public_users_refuses_too_many_or_malformed_ids_before_any_lookup() {
    let Some((t, accounts, _, public)) = public_users_ops().await else {
        return;
    };
    let ask = |ids: Vec<String>| t.user.public_users(to_hex(&public), ids);
    assert_refused(ask(ids(MAX_USER_IDS + 1)).await, Status::Invalid, TOO_MANY_IDS);
    assert_refused(
        ask(vec!["p1".into(), String::new()]).await,
        Status::Invalid,
        MALFORMED_USER,
    );
    assert_refused(
        ask(vec!["p".repeat(MAX_USER_ID_BYTES + 1)]).await,
        Status::Invalid,
        MALFORMED_USER,
    );
    let malformed = t.user.public_users("not-hex".into(), vec!["p1".into()]).await;
    assert_refused(malformed, Status::Invalid, MALFORMED_ID);
    t.user.public_users(to_hex(&public), ids(MAX_USER_IDS)).await.unwrap();
    assert_eq!(accounts.calls().len(), 1, "only the capped ask reaches accounts");
}

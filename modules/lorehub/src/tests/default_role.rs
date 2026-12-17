//! The default global role: the grant both subscriptions run, against an in-memory authz double,
//! the start check on a test sleep, and the config and wiring `init` reads.

use super::*;
use crate::default_role::{check_until_declared, configured, DefaultRole, PROMOTED_SUB, REGISTERED_SUB, ROLE_VAR};
use accountsevents::{UserPromoted, UserRegistered};
use authzapi::{ALREADY_GRANTED, GRANT_CHANGED, UNKNOWN_ROLE, UNKNOWN_USER, USER_DELETED};

const ROLE: &str = "developer";

/// One `grant_global_checked` call: kind, principal, expected, role.
type GlobalCall = (String, Principal, Option<String>, String);

/// An `AuthzWrite` keeping global roles on kind `lorehub` by user id, as authz's checked global
/// grant does, over the declared role names `declared`. `fails`, when set, answers every call.
struct FakeGlobal {
    declared: Vec<String>,
    global: Mutex<HashMap<String, String>>,
    fails: Mutex<Option<Error>>,
    calls: Mutex<Vec<GlobalCall>>,
}

impl FakeGlobal {
    fn new(declared: &[&str]) -> Arc<FakeGlobal> {
        Arc::new(FakeGlobal {
            declared: declared.iter().map(|role| role.to_string()).collect(),
            global: Mutex::new(HashMap::new()),
            fails: Mutex::new(None),
            calls: Mutex::new(Vec::new()),
        })
    }

    fn calls(&self) -> Vec<GlobalCall> {
        self.calls.lock().unwrap().clone()
    }

    fn global_of(&self, user: &str) -> Option<String> {
        self.global.lock().unwrap().get(user).cloned()
    }
}

#[async_trait]
impl AuthzWrite for FakeGlobal {
    async fn grant(&self, _: String, _: String, _: Principal, _: String) -> Result<(), Error> {
        unreachable!("the default role writes only a global role")
    }

    async fn revoke(&self, _: String, _: String, _: Principal) -> Result<(), Error> {
        unreachable!("the default role writes only a global role")
    }

    async fn grant_checked(
        &self,
        _: String,
        _: String,
        _: Principal,
        _: Option<String>,
        _: String,
        _: Option<String>,
    ) -> Result<(), Error> {
        unreachable!("the default role writes only a global role")
    }

    async fn revoke_checked(
        &self,
        _: String,
        _: String,
        _: Principal,
        _: String,
        _: Option<String>,
    ) -> Result<(), Error> {
        unreachable!("the default role writes only a global role")
    }

    async fn grant_global_checked(
        &self,
        kind: String,
        principal: Principal,
        expected: Option<String>,
        role: String,
    ) -> Result<(), Error> {
        self.calls
            .lock()
            .unwrap()
            .push((kind, principal.clone(), expected.clone(), role.clone()));
        if let Some(e) = self.fails.lock().unwrap().clone() {
            return Err(e);
        }
        if !self.declared.contains(&role) {
            return Err(Error::not_found(UNKNOWN_ROLE));
        }
        let mut global = self.global.lock().unwrap();
        match (global.get(&principal.id), expected) {
            (None, None) => {
                global.insert(principal.id, role);
                Ok(())
            }
            (Some(_), None) => Err(Error::conflict(ALREADY_GRANTED)),
            (_, Some(_)) => unreachable!("the default role expects no global role"),
        }
    }

    async fn revoke_global_checked(&self, _: String, _: Principal, _: String) -> Result<(), Error> {
        unreachable!("the default role revokes nothing")
    }

    async fn grant_creator(&self, _: String, _: String, _: Principal) -> Result<(), Error> {
        unreachable!("the default role writes only a global role")
    }

    async fn drop_resource(&self, _: String, _: String) -> Result<(), Error> {
        unreachable!("the default role writes only a global role")
    }
}

/// lorehub's own roles declaration, landed.
fn declared_catalog() -> Arc<CatalogState> {
    let state = Arc::new(CatalogState::new("pending".into()));
    state.set(Ok(()));
    state
}

fn granter(role: Option<&str>, fake: &Arc<FakeGlobal>) -> DefaultRole {
    DefaultRole::new(role.map(String::from), fake.clone(), declared_catalog())
}

fn registered(user: &str, provider: &str) -> UserRegistered {
    UserRegistered {
        user_id: user.into(),
        display_name: "Ann".into(),
        provider: provider.into(),
    }
}

fn promoted(user: &str) -> UserPromoted {
    UserPromoted {
        user_id: user.into(),
        from_provider: "guest".into(),
        to_provider: "password".into(),
    }
}

fn user(id: &str) -> Principal {
    Principal {
        kind: PrincipalKind::User,
        id: id.into(),
    }
}

#[tokio::test]
async fn a_non_guest_registration_grants_the_role_expecting_none() {
    let fake = FakeGlobal::new(&[ROLE]);
    granter(Some(ROLE), &fake)
        .registered(&registered("p1", "password"))
        .await
        .unwrap();
    assert_eq!(
        fake.calls(),
        vec![(KIND.to_string(), user("p1"), None, ROLE.to_string())]
    );
    assert_eq!(fake.global_of("p1").as_deref(), Some(ROLE));
}

#[tokio::test]
async fn a_guest_registration_grants_nothing() {
    let fake = FakeGlobal::new(&[ROLE]);
    granter(Some(ROLE), &fake)
        .registered(&registered("p1", accountsevents::providers::GUEST))
        .await
        .unwrap();
    assert!(
        fake.calls().is_empty(),
        "a guest is granted at its promotion, never at registration"
    );
}

#[tokio::test]
async fn a_promotion_grants_the_role() {
    let fake = FakeGlobal::new(&[ROLE]);
    granter(Some(ROLE), &fake).promoted(&promoted("p1")).await.unwrap();
    assert_eq!(
        fake.calls(),
        vec![(KIND.to_string(), user("p1"), None, ROLE.to_string())]
    );
    assert_eq!(fake.global_of("p1").as_deref(), Some(ROLE));
}

#[tokio::test]
async fn a_redelivery_acknowledges_without_a_second_write() {
    let fake = FakeGlobal::new(&[ROLE]);
    let granter = granter(Some(ROLE), &fake);
    granter.registered(&registered("p1", "password")).await.unwrap();
    granter.registered(&registered("p1", "password")).await.unwrap();
    granter.promoted(&promoted("p1")).await.unwrap();
    assert_eq!(
        fake.calls().len(),
        3,
        "every delivery asks authz, which refuses the repeats"
    );
    assert_eq!(fake.global_of("p1").as_deref(), Some(ROLE));
}

#[tokio::test]
async fn a_user_holding_another_global_role_keeps_it() {
    let fake = FakeGlobal::new(&[ROLE, "admin"]);
    fake.global.lock().unwrap().insert("p1".into(), "admin".into());
    granter(Some(ROLE), &fake)
        .registered(&registered("p1", "password"))
        .await
        .unwrap();
    assert_eq!(
        fake.global_of("p1").as_deref(),
        Some("admin"),
        "the held role is never replaced"
    );
}

#[tokio::test]
async fn an_unset_role_grants_nothing() {
    let fake = FakeGlobal::new(&[ROLE]);
    let granter = granter(None, &fake);
    granter.registered(&registered("p1", "password")).await.unwrap();
    granter.promoted(&promoted("p2")).await.unwrap();
    assert!(fake.calls().is_empty());
}

#[tokio::test]
async fn a_role_the_kind_lacks_is_acknowledged_once_lore_declared_its_roles() {
    let fake = FakeGlobal::new(&["viewer"]);
    granter(Some(ROLE), &fake)
        .registered(&registered("p1", "password"))
        .await
        .unwrap();
    assert_eq!(fake.calls().len(), 1);
    assert_eq!(fake.global_of("p1"), None);
}

#[tokio::test]
async fn a_role_the_kind_lacks_fails_the_delivery_while_lore_declares_its_roles() {
    let fake = FakeGlobal::new(&["viewer"]);
    let pending = Arc::new(CatalogState::new("pending".into()));
    let granter = DefaultRole::new(Some(ROLE.into()), fake.clone(), pending);
    let e = granter.registered(&registered("p1", "password")).await.unwrap_err();
    assert_eq!(
        (e.status, e.msg.as_str()),
        (Status::NotFound, UNKNOWN_ROLE),
        "retried, not lost to a boot race"
    );
}

#[tokio::test]
async fn an_unreachable_authz_fails_the_delivery() {
    let fake = FakeGlobal::new(&[ROLE]);
    *fake.fails.lock().unwrap() = Some(Error::unavailable("authz unreachable"));
    let e = granter(Some(ROLE), &fake).promoted(&promoted("p1")).await.unwrap_err();
    assert_eq!(e.status, Status::Unavailable, "the plane retries the delivery");
}

#[tokio::test]
async fn another_conflict_fails_the_delivery() {
    let fake = FakeGlobal::new(&[ROLE]);
    *fake.fails.lock().unwrap() = Some(Error::conflict(GRANT_CHANGED));
    let e = granter(Some(ROLE), &fake)
        .registered(&registered("p1", "password"))
        .await
        .unwrap_err();
    assert_eq!((e.status, e.msg.as_str()), (Status::Conflict, GRANT_CHANGED));
}

#[tokio::test]
async fn a_deleted_user_is_acknowledged() {
    for gone in [Error::conflict(USER_DELETED), Error::not_found(UNKNOWN_USER)] {
        let fake = FakeGlobal::new(&[ROLE]);
        *fake.fails.lock().unwrap() = Some(gone.clone());
        granter(Some(ROLE), &fake)
            .registered(&registered("p1", "password"))
            .await
            .unwrap_or_else(|e| panic!("{gone:?} answered {e:?}: a deleted user would stall the subscription forever"));
    }
}

fn role_info(name: &str) -> RoleInfo {
    RoleInfo {
        name: name.into(),
        actions: vec!["read".into()],
    }
}

#[tokio::test]
async fn the_check_stays_red_while_the_role_is_missing() {
    let state = CatalogState::new("lorehub default global role not checked yet".into());
    let answers = Mutex::new(VecDeque::from([
        Err(Error::unavailable("authz unreachable")),
        Ok(vec![role_info("viewer")]),
        Ok(vec![role_info("viewer"), role_info(ROLE)]),
    ]));
    let mut slept = Vec::new();
    let mut verdicts = Vec::new();
    check_until_declared(
        ROLE,
        &state,
        || std::future::ready(answers.lock().unwrap().pop_front().unwrap()),
        |backoff| {
            slept.push(backoff);
            verdicts.push(state.get());
            std::future::ready(())
        },
    )
    .await;
    assert_eq!(slept, vec![FIRST_BACKOFF, FIRST_BACKOFF * 2]);
    assert!(
        verdicts[0].as_ref().unwrap_err().contains("not checked yet"),
        "{verdicts:?}"
    );
    assert!(
        verdicts[1]
            .as_ref()
            .unwrap_err()
            .contains("is not declared on kind lorehub"),
        "{verdicts:?}"
    );
    assert_eq!(state.get(), Ok(()), "green once the kind declares the role");
}

#[test]
fn the_role_config_is_optional_and_format_checked() {
    assert_eq!(configured(&*env(&[])).unwrap(), None);
    assert_eq!(configured(&*env(&[(ROLE_VAR, "  ")])).unwrap(), None, "blank is unset");
    assert_eq!(configured(&*env(&[(ROLE_VAR, ROLE)])).unwrap().as_deref(), Some(ROLE));
    for bad in ["Developer", " developer", "-dev", "dev role"] {
        let e = configured(&*env(&[(ROLE_VAR, bad)])).unwrap_err().to_string();
        assert!(e.starts_with("invalid LOREHUB_DEFAULT_GLOBAL_ROLE"), "{bad:?}: {e}");
    }
}

#[tokio::test]
async fn init_subscribes_to_both_topics_and_checks_a_configured_role() {
    let (ctx, _module) = try_wired(FakeCatalog::new([]), env(&[(ROLE_VAR, ROLE)])).unwrap();
    let subs = ctx.bus().subscriptions();
    for (id, topic) in [
        (REGISTERED_SUB.id, "user.registered"),
        (PROMOTED_SUB.id, "user.promoted"),
    ] {
        assert!(
            subs.contains(&(id.to_string(), topic.to_string())),
            "{id} on {topic}: {subs:?}"
        );
    }
    assert_eq!(ready_checks(&ctx, crate::default_role::READY_CHECK).len(), 1);
}

#[tokio::test]
async fn init_subscribes_without_a_role_and_adds_no_check() {
    let (ctx, _module) = try_wired(FakeCatalog::new([]), env(&[])).unwrap();
    let ids: Vec<String> = ctx.bus().subscriptions().into_iter().map(|(id, _)| id).collect();
    assert!(
        ids.contains(&REGISTERED_SUB.id.to_string()) && ids.contains(&PROMOTED_SUB.id.to_string()),
        "{ids:?}"
    );
    assert!(ready_checks(&ctx, crate::default_role::READY_CHECK).is_empty());
}

#[tokio::test]
async fn init_refuses_a_malformed_role() {
    let e = try_wired(FakeCatalog::new([]), env(&[(ROLE_VAR, "Not A Role")]))
        .err()
        .expect("init fails");
    assert!(e.to_string().contains(ROLE_VAR), "{e}");
}

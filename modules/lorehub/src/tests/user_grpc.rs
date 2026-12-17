//! `lore.user.v1` over `grpc::router`: every caller's bearer token checked by a fake verifier, the
//! user lookups answered from a fake directory and the registry RPCs from the registry.

use super::*;
use crate::grpc::{MALFORMED_PARTITION, MAY_NOT_READ_PARTITION, NO_QUERY, NO_TOKEN, REFUSED_TOKEN};
use crate::revisions::PublicAccess;
use crate::store::Store;
use accountsapi::SubjectKind;
use lore_wire::lore::user::v1::{
    repository_registry_service_client::RepositoryRegistryServiceClient, user_find_request::Query,
    user_service_client::UserServiceClient, RepositoryListRequest, RepositoryRegisterRequest, RepositoryRenameRequest,
    RepositoryUnregisterRequest, UserFindRequest, UserGetRequest,
};
use tonic::Code;

/// A Lore CLI login token for user `p1`, which carries the login audience.
const LOGIN_P1: &str = "login-p1";
/// An exchanged token for user `p1`, which carries the resource server's audience.
const EXCHANGED_P1: &str = "exchanged-p1";
/// A login token for user `p2`.
const LOGIN_P2: &str = "login-p2";
/// A service token for client `ci`, which carries the resource server's audience.
const SERVICE_CI: &str = "service-ci";
/// A game API token for user `p1`, whose audience lorehub never accepts.
const SWAROG_P1: &str = "swarog-p1";
/// The anonymous client a public repository grants read.
const PUBLIC: &str = "c_anonymous";

/// A `TokenVerifier` answering each known token with its subject when the asked audiences hold
/// the token's audience, else `Ok(None)`; `fails` set, it answers that instead. It records the
/// audiences of every call.
struct FakeVerifier {
    fails: Mutex<Option<Error>>,
    asked: Mutex<Vec<Vec<String>>>,
}

impl FakeVerifier {
    fn new() -> Arc<FakeVerifier> {
        Arc::new(FakeVerifier {
            fails: Mutex::new(None),
            asked: Mutex::new(Vec::new()),
        })
    }

    fn asked(&self) -> Vec<Vec<String>> {
        self.asked.lock().unwrap().clone()
    }
}

#[async_trait]
impl TokenVerifier for FakeVerifier {
    async fn verify_access_token(
        &self,
        token: String,
        audiences: Vec<String>,
    ) -> Result<Option<VerifiedSubject>, Error> {
        self.asked.lock().unwrap().push(audiences.clone());
        if let Some(e) = self.fails.lock().unwrap().clone() {
            return Err(e);
        }
        let (audience, kind, id) = match token.as_str() {
            LOGIN_P1 => (LOGIN_AUDIENCE, SubjectKind::User, "p1"),
            EXCHANGED_P1 => (AUDIENCE, SubjectKind::User, "p1"),
            LOGIN_P2 => (LOGIN_AUDIENCE, SubjectKind::User, "p2"),
            SERVICE_CI => (AUDIENCE, SubjectKind::Client, "ci"),
            SWAROG_P1 => (accountsapi::SWAROG_AUDIENCE, SubjectKind::User, "p1"),
            _ => return Ok(None),
        };
        let accepted = audiences.iter().any(|accepted| accepted == audience);
        Ok(accepted.then(|| VerifiedSubject { kind, id: id.into() }))
    }
}

/// A `Directory` over two users, refusing more than `MAX_LOOKUP_IDS` ids as accounts does;
/// `fails` set, it answers that instead. It counts its calls.
struct FakeDirectory {
    fails: Mutex<Option<Error>>,
    calls: Mutex<usize>,
}

impl FakeDirectory {
    fn new() -> Arc<FakeDirectory> {
        Arc::new(FakeDirectory {
            fails: Mutex::new(None),
            calls: Mutex::new(0),
        })
    }

    fn calls(&self) -> usize {
        *self.calls.lock().unwrap()
    }

    fn answer(&self) -> Result<Vec<UserSummary>, Error> {
        *self.calls.lock().unwrap() += 1;
        if let Some(e) = self.fails.lock().unwrap().clone() {
            return Err(e);
        }
        let summary = |id: &str, name: &str| UserSummary {
            user_id: id.into(),
            display_name: name.into(),
            handle: format!("{name}#1234"),
            ..UserSummary::default()
        };
        Ok(vec![summary("p1", "Ada"), summary("p2", "Bob")])
    }
}

#[async_trait]
impl Directory for FakeDirectory {
    async fn users_by_id(&self, ids: Vec<String>) -> Result<Vec<UserSummary>, Error> {
        let users = self.answer()?;
        if ids.len() > accountsapi::MAX_LOOKUP_IDS {
            return Err(Error::invalid("too many ids"));
        }
        Ok(users.into_iter().filter(|user| ids.contains(&user.user_id)).collect())
    }

    async fn find_by_handle(&self, handle: String) -> Result<Option<UserSummary>, Error> {
        Ok(self.answer()?.into_iter().find(|user| user.handle == handle))
    }
}

/// The routes `crate::grpc::router` serves over `svc`, `access` and the fakes, accepting the login
/// and the resource server's audiences.
fn grpc_router(
    svc: Service,
    access: PublicAccess,
    verifier: Arc<FakeVerifier>,
    directory: Arc<FakeDirectory>,
) -> axum::Router {
    let audiences = vec![LOGIN_AUDIENCE.into(), AUDIENCE.into()];
    crate::grpc::router(crate::grpc::Api::new(
        Arc::new(svc),
        access,
        verifier,
        directory,
        audiences,
    ))
}

/// A partition check whose store and authz are never asked, for the lookups that answer the
/// caller's own user or fail before the check.
fn idle_access() -> PublicAccess {
    PublicAccess {
        store: Store::new(lazy_pool()),
        query: Arc::new(Unused),
        public_client: None,
    }
}

/// A partition check over `pool`'s registry rows and `fake`, with `public` as the anonymous client.
fn access(pool: &PgPool, fake: &Arc<FakeAuthz>, public: Option<&str>) -> PublicAccess {
    PublicAccess {
        store: Store::new(pool.clone()),
        query: fake.clone(),
        public_client: public.map(str::to_owned),
    }
}

/// A registry whose authz is never asked, for the RPCs that fail before it.
fn idle_registry() -> Service {
    Service::new(
        lazy_pool(),
        Arc::new(bus::Bus::new()),
        Arc::new(Unused),
        Arc::new(Unused),
    )
}

/// `message` with `authorization: <value>`, or none.
fn authorized<T>(message: T, value: Option<&str>) -> tonic::Request<T> {
    let mut request = tonic::Request::new(message);
    if let Some(value) = value {
        request.metadata_mut().insert("authorization", value.parse().unwrap());
    }
    request
}

/// `message` with `token` as its bearer token.
fn bearing<T>(message: T, token: &str) -> tonic::Request<T> {
    authorized(message, Some(&format!("Bearer {token}")))
}

fn users(router: &axum::Router) -> UserServiceClient<axum::Router> {
    UserServiceClient::new(router.clone())
}

fn repositories(router: &axum::Router) -> RepositoryRegistryServiceClient<axum::Router> {
    RepositoryRegistryServiceClient::new(router.clone())
}

#[track_caller]
fn assert_code<T: std::fmt::Debug>(result: Result<T, tonic::Status>, code: Code, msg: &str) {
    let status = result.expect_err("an error status");
    assert_eq!((status.code(), status.message()), (code, msg), "{status:?}");
}

/// Every RPC's answer to `authorization` `value`, as codes, each `Ok` mapped to `Code::Ok`.
async fn codes(router: &axum::Router, value: Option<&str>) -> Vec<(Code, String)> {
    let code = |result: Result<(), tonic::Status>| match result {
        Ok(()) => (Code::Ok, String::new()),
        Err(status) => (status.code(), status.message().to_string()),
    };
    let get = UserGetRequest {
        partition: Default::default(),
        id: vec!["p1".into()],
    };
    let find = UserFindRequest {
        partition: Default::default(),
        query: Some(Query::Username("Ada#1234".into())),
    };
    let id = vec![7; 16];
    let register = RepositoryRegisterRequest {
        id: id.clone().into(),
        name: "alpha".into(),
    };
    vec![
        code(users(router).user_get(authorized(get, value)).await.map(drop)),
        code(users(router).user_find(authorized(find, value)).await.map(drop)),
        code(
            repositories(router)
                .repository_list(authorized(RepositoryListRequest {}, value))
                .await
                .map(drop),
        ),
        code(
            repositories(router)
                .repository_register(authorized(register, value))
                .await
                .map(drop),
        ),
        code(
            repositories(router)
                .repository_unregister(authorized(RepositoryUnregisterRequest { id: id.clone().into() }, value))
                .await
                .map(drop),
        ),
        code(
            repositories(router)
                .repository_rename(authorized(
                    RepositoryRenameRequest {
                        id: id.into(),
                        name: "beta".into(),
                    },
                    value,
                ))
                .await
                .map(drop),
        ),
    ]
}

#[tokio::test]
async fn every_rpc_without_an_accepted_token_is_unauthenticated() {
    let (verifier, directory) = (FakeVerifier::new(), FakeDirectory::new());
    let router = grpc_router(idle_registry(), idle_access(), verifier.clone(), directory.clone());
    for value in [
        None,
        Some(""),
        Some("Bearer"),
        Some("Bearer "),
        Some("Basic login-p1"),
        Some("login-p1"),
    ] {
        let expected = vec![(Code::Unauthenticated, NO_TOKEN.to_string()); 6];
        assert_eq!(codes(&router, value).await, expected, "{value:?}");
    }
    assert!(verifier.asked().is_empty(), "no usable token reaches the verifier");
    for token in ["unknown", SWAROG_P1] {
        let expected = vec![(Code::Unauthenticated, REFUSED_TOKEN.to_string()); 6];
        assert_eq!(
            codes(&router, Some(&format!("Bearer {token}"))).await,
            expected,
            "{token}"
        );
    }
    let accepted = vec![LOGIN_AUDIENCE.to_string(), AUDIENCE.to_string()];
    assert_eq!(
        verifier.asked(),
        vec![accepted; 12],
        "both audiences asked, never the Swarog one"
    );
    assert_eq!(directory.calls(), 0);

    let get = UserGetRequest {
        partition: Default::default(),
        id: vec!["p1".into()],
    };
    let found = users(&router)
        .user_get(authorized(get, Some("bearer  login-p1 ")))
        .await;
    assert_eq!(
        found.unwrap().into_inner().user.len(),
        1,
        "the scheme in any case, the token trimmed"
    );

    *verifier.fails.lock().unwrap() = Some(Error::unavailable("accounts unreachable"));
    let expected = vec![(Code::Unavailable, "accounts unreachable".to_string()); 6];
    assert_eq!(codes(&router, Some("Bearer login-p1")).await, expected);
    *verifier.fails.lock().unwrap() = Some(Error::invalid(
        "audiences must name 1 to MAX_VERIFY_AUDIENCES resource servers",
    ));
    let expected = vec![(Code::Internal, "lorehub: token verification failed".to_string()); 6];
    assert_eq!(
        codes(&router, Some("Bearer login-p1")).await,
        expected,
        "lore's request gone wrong is not the caller's"
    );
}

#[tokio::test]
async fn no_accepted_audience_accepts_no_token() {
    let verifier = FakeVerifier::new();
    let api = crate::grpc::Api::new(
        Arc::new(idle_registry()),
        idle_access(),
        verifier.clone(),
        FakeDirectory::new(),
        Vec::new(),
    );
    let router = crate::grpc::router(api);
    let expected = vec![(Code::Unauthenticated, REFUSED_TOKEN.to_string()); 6];
    assert_eq!(codes(&router, Some("Bearer login-p1")).await, expected);
    assert!(
        verifier.asked().is_empty(),
        "the verifier is never asked with no audience"
    );
}

/// `init` mounts both services with accounts' verifier and directory, accepting the login
/// audience and, when lorehub declares a resource server, its audience.
#[tokio::test]
async fn init_mounts_lore_user_v1_for_the_configured_audiences() {
    let get = || UserGetRequest {
        partition: Default::default(),
        id: vec!["p1".into()],
    };
    let both = env(&[
        (LOGIN_AUDIENCE_VAR, LOGIN_AUDIENCE),
        (AUDIENCE_VAR, AUDIENCE),
        (RESOURCE_TEMPLATE_VAR, TEMPLATE),
    ]);
    for (vars, audiences) in [
        (both, vec![LOGIN_AUDIENCE, AUDIENCE]),
        (login_env(), vec![LOGIN_AUDIENCE]),
    ] {
        let (verifier, directory) = (FakeVerifier::new(), FakeDirectory::new());
        let (ctx, _module) = try_wired_with(FakeCatalog::new([]), vars, verifier.clone(), directory.clone()).unwrap();
        let router = ctx.take_router();
        let found = users(&router)
            .user_get(bearing(get(), LOGIN_P1))
            .await
            .unwrap()
            .into_inner()
            .user;
        assert_eq!(found.len(), 1, "{audiences:?}");
        let exchanged = users(&router).user_get(bearing(get(), EXCHANGED_P1)).await;
        if audiences.len() == 2 {
            exchanged.unwrap();
        } else {
            assert_code(exchanged, Code::Unauthenticated, REFUSED_TOKEN);
        }
        let audiences: Vec<String> = audiences.into_iter().map(String::from).collect();
        assert_eq!(
            verifier.asked(),
            vec![audiences.clone(), audiences],
            "accounts' verifier, asked by init's audiences"
        );
        assert!(directory.calls() >= 1, "accounts' directory answered");
    }
}

#[tokio::test]
async fn the_registry_rpcs_answer_for_a_login_an_exchanged_and_a_service_token() {
    let Some((pool, fake, svc)) = registry(None).await else {
        return;
    };
    let inserted = Inserted::new(&pool);
    let router = grpc_router(
        svc,
        access(&pool, &fake, None),
        FakeVerifier::new(),
        FakeDirectory::new(),
    );
    let register = |id: &RepositoryId, name: &str, token: &str| {
        let request = RepositoryRegisterRequest {
            id: id.to_vec().into(),
            name: name.into(),
        };
        let router = router.clone();
        let request = bearing(request, token);
        async move { repositories(&router).repository_register(request).await.map(drop) }
    };
    let unregister = |id: Vec<u8>, token: &str| {
        let request = bearing(RepositoryUnregisterRequest { id: id.into() }, token);
        let router = router.clone();
        async move { repositories(&router).repository_unregister(request).await.map(drop) }
    };
    let rename = |id: &RepositoryId, name: &str, token: &str| {
        let request = RepositoryRenameRequest {
            id: id.to_vec().into(),
            name: name.into(),
        };
        let router = router.clone();
        let request = bearing(request, token);
        async move { repositories(&router).repository_rename(request).await.map(drop) }
    };
    let (a, b, unknown) = (inserted.fresh().await, inserted.fresh().await, inserted.fresh().await);

    assert_code(
        register(&a, "alpha", LOGIN_P1).await,
        Code::PermissionDenied,
        MAY_NOT_REGISTER,
    );
    fake.holds_globally("p1", &[CREATE_REPO]);
    fake.holds_globally("client ci", &[CREATE_REPO]);
    register(&a, "alpha", LOGIN_P1).await.unwrap();
    register(&a, "alpha", EXCHANGED_P1).await.unwrap();
    assert_eq!(
        fake.grants(),
        vec![Call::GrantCreator(to_hex(&a), "p1".into(), true)],
        "one caller, one grant"
    );
    assert_code(
        register(&a, "beta", LOGIN_P1).await,
        Code::AlreadyExists,
        REGISTERED_ELSEWHERE,
    );
    register(&b, "beta", SERVICE_CI).await.unwrap();
    assert!(
        fake.grants()
            .contains(&Call::GrantCreator(to_hex(&b), "client ci".into(), true)),
        "the client is the creator"
    );
    assert_code(
        unregister(vec![7; 15], LOGIN_P1).await,
        Code::InvalidArgument,
        MALFORMED_ID,
    );

    assert_code(
        rename(&a, "gamma", LOGIN_P2).await,
        Code::PermissionDenied,
        MAY_NOT_RENAME,
    );
    assert_code(
        rename(&a, "", EXCHANGED_P1).await,
        Code::InvalidArgument,
        MALFORMED_NAME,
    );
    rename(&a, "gamma", EXCHANGED_P1).await.unwrap();
    assert_eq!(stored_name(&pool, &a).await.as_deref(), Some("gamma"));

    assert_code(
        unregister(a.to_vec(), LOGIN_P2).await,
        Code::PermissionDenied,
        MAY_NOT_UNREGISTER,
    );
    unregister(a.to_vec(), EXCHANGED_P1).await.unwrap();
    assert_eq!(stored_name(&pool, &a).await, None);
    let drops = fake.drops().len();
    unregister(unknown.to_vec(), LOGIN_P2).await.unwrap();
    assert_eq!(fake.drops().len(), drops, "an unknown id is Ok and drops nothing");
    fake.holds_on("client ci", &unknown, &["owner"]);
    assert_code(
        rename(&unknown, "delta", SERVICE_CI).await,
        Code::NotFound,
        UNKNOWN_REPOSITORY,
    );
    unregister(b.to_vec(), SERVICE_CI).await.unwrap();
    assert_eq!(stored_name(&pool, &b).await, None);

    fake.down.store(true, Ordering::SeqCst);
    let c = inserted.fresh().await;
    assert_code(
        register(&c, "gamma", LOGIN_P1).await,
        Code::Unavailable,
        "authz unreachable",
    );
    assert_code(
        unregister(c.to_vec(), SERVICE_CI).await,
        Code::Unavailable,
        "authz unreachable",
    );
    assert_code(
        rename(&b, "delta", SERVICE_CI).await,
        Code::Unavailable,
        "authz unreachable",
    );
}

/// The repositories a `RepositoryList` with `token` streams, or the status that ended it.
async fn list_all(router: &axum::Router, token: &str) -> Result<Vec<(Vec<u8>, Vec<String>)>, tonic::Status> {
    let mut stream = repositories(router)
        .repository_list(bearing(RepositoryListRequest {}, token))
        .await?
        .into_inner();
    let mut listed = Vec::new();
    while let Some(message) = stream.message().await? {
        listed.push((message.id.to_vec(), message.permission));
    }
    Ok(listed)
}

#[tokio::test]
async fn repository_list_streams_every_page_to_each_caller() {
    let Some((pool, fake, svc)) = registry(None).await else {
        return;
    };
    let inserted = Inserted::new(&pool);
    let router = grpc_router(
        svc,
        access(&pool, &fake, None),
        FakeVerifier::new(),
        FakeDirectory::new(),
    );
    let count = MAX_PAGE_LIMIT as usize + 50;
    let mut ids = Vec::with_capacity(count);
    for _ in 0..count {
        let id = inserted.fresh().await;
        insert_row(&inserted, &id).await;
        fake.holds_on("p1", &id, &["read", "owner"]);
        fake.holds_on("client ci", &id, &["read"]);
        ids.push(id);
    }
    *fake.only.lock().unwrap() = ids.iter().map(|id| to_hex(id)).collect();

    for (token, held) in [
        (LOGIN_P1, names(&["read", "owner"])),
        (EXCHANGED_P1, names(&["read", "owner"])),
        (SERVICE_CI, names(&["read"])),
    ] {
        let listed = list_all(&router, token).await.unwrap();
        let expected: Vec<(Vec<u8>, Vec<String>)> = ids.iter().map(|id| (id.to_vec(), held.clone())).collect();
        assert_eq!(listed, expected, "{token}: every page, in order");
    }
    let pages: Vec<Call> = fake
        .calls()
        .into_iter()
        .filter(|call| matches!(call, Call::ResourcesFor(..)))
        .collect();
    let one_list = [
        Call::ResourcesFor(None, MAX_PAGE_LIMIT),
        Call::ResourcesFor(Some(MAX_PAGE_LIMIT.to_string()), MAX_PAGE_LIMIT),
    ];
    let three_lists: Vec<Call> = one_list.iter().cycle().take(6).cloned().collect();
    assert_eq!(pages, three_lists, "two pages per list");

    *fake.page_fails.lock().unwrap() = Some(Error::unavailable("authz unreachable"));
    let mut stream = repositories(&router)
        .repository_list(bearing(RepositoryListRequest {}, LOGIN_P1))
        .await
        .unwrap()
        .into_inner();
    for _ in 0..MAX_PAGE_LIMIT {
        stream.message().await.unwrap().expect("the first page");
    }
    assert_code(stream.message().await, Code::Unavailable, "authz unreachable");

    fake.down.store(true, Ordering::SeqCst);
    assert_code(
        list_all(&router, LOGIN_P1).await,
        Code::Unavailable,
        "authz unreachable",
    );
}

#[tokio::test]
async fn user_get_and_user_find_answer_from_the_directory() {
    let Some((pool, fake, svc)) = registry(None).await else {
        return;
    };
    let inserted = Inserted::new(&pool);
    let repo = inserted.fresh().await;
    insert_row(&inserted, &repo).await;
    fake.holds_on("p1", &repo, &["read"]);
    fake.holds_on("client ci", &repo, &["read"]);
    let directory = FakeDirectory::new();
    let router = grpc_router(svc, access(&pool, &fake, None), FakeVerifier::new(), directory.clone());
    let get = |ids: Vec<String>| UserGetRequest {
        partition: repo.to_vec().into(),
        id: ids,
    };
    let find = |query: Option<Query>| UserFindRequest {
        partition: repo.to_vec().into(),
        query,
    };
    // The Lore CLI shows display_name, so it carries the handle, not the directory's "Ada".
    let ada = lore_wire::lore::user::v1::User {
        id: "p1".into(),
        display_name: "Ada#1234".into(),
        username: "Ada#1234".into(),
        email: None,
    };
    for token in [LOGIN_P1, EXCHANGED_P1, SERVICE_CI] {
        let found = users(&router)
            .user_get(bearing(get(vec!["p1".into(), "gone".into()]), token))
            .await
            .unwrap();
        assert_eq!(
            found.into_inner().user,
            vec![ada.clone()],
            "{token}: an unknown id is left out"
        );
        let found = users(&router)
            .user_find(bearing(find(Some(Query::Username("Ada#1234".into()))), token))
            .await
            .unwrap();
        assert_eq!(
            found.into_inner().user,
            vec![ada.clone()],
            "{token}: the handle is the username"
        );
    }
    let calls = directory.calls();
    let none = users(&router)
        .user_get(bearing(get(Vec::new()), LOGIN_P1))
        .await
        .unwrap();
    assert!(none.into_inner().user.is_empty());
    let by_name = users(&router)
        .user_find(bearing(find(Some(Query::DisplayName("Ada".into()))), LOGIN_P1))
        .await
        .unwrap();
    assert!(by_name.into_inner().user.is_empty(), "a display name finds nobody");
    assert_eq!(directory.calls(), calls, "neither asks the directory");
    let missing = users(&router)
        .user_find(bearing(find(Some(Query::Username("Eve#1".into()))), LOGIN_P1))
        .await
        .unwrap();
    assert!(missing.into_inner().user.is_empty());
    assert_code(
        users(&router).user_find(bearing(find(None), LOGIN_P1)).await,
        Code::InvalidArgument,
        NO_QUERY,
    );

    let too_many = (0..=accountsapi::MAX_LOOKUP_IDS).map(|i| i.to_string()).collect();
    assert_code(
        users(&router).user_get(bearing(get(too_many), LOGIN_P1)).await,
        Code::InvalidArgument,
        "too many ids",
    );
    *directory.fails.lock().unwrap() = Some(Error::unavailable("accounts unreachable"));
    let found = users(&router).user_get(bearing(get(vec!["p1".into()]), LOGIN_P1)).await;
    assert_code(found, Code::Unavailable, "accounts unreachable");
    let found = users(&router)
        .user_find(bearing(find(Some(Query::Username("Ada#1234".into()))), LOGIN_P1))
        .await;
    assert_code(found, Code::Unavailable, "accounts unreachable");
}

fn ada() -> lore_wire::lore::user::v1::User {
    lore_wire::lore::user::v1::User {
        id: "p1".into(),
        display_name: "Ada#1234".into(),
        username: "Ada#1234".into(),
        email: None,
    }
}

fn bob() -> lore_wire::lore::user::v1::User {
    lore_wire::lore::user::v1::User {
        id: "p2".into(),
        display_name: "Bob#1234".into(),
        username: "Bob#1234".into(),
        email: None,
    }
}

/// `UserGet` of `ids` and `UserFind` of `handle` in `partition` with `token`, each as its users or status.
async fn lookups(
    router: &axum::Router,
    token: &str,
    partition: &[u8],
    ids: &[&str],
    handle: &str,
) -> [Result<Vec<lore_wire::lore::user::v1::User>, tonic::Status>; 2] {
    let get = UserGetRequest {
        partition: partition.to_vec().into(),
        id: ids.iter().map(|id| id.to_string()).collect(),
    };
    let find = UserFindRequest {
        partition: partition.to_vec().into(),
        query: Some(Query::Username(handle.into())),
    };
    [
        users(router)
            .user_get(bearing(get, token))
            .await
            .map(|r| r.into_inner().user),
        users(router)
            .user_find(bearing(find, token))
            .await
            .map(|r| r.into_inner().user),
    ]
}

/// A repository partition answers any user to a caller that reads the granted repository, a user or
/// a service client as itself, or to anyone when the anonymous client reads it; any other caller,
/// a pending row and an unknown id are PERMISSION_DENIED before the directory is asked. A partition
/// neither empty nor 16 bytes is INVALID_ARGUMENT; an authz error passes through.
#[tokio::test]
async fn a_lookup_in_a_repository_needs_read_on_it() {
    let Some((pool, fake, svc)) = registry(None).await else {
        return;
    };
    let inserted = Inserted::new(&pool);
    let directory = FakeDirectory::new();
    let router = grpc_router(
        svc,
        access(&pool, &fake, Some(PUBLIC)),
        FakeVerifier::new(),
        directory.clone(),
    );
    let (private, public, pending, unknown) = (
        inserted.fresh().await,
        inserted.fresh().await,
        inserted.fresh().await,
        inserted.fresh().await,
    );
    insert_row(&inserted, &private).await;
    insert_row(&inserted, &public).await;
    inserted.insert(&pending, "pending", false).await;
    let anonymous = format!("client {PUBLIC}");
    fake.holds_on("p1", &private, &["read"]);
    fake.holds_on(&anonymous, &public, &["read", "presign"]);
    for id in [&pending, &unknown] {
        fake.holds_on("p2", id, &["read"]);
        fake.holds_on(&anonymous, id, &["read"]);
    }

    let [got, found] = lookups(&router, LOGIN_P1, &private, &["p2"], "Bob#1234").await;
    assert_eq!(
        (got.unwrap(), found.unwrap()),
        (vec![bob()], vec![bob()]),
        "a reader meets another user"
    );

    let calls = directory.calls();
    for (token, id) in [
        (LOGIN_P2, &private),
        (SERVICE_CI, &private),
        (LOGIN_P2, &pending),
        (LOGIN_P2, &unknown),
    ] {
        for answer in lookups(&router, token, id, &["p1"], "Ada#1234").await {
            assert_code(answer, Code::PermissionDenied, MAY_NOT_READ_PARTITION);
        }
    }
    assert_eq!(directory.calls(), calls, "a refused lookup never asks the directory");

    fake.holds_on("client ci", &private, &["read"]);
    let [got, found] = lookups(&router, SERVICE_CI, &private, &["p1"], "Ada#1234").await;
    assert_eq!(
        (got.unwrap(), found.unwrap()),
        (vec![ada()], vec![ada()]),
        "a service client reads as itself"
    );

    for token in [LOGIN_P2, SERVICE_CI] {
        let [got, found] = lookups(&router, token, &public, &["p1"], "Ada#1234").await;
        assert_eq!(
            (got.unwrap(), found.unwrap()),
            (vec![ada()], vec![ada()]),
            "{token}: a public repository"
        );
    }

    for partition in [vec![7; 15], vec![7; 17], vec![7; 1]] {
        for answer in lookups(&router, LOGIN_P1, &partition, &["p2"], "Bob#1234").await {
            assert_code(answer, Code::InvalidArgument, MALFORMED_PARTITION);
        }
    }

    fake.down.store(true, Ordering::SeqCst);
    for answer in lookups(&router, LOGIN_P1, &private, &["p2"], "Bob#1234").await {
        assert_code(answer, Code::Unavailable, "authz unreachable");
    }
}

/// An empty or all-zero partition answers only the caller's own user, never asking authz: another
/// user is left out, and a service client, which is no user, meets nobody.
#[tokio::test]
async fn an_empty_partition_answers_only_the_callers_own_user() {
    let router = grpc_router(
        idle_registry(),
        idle_access(),
        FakeVerifier::new(),
        FakeDirectory::new(),
    );
    for partition in [Vec::new(), vec![0; 16]] {
        let [got, found] = lookups(&router, LOGIN_P1, &partition, &["p1", "p2"], "Ada#1234").await;
        assert_eq!(
            (got.unwrap(), found.unwrap()),
            (vec![ada()], vec![ada()]),
            "{partition:?}: the caller"
        );
        let [got, found] = lookups(&router, LOGIN_P1, &partition, &["p2"], "Bob#1234").await;
        assert_eq!(
            (got.unwrap(), found.unwrap()),
            (Vec::new(), Vec::new()),
            "{partition:?}: another user"
        );
        let [got, found] = lookups(&router, SERVICE_CI, &partition, &["p1"], "Ada#1234").await;
        assert_eq!(
            (got.unwrap(), found.unwrap()),
            (Vec::new(), Vec::new()),
            "{partition:?}: a service client"
        );
    }
}

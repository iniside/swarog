//! The resource server, role and grants_of ops through the clients `remote_factories()` provides, over a live
//! edge to the generated server adapters: every argument arrives as sent and every answer,
//! error status included, comes back as the peer gave it.

use std::sync::{Arc, Mutex};

use authzapi::{
    Actions, AuthzCatalog, AuthzQuery, Grant, GrantsPage, HoldersPage, Principal, PrincipalKind, ResourceAccess,
    ResourceGrant, ResourceServer, Resources, RoleDecl, RoleInfo,
};
use lifecycle::Context;
use opsapi::{Caller, Error, Status};

/// An `AuthzCatalog` that keeps each resource server and role declaration and answers `answer`.
struct Catalog {
    seen: Mutex<Vec<(String, String, ResourceServer)>>,
    roles_seen: Mutex<Vec<(String, String, Vec<RoleDecl>)>>,
    answer: Result<(), Error>,
}

#[async_trait::async_trait]
impl AuthzCatalog for Catalog {
    async fn declare_kind(&self, _: String, _: String, _: Vec<String>) -> Result<(), Error> {
        unreachable!("the test declares no kind")
    }

    async fn declare_resource_server(&self, kind: String, owner: String, server: ResourceServer) -> Result<(), Error> {
        self.seen.lock().unwrap().push((kind, owner, server));
        self.answer.clone()
    }

    async fn declare_roles(&self, kind: String, owner: String, roles: Vec<RoleDecl>) -> Result<(), Error> {
        self.roles_seen.lock().unwrap().push((kind, owner, roles));
        self.answer.clone()
    }
}

/// One `grants_of` call as the peer received it: principal, kind, cursor and limit.
type GrantsOfCall = (Principal, String, Option<String>, u32);

/// An `AuthzQuery` that keeps each resource or audience access question and answers `answer`,
/// each `roles` kind, answering `roles`, and each `grants_of` question, answering `grants`.
struct Query {
    seen: Mutex<Vec<(Principal, String)>>,
    answer: Result<ResourceAccess, Error>,
    kinds_seen: Mutex<Vec<String>>,
    roles: Result<Vec<RoleInfo>, Error>,
    grants_seen: Mutex<Vec<GrantsOfCall>>,
    grants: Result<GrantsPage, Error>,
}

#[async_trait::async_trait]
impl AuthzQuery for Query {
    async fn actions(&self, _: Principal, _: String, _: Option<String>) -> Result<Actions, Error> {
        unreachable!("the tests ask only resource_access, audience_access and roles")
    }

    async fn resources_for(
        &self,
        _: Principal,
        _: String,
        _: String,
        _: Option<String>,
        _: u32,
    ) -> Result<Resources, Error> {
        unreachable!("the tests ask only resource_access, audience_access and roles")
    }

    async fn roles(&self, kind: String) -> Result<Vec<RoleInfo>, Error> {
        self.kinds_seen.lock().unwrap().push(kind);
        self.roles.clone()
    }

    async fn holders(&self, _: String, _: String, _: Option<String>, _: u32) -> Result<HoldersPage, Error> {
        unreachable!("the tests ask only resource_access, audience_access and roles")
    }

    async fn holders_of_kind(&self, _: String, _: Option<String>, _: u32) -> Result<HoldersPage, Error> {
        unreachable!("the tests ask only resource_access, audience_access and roles")
    }

    async fn global_role(&self, _: Principal, _: String) -> Result<Option<String>, Error> {
        unreachable!("these tests ask for no global role")
    }

    async fn grants_of(
        &self,
        principal: Principal,
        kind: String,
        cursor: Option<String>,
        limit: u32,
    ) -> Result<GrantsPage, Error> {
        self.grants_seen.lock().unwrap().push((principal, kind, cursor, limit));
        self.grants.clone()
    }

    async fn resource_access(&self, principal: Principal, resource: String) -> Result<ResourceAccess, Error> {
        self.seen.lock().unwrap().push((principal, resource));
        self.answer.clone()
    }

    async fn audience_access(&self, principal: Principal, audience: String) -> Result<ResourceAccess, Error> {
        self.seen.lock().unwrap().push((principal, audience));
        self.answer.clone()
    }
}

fn lore_server() -> ResourceServer {
    ResourceServer {
        audience: "https://lore.example".into(),
        resource_template: "https://lore.example/repos/{id}".into(),
        resource_id_template: "urc-{id}".into(),
        resource_wildcard: "urc-*".into(),
        required_action: "read".into(),
        actions: vec!["read".into(), "write".into()],
        root_domains: vec!["lore.example".into()],
    }
}

fn user() -> Principal {
    Principal {
        kind: PrincipalKind::User,
        id: "00000000-0000-4000-8000-000000000001".into(),
    }
}

const RESOURCE: &str = "https://lore.example/repos/0a1b";
const AUDIENCE: &str = "https://lore.example";

/// The two clients `remote_factories()` provides, dialed to `catalog` and `query` served
/// through the generated adapters, with the running server to close.
async fn over_edge(
    catalog: Arc<Catalog>,
    query: Arc<Query>,
) -> (Arc<dyn AuthzCatalog>, Arc<dyn AuthzQuery>, edge::RunningServer) {
    let ca = edge::DevCA::generate().unwrap();
    let mut server = edge::Server::new();
    crate::authz_catalog_rpc::register_server(&mut server, catalog);
    crate::authz_query_rpc::register_server(&mut server, query);
    let running = server.listen("127.0.0.1:0".parse().unwrap(), &ca).unwrap();
    let caller: Arc<dyn Caller> = Arc::new(edge::Client::dial(running.local_addr(), &ca).await.unwrap());
    let ctx = Context::new();
    for factory in crate::remote_factories() {
        factory(&ctx, caller.clone());
    }
    let catalog = ctx
        .registry()
        .try_require::<dyn AuthzCatalog>(authzapi::authz_catalog_rpc::REGISTRY_KEY)
        .expect("remote_factories provides authz.authz_catalog");
    let query = ctx
        .registry()
        .try_require::<dyn AuthzQuery>(authzapi::authz_query_rpc::REGISTRY_KEY)
        .expect("remote_factories provides authz.authz_query");
    (catalog, query, running)
}

fn catalog(answer: Result<(), Error>) -> Arc<Catalog> {
    Arc::new(Catalog {
        seen: Mutex::new(Vec::new()),
        roles_seen: Mutex::new(Vec::new()),
        answer,
    })
}

fn query(answer: Result<ResourceAccess, Error>) -> Arc<Query> {
    roles_query(answer, Ok(Vec::new()))
}

fn roles_query(answer: Result<ResourceAccess, Error>, roles: Result<Vec<RoleInfo>, Error>) -> Arc<Query> {
    query_with(
        answer,
        roles,
        Ok(GrantsPage {
            grants: Vec::new(),
            next: None,
        }),
    )
}

fn grants_query(grants: Result<GrantsPage, Error>) -> Arc<Query> {
    query_with(Ok(ResourceAccess::Denied), Ok(Vec::new()), grants)
}

fn query_with(
    answer: Result<ResourceAccess, Error>,
    roles: Result<Vec<RoleInfo>, Error>,
    grants: Result<GrantsPage, Error>,
) -> Arc<Query> {
    Arc::new(Query {
        seen: Mutex::new(Vec::new()),
        answer,
        kinds_seen: Mutex::new(Vec::new()),
        roles,
        grants_seen: Mutex::new(Vec::new()),
        grants,
    })
}

#[tokio::test]
async fn declare_resource_server_round_trips_over_the_edge() {
    let served = catalog(Ok(()));
    let (client, _, running) = over_edge(served.clone(), query(Ok(ResourceAccess::Denied))).await;

    client
        .declare_resource_server("lorehub".into(), "lorehub".into(), lore_server())
        .await
        .unwrap();
    assert_eq!(
        *served.seen.lock().unwrap(),
        vec![("lorehub".to_string(), "lorehub".to_string(), lore_server())],
        "the peer receives every argument as sent"
    );
    running.close();
}

#[tokio::test]
async fn declare_resource_server_error_comes_back_with_its_status() {
    let served = catalog(Err(Error::conflict(authzapi::KIND_OWNED_ELSEWHERE)));
    let (client, _, running) = over_edge(served, query(Ok(ResourceAccess::Denied))).await;

    let err = client
        .declare_resource_server("lorehub".into(), "other".into(), lore_server())
        .await
        .unwrap_err();
    assert_eq!(err.status, Status::Conflict);
    assert_eq!(err.msg, authzapi::KIND_OWNED_ELSEWHERE);
    running.close();
}

#[tokio::test]
async fn resource_access_round_trips_every_answer_over_the_edge() {
    let granted = ResourceAccess::Granted {
        audience: "https://lore.example".into(),
        root_domains: vec!["lore.example".into(), "example.net".into()],
        grant: ResourceGrant {
            resource_id: "urc-0a1b".into(),
            permission: vec!["read".into(), "write".into()],
        },
    };
    let listing = ResourceAccess::Listing {
        audience: "https://lore.example".into(),
        root_domains: vec!["lore.example".into(), "example.net".into()],
    };
    for answer in [ResourceAccess::NotAResource, ResourceAccess::Denied, granted, listing] {
        let served = query(Ok(answer.clone()));
        let (_, client, running) = over_edge(catalog(Ok(())), served.clone()).await;

        assert_eq!(client.resource_access(user(), RESOURCE.into()).await.unwrap(), answer);
        assert_eq!(
            *served.seen.lock().unwrap(),
            vec![(user(), RESOURCE.to_string())],
            "the peer receives the principal and the resource as sent"
        );
        running.close();
    }
}

#[tokio::test]
async fn audience_access_round_trips_every_answer_over_the_edge() {
    let service = Principal {
        kind: PrincipalKind::Client,
        id: "svc-a".into(),
    };
    let granted = ResourceAccess::Granted {
        audience: AUDIENCE.into(),
        root_domains: vec!["lore.example".into()],
        grant: ResourceGrant {
            resource_id: "urc-*".into(),
            permission: vec!["read".into()],
        },
    };
    let listing = ResourceAccess::Listing {
        audience: AUDIENCE.into(),
        root_domains: vec!["lore.example".into()],
    };
    for answer in [ResourceAccess::NotAResource, ResourceAccess::Denied, granted, listing] {
        let served = query(Ok(answer.clone()));
        let (_, client, running) = over_edge(catalog(Ok(())), served.clone()).await;

        assert_eq!(
            client.audience_access(service.clone(), AUDIENCE.into()).await.unwrap(),
            answer
        );
        assert_eq!(
            *served.seen.lock().unwrap(),
            vec![(service.clone(), AUDIENCE.to_string())],
            "the peer receives the principal and the audience as sent"
        );
        running.close();
    }
}

#[tokio::test]
async fn resource_access_error_comes_back_with_its_status() {
    let served = query(Err(Error::unavailable("authz: resource servers not served yet")));
    let (_, client, running) = over_edge(catalog(Ok(())), served).await;

    let err = client.resource_access(user(), RESOURCE.into()).await.unwrap_err();
    assert_eq!(err.status, Status::Unavailable);
    assert_eq!(err.msg, "authz: resource servers not served yet");
    running.close();
}

fn viewer() -> RoleDecl {
    RoleDecl {
        name: "viewer".into(),
        actions: vec!["read".into(), "presign".into()],
    }
}

#[tokio::test]
async fn declare_roles_round_trips_over_the_edge() {
    let served = catalog(Ok(()));
    let (client, _, running) = over_edge(served.clone(), query(Ok(ResourceAccess::Denied))).await;

    let roles = vec![
        viewer(),
        RoleDecl {
            name: "developer".into(),
            actions: vec!["write".into()],
        },
    ];
    client
        .declare_roles("lorehub".into(), "lorehub".into(), roles.clone())
        .await
        .unwrap();
    assert_eq!(
        *served.roles_seen.lock().unwrap(),
        vec![("lorehub".to_string(), "lorehub".to_string(), roles)],
        "the peer receives every argument as sent"
    );
    running.close();
}

#[tokio::test]
async fn declare_roles_error_comes_back_with_its_status() {
    let served = catalog(Err(Error::conflict(authzapi::KIND_OWNED_ELSEWHERE)));
    let (client, _, running) = over_edge(served, query(Ok(ResourceAccess::Denied))).await;

    let err = client
        .declare_roles("lorehub".into(), "other".into(), vec![viewer()])
        .await
        .unwrap_err();
    assert_eq!(err.status, Status::Conflict);
    assert_eq!(err.msg, authzapi::KIND_OWNED_ELSEWHERE);
    running.close();
}

#[tokio::test]
async fn roles_round_trips_over_the_edge() {
    let roles = vec![
        RoleInfo {
            name: "creator".into(),
            actions: vec!["presign".into(), "read".into(), "write".into()],
        },
        RoleInfo {
            name: "viewer".into(),
            actions: vec!["presign".into(), "read".into()],
        },
    ];
    let served = roles_query(Ok(ResourceAccess::Denied), Ok(roles.clone()));
    let (_, client, running) = over_edge(catalog(Ok(())), served.clone()).await;

    assert_eq!(client.roles("lorehub".into()).await.unwrap(), roles);
    assert_eq!(
        *served.kinds_seen.lock().unwrap(),
        vec!["lorehub".to_string()],
        "the peer receives the kind as sent"
    );
    running.close();
}

#[tokio::test]
async fn roles_error_comes_back_with_its_status() {
    let served = roles_query(
        Ok(ResourceAccess::Denied),
        Err(Error::not_found(authzapi::UNKNOWN_KIND)),
    );
    let (_, client, running) = over_edge(catalog(Ok(())), served).await;

    let err = client.roles("lorehub".into()).await.unwrap_err();
    assert_eq!(err.status, Status::NotFound);
    assert_eq!(err.msg, authzapi::UNKNOWN_KIND);
    running.close();
}

#[tokio::test]
async fn grants_of_round_trips_over_the_edge() {
    let page = GrantsPage {
        grants: vec![
            Grant {
                resource: "0a".repeat(16),
                role: "developer".into(),
            },
            Grant {
                resource: "0b".repeat(16),
                role: "viewer".into(),
            },
        ],
        next: Some("bmV4dA".into()),
    };
    let served = grants_query(Ok(page.clone()));
    let (_, client, running) = over_edge(catalog(Ok(())), served.clone()).await;

    let got = client
        .grants_of(user(), "lorehub".into(), Some("Y3Vyc29y".into()), 50)
        .await
        .unwrap();
    assert_eq!(got, page);
    assert_eq!(
        *served.grants_seen.lock().unwrap(),
        vec![(user(), "lorehub".to_string(), Some("Y3Vyc29y".to_string()), 50)],
        "the peer receives every argument as sent"
    );
    running.close();
}

#[tokio::test]
async fn grants_of_error_comes_back_with_its_status() {
    let served = grants_query(Err(Error::not_found(authzapi::UNKNOWN_KIND)));
    let (_, client, running) = over_edge(catalog(Ok(())), served).await;

    let principal = Principal {
        kind: PrincipalKind::Client,
        id: "svc".into(),
    };
    let err = client
        .grants_of(principal, "lorehub".into(), None, 1)
        .await
        .unwrap_err();
    assert_eq!(err.status, Status::NotFound);
    assert_eq!(err.msg, authzapi::UNKNOWN_KIND);
    running.close();
}

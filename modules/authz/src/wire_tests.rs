//! The monolith's half of D13: every authz op once through the generated glue, over an
//! in-process edge. `Authz::init`'s own `edge::EDGE_SLOT` contribution is applied to an
//! `edge::Server` (as `app::run` applies it in a process with an internal edge), and the three
//! generated `Client`s call it through an `edge::Client` dialed at it: the
//! `tools/rpc-macro-tests/tests/roundtrip.rs` shape. Each answer is compared with the same
//! call made straight on [`Service`], so the envelope changes nothing, and the two domain
//! refusals whose status a peer reads are checked to cross with their message: NotFound
//! [`UNKNOWN_KIND`], which a caller tells apart from the edge's unknown-method NotFound by
//! `msg`, and Conflict [`USER_DELETED`]. The split half is `tools/splitproof`'s
//! `authz_checks`.

use super::*;
use authzapi::{Grant, GrantsPage, RoleDecl, RoleInfo};
use authzrpc::{authz_catalog_rpc, authz_query_rpc, authz_write_rpc};
use opsapi::Caller;

/// The three generated clients over one edge connection to a server carrying exactly the
/// faces `Authz::init` contributed.
struct Wire {
    catalog: authz_catalog_rpc::Client,
    write: authz_write_rpc::Client,
    query: authz_query_rpc::Client,
    server: edge::RunningServer,
}

/// Registers, migrates and inits `Authz` with a [`FakeDirectory`] knowing `known` and a
/// [`FakeClients`] knowing no client in the registry, where `init` resolves them, then serves
/// `init`'s edge contributions. `init`'s two durable subscriptions register on a transport
/// that never delivers; a deleted user is planted by SQL, as the tombstone subscription
/// would plant it.
async fn served(pool: &PgPool, known: &[&str]) -> (Arc<Service>, Wire) {
    let ctx = Context::with_db_and_transport(pool.clone(), asyncevents::testing::failing_transport());
    let module = Authz::new();
    module.register(&ctx).unwrap();
    let fake = FakeDirectory(Some(known.iter().map(|id| id.to_string()).collect()));
    ctx.registry()
        .provide::<dyn accountsapi::Directory>(accountsapi::directory_rpc::REGISTRY_KEY, Arc::new(fake));
    let clients = FakeClients(Some(Vec::new()));
    ctx.registry().provide::<dyn accountsapi::ClientDirectory>(
        accountsapi::client_directory_rpc::REGISTRY_KEY,
        Arc::new(clients),
    );
    module.migrate(&ctx).await.unwrap();
    module.init(&ctx).unwrap();

    let ca = edge::DevCA::generate().unwrap();
    let mut srv = edge::Server::new();
    let regs = ctx.contributions::<edge::EdgeReg>(edge::EDGE_SLOT);
    assert_eq!(regs.len(), 1, "authz contributes one edge registration");
    for reg in &regs {
        reg.apply(&mut srv);
    }
    let server = srv.listen("127.0.0.1:0".parse().unwrap(), &ca).unwrap();
    let edge_client = edge::Client::dial(server.local_addr(), &ca).await.unwrap();
    let caller: Arc<dyn Caller> = Arc::new(edge_client);
    let wire = Wire {
        catalog: authz_catalog_rpc::Client::new(caller.clone()),
        write: authz_write_rpc::Client::new(caller.clone()),
        query: authz_query_rpc::Client::new(caller),
        server,
    };
    (module.svc(), wire)
}

#[tokio::test]
async fn every_op_crosses_the_edge_with_its_answer() {
    let Some(pool) = test_pool().await else { return };
    let _purge = PURGE_LOCK.lock().await;
    let (a, gone) = (unique_user(&pool).await, unique_user(&pool).await);
    let (svc, wire) = served(&pool, &[&a, &gone]).await;
    let kind = unique_kind(&pool, "wire").await;

    // AuthzCatalog.
    wire.catalog
        .declare_kind(kind.clone(), OWNER.into(), strings(&["read", "write"]))
        .await
        .unwrap();
    assert_eq!(
        kind_state(&pool, &kind).await,
        Some((
            OWNER.to_string(),
            strings(&["read", "write"]),
            CREATOR_ROLE.to_string(),
            1
        ))
    );

    // A role edit is not on the wire. `reader` is not `full_catalog`, so its answer is its
    // stored actions filtered by the catalog.
    svc.create_role(&kind, "reader", strings(&["read", "write"]))
        .await
        .unwrap();

    let decls = vec![
        RoleDecl {
            name: "reader".into(),
            actions: strings(&["read"]),
        },
        RoleDecl {
            name: "viewer".into(),
            actions: strings(&["read"]),
        },
    ];
    wire.catalog
        .declare_roles(kind.clone(), OWNER.into(), decls)
        .await
        .unwrap();
    let roles = wire.query.roles(kind.clone()).await.unwrap();
    assert_eq!(roles, svc.roles(kind.clone()).await.unwrap());
    assert_eq!(
        roles,
        vec![
            RoleInfo {
                name: CREATOR_ROLE.into(),
                actions: strings(&["read", "write"])
            },
            RoleInfo {
                name: "reader".into(),
                actions: strings(&["read", "write"])
            },
            RoleInfo {
                name: "viewer".into(),
                actions: strings(&["read"])
            },
        ]
    );

    // AuthzWrite: grant and grant_creator write the row the wire named.
    wire.write
        .grant(kind.clone(), "r1".into(), user(&a), "reader".into())
        .await
        .unwrap();
    wire.write
        .grant_creator(kind.clone(), "r2".into(), user(&a))
        .await
        .unwrap();
    assert_eq!(grant_of(&pool, &kind, "r1", &a).await.as_deref(), Some("reader"));
    assert_eq!(grant_of(&pool, &kind, "r2", &a).await.as_deref(), Some(CREATOR_ROLE));
    // The checked pair writes over the role it names, and its Conflict crosses with its code.
    wire.write
        .grant_checked(kind.clone(), "r3".into(), user(&a), None, "viewer".into(), None)
        .await
        .unwrap();
    wire.write
        .grant_checked(
            kind.clone(),
            "r3".into(),
            user(&a),
            Some("viewer".into()),
            "reader".into(),
            None,
        )
        .await
        .unwrap();
    assert_eq!(grant_of(&pool, &kind, "r3", &a).await.as_deref(), Some("reader"));
    let refused = wire
        .write
        .grant_checked(
            kind.clone(),
            "r3".into(),
            user(&a),
            Some("viewer".into()),
            CREATOR_ROLE.into(),
            None,
        )
        .await
        .unwrap_err();
    assert_eq!(
        (refused.status, refused.msg.as_str()),
        (Status::Conflict, authzapi::GRANT_CHANGED)
    );
    assert_eq!(grant_of(&pool, &kind, "r3", &a).await.as_deref(), Some("reader"));
    let stale = wire
        .write
        .revoke_checked(kind.clone(), "r3".into(), user(&a), "viewer".into(), None)
        .await
        .unwrap_err();
    assert_eq!(
        (stale.status, stale.msg.as_str()),
        (Status::Conflict, authzapi::GRANT_CHANGED)
    );
    wire.write
        .revoke_checked(kind.clone(), "r3".into(), user(&a), "reader".into(), None)
        .await
        .unwrap();
    assert_eq!(grant_of(&pool, &kind, "r3", &a).await, None);
    let absent = wire
        .write
        .revoke_checked(kind.clone(), "r3".into(), user(&a), "reader".into(), None)
        .await
        .unwrap_err();
    assert_eq!(
        (absent.status, absent.msg.as_str()),
        (Status::Conflict, authzapi::GRANT_CHANGED)
    );
    // `keep` crosses too: the last user answering `write` on r3 stays, its refusal coded.
    let keep = || Some("write".to_string());
    wire.write
        .grant_checked(kind.clone(), "r3".into(), user(&a), None, "reader".into(), keep())
        .await
        .unwrap();
    let last = wire
        .write
        .revoke_checked(kind.clone(), "r3".into(), user(&a), "reader".into(), keep())
        .await
        .unwrap_err();
    assert_eq!(
        (last.status, last.msg.as_str()),
        (Status::Conflict, authzapi::LAST_HOLDER)
    );
    assert_eq!(grant_of(&pool, &kind, "r3", &a).await.as_deref(), Some("reader"));
    wire.write
        .revoke_checked(kind.clone(), "r3".into(), user(&a), "reader".into(), None)
        .await
        .unwrap();
    // The checked global pair and the global role read cross too, a refusal with its code.
    assert_eq!(wire.query.global_role(user(&a), kind.clone()).await.unwrap(), None);
    wire.write
        .grant_global_checked(kind.clone(), user(&a), None, "viewer".into())
        .await
        .unwrap();
    assert_eq!(
        wire.query.global_role(user(&a), kind.clone()).await.unwrap().as_deref(),
        Some("viewer")
    );
    let held = wire
        .write
        .grant_global_checked(kind.clone(), user(&a), None, "reader".into())
        .await
        .unwrap_err();
    assert_eq!(
        (held.status, held.msg.as_str()),
        (Status::Conflict, authzapi::ALREADY_GRANTED)
    );
    let shown = wire
        .write
        .revoke_global_checked(kind.clone(), user(&a), "reader".into())
        .await
        .unwrap_err();
    assert_eq!(
        (shown.status, shown.msg.as_str()),
        (Status::Conflict, authzapi::GRANT_CHANGED)
    );
    wire.write
        .revoke_global_checked(kind.clone(), user(&a), "viewer".into())
        .await
        .unwrap();
    assert_eq!(wire.query.global_role(user(&a), kind.clone()).await.unwrap(), None);
    // A client principal crosses too: the directory, which knows no client, refuses the grant;
    // the revoke asks it nothing and finds no global role.
    let bot = client("svc-unknown");
    let e = wire
        .write
        .grant_global_checked(kind.clone(), bot.clone(), None, "viewer".into())
        .await
        .unwrap_err();
    assert_eq!((e.status, e.msg.as_str()), (Status::NotFound, authzapi::UNKNOWN_CLIENT));
    let e = wire
        .write
        .revoke_global_checked(kind.clone(), bot, "viewer".into())
        .await
        .unwrap_err();
    assert_eq!((e.status, e.msg.as_str()), (Status::Conflict, authzapi::GRANT_CHANGED));

    // AuthzQuery: each answer is the in-process answer, and the expected one.
    let actions = wire
        .query
        .actions(user(&a), kind.clone(), Some("r1".into()))
        .await
        .unwrap();
    assert_eq!(
        actions,
        svc.actions(user(&a), kind.clone(), Some("r1".into())).await.unwrap()
    );
    assert_eq!(
        actions,
        Actions {
            global: vec![],
            resource: strings(&["read", "write"])
        }
    );

    let resources = wire
        .query
        .resources_for(user(&a), kind.clone(), "read".into(), None, 10)
        .await
        .unwrap();
    assert_eq!(
        resources,
        svc.resources_for(user(&a), kind.clone(), "read".into(), None, 10)
            .await
            .unwrap()
    );
    assert_eq!(
        resources,
        Resources::Only {
            resources: strings(&["r1", "r2"]),
            next: None
        }
    );

    let holders = wire.query.holders(kind.clone(), "r1".into(), None, 10).await.unwrap();
    assert_eq!(holders, svc.holders(kind.clone(), "r1".into(), None, 10).await.unwrap());
    assert_eq!(
        holders,
        HoldersPage {
            holders: vec![holder(user(&a), "reader", false)],
            next: None
        }
    );

    let of_kind = wire.query.holders_of_kind(kind.clone(), None, 10).await.unwrap();
    assert_eq!(of_kind, svc.holders_of_kind(kind.clone(), None, 10).await.unwrap());
    assert_eq!(
        of_kind.holders,
        vec![holder(user(&a), CREATOR_ROLE, false), holder(user(&a), "reader", false)]
    );

    let grants = wire.query.grants_of(user(&a), kind.clone(), None, 10).await.unwrap();
    assert_eq!(grants, svc.grants_of(user(&a), kind.clone(), None, 10).await.unwrap());
    assert_eq!(
        grants,
        GrantsPage {
            grants: vec![
                Grant {
                    resource: "r1".into(),
                    role: "reader".into()
                },
                Grant {
                    resource: "r2".into(),
                    role: CREATOR_ROLE.into()
                },
            ],
            next: None,
        }
    );

    // A redeclare reshapes the answer the wire carries: `reader` still stores `write`, and
    // the catalog filter leaves it out.
    wire.catalog
        .declare_kind(kind.clone(), OWNER.into(), strings(&["read"]))
        .await
        .unwrap();
    let narrowed = wire
        .query
        .actions(user(&a), kind.clone(), Some("r1".into()))
        .await
        .unwrap();
    assert_eq!(
        narrowed,
        Actions {
            global: vec![],
            resource: strings(&["read"])
        }
    );

    // revoke and drop_resource.
    wire.write.revoke(kind.clone(), "r1".into(), user(&a)).await.unwrap();
    assert_eq!(grant_of(&pool, &kind, "r1", &a).await, None);
    wire.write.drop_resource(kind.clone(), "r2".into()).await.unwrap();
    assert!(is_dropped(&pool, &kind, "r2").await);
    assert_eq!(grants_on(&pool, &kind, "r2").await, 0);

    // NotFound UNKNOWN_KIND keeps its message across the edge, on a read and on a write.
    let undeclared = unique_kind(&pool, "wire-none").await;
    expect_err(
        wire.query.actions(user(&a), undeclared.clone(), None).await,
        Status::NotFound,
        UNKNOWN_KIND,
    );
    expect_err(
        wire.write
            .grant(undeclared.clone(), "r".into(), user(&a), CREATOR_ROLE.into())
            .await,
        Status::NotFound,
        UNKNOWN_KIND,
    );

    // Conflict USER_DELETED crosses as Conflict: the Directory still knows `gone`, authz
    // has recorded it deleted, and the grant writes nothing.
    plant_purged(&pool, &gone).await;
    expect_err(
        wire.write
            .grant(kind.clone(), "r3".into(), user(&gone), CREATOR_ROLE.into())
            .await,
        Status::Conflict,
        USER_DELETED,
    );
    assert_eq!(grants_on(&pool, &kind, "r3").await, 0);

    wire.server.close();
    cleanup(&pool, &[&kind], &[&gone]).await;
}

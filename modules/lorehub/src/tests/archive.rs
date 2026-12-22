//! `Revisions::archive_branch` against the fake loreserver: each refusal with its reason and with
//! nothing deleted, a head that moves before and during the call, a lost answer and its repeat, and
//! the one `lorehub.branch_deleted` the bridge's reconcile emits for it.

use super::bridge_config::{bridge_vars, config_of};
use super::fake_lore::{wire_branch, wire_lock, FakeLore};
use super::reconcile::{bridge, created, deleted, events, SERIAL};
use super::token_cache::{token, Mint};
use super::*;
use crate::archive::{DEFAULT_BRANCH, NO_ACCESS, PROTECTED};
use crate::bridge::Bridge;
use crate::client::LoreClient;
use crate::reconcile::{reconcile, Branch, Reconciled, CONCURRENT_RECONCILES};
use crate::revisions::{LorehubRevisions, PublicAccess};
use crate::service::to_hex;
use crate::store::Store;
use crate::token::TokenCache;
use bus::Bus;
use lore_wire::lore::model::v1::Repository as WireRepository;
use lorehubapi::{ArchiveOutcome, ArchiveRefusal, Revisions};
use opsapi::Status;
use tokio::sync::Semaphore;
use tonic::Code;

const MAIN: [u8; 16] = [1; 16];
const TOPIC: [u8; 16] = [2; 16];
const GONE: [u8; 16] = [3; 16];
const HEAD: [u8; 32] = [0xaa; 32];
const NEWER: [u8; 32] = [0xbb; 32];

/// A fake loreserver and `Revisions` over it. The repository `id`, registered and granted, has the
/// default branch `main`, `topic` at `HEAD` and the archived `gone`.
struct Served {
    fake: FakeLore,
    addr: std::net::SocketAddr,
    revisions: LorehubRevisions,
    id: RepositoryId,
    pool: PgPool,
    bus: Arc<Bus>,
    authz: Arc<FakeAuthz>,
    rows: Inserted,
}

/// `None` without a test database.
async fn serve() -> Option<Served> {
    let (pool, bus, authz, _) = bridge().await?;
    let rows = Inserted::new(&pool);
    let id = rows.fresh().await;
    insert_row(&rows, &id).await;
    let fake = FakeLore::default();
    {
        let mut state = fake.state.lock().unwrap();
        let mut gone = wire_branch(&GONE, "gone", &NEWER);
        gone.branch.as_mut().unwrap().deleted = true;
        state.branches = vec![
            wire_branch(&MAIN, "main", &HEAD),
            wire_branch(&TOPIC, "topic", &HEAD),
            gone,
        ];
        state.repositories = vec![WireRepository {
            id: id.to_vec().into(),
            default_branch_id: MAIN.to_vec().into(),
            ..Default::default()
        }];
    }
    let addr = fake.serve(None).await;
    Some(Served {
        revisions: over(Some(addr), &pool, &authz),
        fake,
        addr,
        id,
        pool,
        bus,
        authz,
        rows,
    })
}

/// `Revisions` as `init` wires it, over a loreserver at `addr` or with none configured.
fn over(addr: Option<std::net::SocketAddr>, pool: &PgPool, authz: &Arc<FakeAuthz>) -> LorehubRevisions {
    let bridge = addr.map(|addr| {
        let config = config_of(&bridge_vars(&format!("http://{addr}"))).unwrap().unwrap();
        Arc::new(Bridge::new(config, Mint::answering(vec![token("t1")])))
    });
    let revisions = LorehubRevisions::default();
    revisions.wire(bridge).unwrap();
    let access = PublicAccess {
        store: Store::new(pool.clone()),
        query: authz.clone(),
        public_client: None,
    };
    revisions.wire_access(access).unwrap();
    revisions
}

impl Served {
    async fn archive(&self, branch: &[u8; 16]) -> Result<ArchiveOutcome, Error> {
        self.revisions
            .archive_branch(to_hex(&self.id), to_hex(branch), to_hex(&HEAD))
            .await
    }

    fn deletes(&self) -> usize {
        self.fake
            .seen()
            .iter()
            .filter(|call| call.method == "BranchDelete")
            .count()
    }

    /// Sets what `RepositoryGet` answers as the default branch's id.
    fn set_default_branch(&self, id: &[u8]) {
        self.fake.state.lock().unwrap().repositories[0].default_branch_id = id.to_vec().into();
    }

    async fn refuses_unsent(&self, branch: &[u8; 16], refusal: ArchiveRefusal) {
        assert_eq!(self.archive(branch).await.unwrap(), ArchiveOutcome::Refused(refusal));
        assert_eq!(self.deletes(), 0, "a delete was sent");
    }

    async fn fails_unsent(&self, status: Status) {
        let outcome = self.archive(&TOPIC).await;
        assert_eq!(self.deletes(), 0, "a delete was sent: {outcome:?}");
        let e = outcome.unwrap_err();
        assert_eq!(e.status, status, "{e:?}");
    }
}

fn topic_archived(head: Option<&[u8]>) -> ArchiveOutcome {
    ArchiveOutcome::Archived {
        name: "topic".into(),
        head: head.map(to_hex),
    }
}

fn topic_already_archived() -> ArchiveOutcome {
    ArchiveOutcome::AlreadyArchived {
        name: "topic".into(),
        head: Some(to_hex(&HEAD)),
    }
}

#[tokio::test]
async fn a_branch_at_the_expected_head_is_archived_once() {
    let Some(served) = serve().await else { return };
    assert_eq!(served.archive(&TOPIC).await.unwrap(), topic_archived(Some(&HEAD)));
    let call = served.fake.seen().pop().unwrap();
    assert_eq!(call.method, "BranchDelete", "the delete comes after every read");
    assert_eq!(call.partition.as_deref(), Some(&served.id[..]));
    assert_eq!(call.bearer.as_deref(), Some("Bearer t1"));
    assert!(call.timeout.is_some());

    assert_eq!(served.archive(&TOPIC).await.unwrap(), topic_already_archived());
    assert_eq!(served.deletes(), 1, "an archived branch is not deleted again");
}

#[tokio::test]
async fn a_branch_archived_at_another_head_is_already_archived() {
    let Some(served) = serve().await else { return };
    assert_eq!(
        served.archive(&GONE).await.unwrap(),
        ArchiveOutcome::AlreadyArchived {
            name: "gone".into(),
            head: Some(to_hex(&NEWER))
        }
    );
    assert_eq!(served.deletes(), 0);
}

#[tokio::test]
async fn what_the_reads_show_refuses_before_any_delete() {
    let Some(served) = serve().await else { return };
    let refused = |refusal| ArchiveOutcome::Refused(refusal);
    assert_eq!(
        served.archive(&MAIN).await.unwrap(),
        refused(ArchiveRefusal::DefaultBranch)
    );
    assert_eq!(
        served.archive(&[9; 16]).await.unwrap(),
        refused(ArchiveRefusal::UnknownBranch)
    );

    served.fake.state.lock().unwrap().locks = vec![wire_lock(&TOPIC, b"hash", "Content/Map.umap", "ana")];
    assert_eq!(served.archive(&TOPIC).await.unwrap(), refused(ArchiveRefusal::Locked));

    served.fake.state.lock().unwrap().branches[1] = wire_branch(&TOPIC, "topic", &NEWER);
    assert_eq!(
        served.archive(&TOPIC).await.unwrap(),
        refused(ArchiveRefusal::HeadMoved { head: to_hex(&NEWER) })
    );
    assert_eq!(served.deletes(), 0);
}

#[tokio::test]
async fn a_lock_on_another_branch_does_not_hold_this_one() {
    let Some(served) = serve().await else { return };
    served.fake.state.lock().unwrap().locks = vec![wire_lock(&MAIN, b"hash", "Content/Map.umap", "ana")];
    assert_eq!(served.archive(&TOPIC).await.unwrap(), topic_archived(Some(&HEAD)));
}

#[tokio::test]
async fn loreservers_refusals_have_their_reasons_and_unknown_words_a_plain_one() {
    let Some(served) = serve().await else { return };
    for (code, words, refusal) in [
        (Code::FailedPrecondition, PROTECTED, ArchiveRefusal::Protected),
        (Code::FailedPrecondition, DEFAULT_BRANCH, ArchiveRefusal::DefaultBranch),
        (Code::PermissionDenied, NO_ACCESS, ArchiveRefusal::NotSetUp),
        (Code::NotFound, "Branch not found", ArchiveRefusal::UnknownBranch),
        (Code::FailedPrecondition, "a hook's words", ArchiveRefusal::ByServer),
        (Code::PermissionDenied, "a hook's words", ArchiveRefusal::ByServer),
        (Code::InvalidArgument, "a hook's words", ArchiveRefusal::ByServer),
    ] {
        served.fake.state.lock().unwrap().refusal = Some(("BranchDelete", code, words));
        assert_eq!(
            served.archive(&TOPIC).await.unwrap(),
            ArchiveOutcome::Refused(refusal),
            "{code:?} {words}"
        );
    }
}

#[tokio::test]
async fn a_client_that_may_not_even_read_is_not_set_up() {
    let Some(served) = serve().await else { return };
    served.fake.state.lock().unwrap().refusal = Some(("BranchGet", Code::PermissionDenied, NO_ACCESS));
    assert_eq!(
        served.archive(&TOPIC).await.unwrap(),
        ArchiveOutcome::Refused(ArchiveRefusal::NotSetUp)
    );
    assert_eq!(served.deletes(), 0);
}

#[tokio::test]
async fn a_push_during_the_call_shows_in_the_archived_head() {
    let Some(served) = serve().await else { return };
    served.fake.state.lock().unwrap().push_before_delete = Some(NEWER.to_vec());
    assert_eq!(served.archive(&TOPIC).await.unwrap(), topic_archived(Some(&NEWER)));

    // loreserver answers an all-zero head when it cannot read the one it archived.
    let Some(served) = serve().await else { return };
    served.fake.state.lock().unwrap().push_before_delete = Some(vec![0; 32]);
    assert_eq!(served.archive(&TOPIC).await.unwrap(), topic_archived(None));
}

#[tokio::test]
async fn a_lost_answer_is_unavailable_and_its_repeat_already_archived() {
    let Some(served) = serve().await else { return };
    served.fake.state.lock().unwrap().lose_delete = true;
    let e = served.archive(&TOPIC).await.unwrap_err();
    assert_eq!(e.status, Status::Unavailable, "{e:?}");
    assert_eq!(served.archive(&TOPIC).await.unwrap(), topic_already_archived());
    assert_eq!(served.deletes(), 1);
}

#[tokio::test]
async fn loreserver_away_or_unset_is_unavailable() {
    let Some(mut served) = serve().await else { return };
    let closed = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    served.revisions = over(Some(closed), &served.pool, &served.authz);
    let e = served.archive(&TOPIC).await.unwrap_err();
    assert_eq!(e.status, Status::Unavailable, "{e:?}");
    assert!(
        e.msg.contains("BranchGet") || e.msg.contains("RepositoryGet") || e.msg.contains("lock Query"),
        "{e:?}"
    );

    served.revisions = over(None, &served.pool, &served.authz);
    let e = served.archive(&TOPIC).await.unwrap_err();
    assert_eq!(
        (e.status, e.msg.as_str()),
        (Status::Unavailable, crate::client::NO_LORESERVER)
    );
}

#[tokio::test]
async fn an_unknown_repository_is_refused_unsent() {
    let Some(served) = serve().await else { return };
    // loreserver still answers the branch by its id.
    served.fake.state.lock().unwrap().repositories.clear();
    served.refuses_unsent(&TOPIC, ArchiveRefusal::UnknownBranch).await;
}

#[tokio::test]
async fn an_unset_default_branch_is_an_error_unsent() {
    let Some(served) = serve().await else { return };
    served.set_default_branch(&[]);
    served.fails_unsent(Status::Internal).await;
}

#[tokio::test]
async fn an_all_zero_default_branch_is_an_error_unsent() {
    let Some(served) = serve().await else { return };
    served.set_default_branch(&[0; 16]);
    served.fails_unsent(Status::Internal).await;
}

#[tokio::test]
async fn a_default_branch_of_a_wrong_length_is_an_error_unsent() {
    let Some(served) = serve().await else { return };
    served.set_default_branch(&[1; 15]);
    served.fails_unsent(Status::Internal).await;
}

#[tokio::test]
async fn a_failed_lock_query_is_unavailable_and_unsent() {
    let Some(served) = serve().await else { return };
    served.fake.state.lock().unwrap().refusal = Some(("Query", Code::Internal, "the locks are away"));
    served.fails_unsent(Status::Unavailable).await;
}

#[tokio::test]
async fn a_failed_repository_get_is_unavailable_and_unsent() {
    let Some(served) = serve().await else { return };
    served.fake.state.lock().unwrap().refusal = Some(("RepositoryGet", Code::Internal, "the record is away"));
    served.fails_unsent(Status::Unavailable).await;
}

#[tokio::test]
async fn a_branch_without_a_revision_has_no_head() {
    let Some(served) = serve().await else { return };
    served.fake.state.lock().unwrap().branches[1] = wire_branch(&TOPIC, "topic", &[0; 32]);
    served.refuses_unsent(&TOPIC, ArchiveRefusal::NoHead).await;
}

#[tokio::test]
async fn a_repository_lorehub_does_not_hold_is_refused_unasked() {
    let Some(mut served) = serve().await else { return };
    let registered = served.id;
    let unregistered = served.rows.fresh().await;
    let pending = served.rows.fresh().await;
    insert_pending(&served.rows, &pending, "p1").await;
    for id in [unregistered, pending] {
        served.id = id;
        served.fake.state.lock().unwrap().repositories[0].id = id.to_vec().into();
        served.refuses_unsent(&TOPIC, ArchiveRefusal::UnknownBranch).await;
        assert!(served.fake.seen().is_empty(), "loreserver was asked");
    }
    served.id = registered;
    served.fake.state.lock().unwrap().repositories[0].id = registered.to_vec().into();
    assert_eq!(served.archive(&TOPIC).await.unwrap(), topic_archived(Some(&HEAD)));
}

#[tokio::test]
async fn a_malformed_argument_never_reaches_loreserver() {
    let Some(served) = serve().await else { return };
    let (repo, topic, head) = (to_hex(&served.id), to_hex(&TOPIC), to_hex(&HEAD));
    for (repository, branch, expected) in [
        ("7".repeat(31), topic.clone(), head.clone()),
        (repo.clone(), "TOPIC".into(), head.clone()),
        (repo.clone(), topic.clone(), head.to_uppercase()),
        (repo, topic, "0".repeat(64)),
    ] {
        let e = served
            .revisions
            .archive_branch(repository, branch, expected)
            .await
            .unwrap_err();
        assert_eq!(e.status, Status::Invalid, "{e:?}");
    }
    assert!(served.fake.seen().is_empty());
}

#[tokio::test]
async fn a_peer_over_the_edge_gets_the_typed_answers() {
    let Some(served) = serve().await else { return };
    let ca = edge::DevCA::generate().unwrap();
    let mut server = edge::Server::new();
    lorehubrpc::revisions_rpc::register_server(
        &mut server,
        Arc::new(over(Some(served.addr), &served.pool, &served.authz)),
    );
    let server = server.listen("127.0.0.1:0".parse().unwrap(), &ca).unwrap();
    let caller: Arc<dyn opsapi::Caller> = Arc::new(edge::Client::dial(server.local_addr(), &ca).await.unwrap());
    let peer = lorehubrpc::revisions_rpc::Client::new(caller);
    let call = |expected: [u8; 32]| peer.archive_branch(to_hex(&served.id), to_hex(&TOPIC), to_hex(&expected));

    assert_eq!(
        call(NEWER).await.unwrap(),
        ArchiveOutcome::Refused(ArchiveRefusal::HeadMoved { head: to_hex(&HEAD) })
    );
    served.fake.state.lock().unwrap().lose_delete = true;
    let e = call(HEAD).await.unwrap_err();
    assert_eq!(e.status, Status::Unavailable, "{e:?}");
    assert_eq!(served.deletes(), 1, "the glue does not repeat a delete by itself");
    assert_eq!(call(HEAD).await.unwrap(), topic_already_archived());
}

#[tokio::test]
async fn the_reconcile_emits_one_branch_deleted_for_an_archive() {
    let _serial = SERIAL.lock().await;
    let Some(served) = serve().await else { return };
    let (pool, bus, id) = (&served.pool, &served.bus, served.id);
    let config = config_of(&bridge_vars(&format!("http://{}", served.addr)))
        .unwrap()
        .unwrap();
    let tokens = TokenCache::new(Mint::answering(vec![token("t1")]), &config);
    let reads = LoreClient::new(&config, Arc::new(tokens)).unwrap();
    let bound = Semaphore::new(CONCURRENT_RECONCILES);
    let seen = |branch: [u8; 16], name: &str| Branch {
        id: branch.to_vec(),
        name: name.into(),
        head: HEAD.to_vec(),
        fork_point: None,
    };
    reconcile(&bound, pool, bus, &reads, &id, &[]).await.unwrap();

    assert_eq!(served.archive(&TOPIC).await.unwrap(), topic_archived(Some(&HEAD)));
    assert_eq!(
        reconcile(&bound, pool, bus, &reads, &id, &[]).await.unwrap(),
        Reconciled::Applied(1)
    );
    reconcile(&bound, pool, bus, &reads, &id, &[]).await.unwrap();

    let (mut main, topic) = (created(&id, &seen(MAIN, "main")), seen(TOPIC, "topic"));
    main.1["on_default_branch"] = true.into();
    assert_eq!(
        events(pool, &id).await,
        vec![main, created(&id, &topic), deleted(&id, &topic)]
    );
}

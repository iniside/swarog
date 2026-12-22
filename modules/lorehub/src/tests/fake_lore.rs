//! A fake loreserver for the client's tests: lore-wire's server side of `RevisionService`,
//! `LockService`, `NotificationService`, `RepositoryService`, `urc.rpc.AdminService` and the legacy
//! `urc.rpc.RevisionService`, with `StorageService` from `fake_storage.rs` and `ThinClientService` from `fake_diff.rs`, on a loopback HTTP/2 listener, in clear or over TLS. It records each
//! call's scheme, partition, bearer and `grpc-timeout`, and answers `UNAUTHENTICATED` to a bearer
//! other than the accepted one, except on `ServerInfo`, which needs no token.

use super::*;
use futures::Stream;
use hyper_util::rt::{TokioExecutor, TokioIo};
use lore_wire::lore::model::v1::{Branch as WireBranch, Repository as WireRepository, RevisionItem};
use lore_wire::lore::notification::notification_service_server::{NotificationService, NotificationServiceServer};
use lore_wire::lore::notification::{Event, PublishRequest, SubscribeRequest};
use lore_wire::lore::repository::v1::repository_service_server::{RepositoryService, RepositoryServiceServer};
use lore_wire::lore::repository::v1::{
    repository_get_request, RepositoryCreateRequest, RepositoryCreateResponse, RepositoryDeleteRequest,
    RepositoryDeleteResponse, RepositoryGetRequest, RepositoryGetResponse, RepositoryListRequest,
    RepositoryListResponse, RepositoryMetadataGetRequest, RepositoryMetadataGetResponse, RepositoryMetadataSetRequest,
    RepositoryMetadataSetResponse, RepositoryRenameRequest, RepositoryRenameResponse, ScopeArchiveRequest,
    ScopeArchiveResponse, ScopeCreateRequest, ScopeCreateResponse, ScopeGetRequest, ScopeGetResponse,
    ScopeRenameRequest, ScopeRenameResponse,
};
use lore_wire::lore::revision::v1::revision_service_server::{RevisionService, RevisionServiceServer};
use lore_wire::lore::revision::v1::*;
use lore_wire::urc::lock::lock_service_server::{LockService, LockServiceServer};
use lore_wire::urc::lock::{
    AdminLockRequest, AdminLockResponse, Lock as WireLock, LockRequest, LockResponse, QueryRequest, QueryResponse,
    Resource, StatusRequest, StatusResponse, UnlockRequest, UnlockResponse,
};
use lore_wire::urc::model as legacy;
use lore_wire::urc::rpc::admin_service_server::{AdminService, AdminServiceServer};
use lore_wire::urc::rpc::{ServerInfoRequest, ServerInfoResponse};
use lore_wire::urc::rpc_legacy::revision_service_server::{
    RevisionService as LegacyRevisionService, RevisionServiceServer as LegacyRevisionServiceServer,
};
use std::net::SocketAddr;
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tonic::codegen::{Bytes, Service};
use tonic::{Request, Response, Status as GrpcStatus};

type Answer<T> = Result<Response<T>, GrpcStatus>;
/// A subscription's repository and the sender of its stream.
type Subscriber = (Vec<u8>, mpsc::UnboundedSender<Result<Event, GrpcStatus>>);
type Boxed<T> = Pin<Box<dyn Stream<Item = Result<T, GrpcStatus>> + Send>>;

/// The `:scheme` of the HTTP request, handed to the gRPC handlers as an extension.
#[derive(Clone)]
struct RequestScheme(Option<String>);

/// One call the fake answered or refused.
#[derive(Clone, Debug, Default)]
pub(super) struct Seen {
    pub(super) method: &'static str,
    /// The request's `:scheme`.
    pub(super) scheme: Option<String>,
    pub(super) partition: Option<Vec<u8>>,
    pub(super) bearer: Option<String>,
    pub(super) timeout: Option<String>,
    /// How many `Subscribe` calls of this call's partition had answered their headers before it.
    pub(super) answered: usize,
}

#[derive(Default)]
pub(super) struct FakeState {
    pub(super) branches: Vec<BranchListResponse>,
    pub(super) locks: Vec<WireLock>,
    /// The one token the fake accepts; `None` accepts any bearer.
    pub(super) accept: Option<String>,
    /// This method answers this code and these words, and does nothing.
    pub(super) refusal: Option<(&'static str, tonic::Code, &'static str)>,
    /// The next `BranchDelete` finds this head, pushed since the caller read the branch.
    pub(super) push_before_delete: Option<Vec<u8>>,
    /// `BranchDelete` archives the branch and answers `UNAVAILABLE`.
    pub(super) lose_delete: bool,
    /// `BranchList` never answers.
    pub(super) stall: bool,
    /// `Subscribe` never answers its headers.
    pub(super) stall_subscribe: bool,
    /// `Subscribe` answers its headers once this is notified.
    pub(super) hold_subscribe: Option<Arc<Notify>>,
    /// The next this many `BranchList` calls answer `UNAVAILABLE`.
    pub(super) fail_branch_list: usize,
    /// The next `BranchList` notifies the first, then waits for the second before it answers.
    pub(super) hold_branch_list: Option<(Arc<Notify>, Arc<Notify>)>,
    /// The revisions `RevisionList` knows: a page anchored at one holds it, then its `parent[0]`
    /// chain among these, at most `PAGE_ITEMS` in all; an unknown anchor is `NOT_FOUND`.
    pub(super) revisions: Vec<RevisionItem>,
    /// Revisions every `RevisionList` page holds ahead of its anchor, as a cache-served page holds
    /// revisions newer than the anchor.
    pub(super) newer: Vec<RevisionItem>,
    /// The start anchor of each `RevisionList` it answered.
    pub(super) revision_starts: Vec<Option<revision_list_request::Start>>,
    /// The resources of each `Unlock` the fake answered.
    pub(super) unlocked: Vec<Vec<Resource>>,
    /// The branch of each `BranchProtect` (`true`) and `BranchUnprotect` (`false`) it answered.
    pub(super) protected: Vec<(Vec<u8>, bool)>,
    /// Each `RepositoryCreate` request it answered.
    pub(super) created: Vec<RepositoryCreateRequest>,
    /// The id of each `RepositoryDelete` it answered.
    pub(super) deleted: Vec<Vec<u8>>,
    /// Repository names a `RepositoryCreate` answers `ALREADY_EXISTS` to.
    pub(super) taken: Vec<String>,
    /// `RepositoryCreate` answers `PERMISSION_DENIED`, as for a client without `create-repo`.
    pub(super) deny_create: bool,
    /// `BranchProtect` and `BranchUnprotect` answer `PERMISSION_DENIED`, as for a client without lorehub's
    /// global admin role.
    pub(super) deny_protect: bool,
    /// `BranchProtect` and `BranchUnprotect` answer `INVALID_ARGUMENT`, as for a repository id
    /// loreserver cannot read.
    pub(super) invalid_protect: bool,
    /// `Unlock` answers `NOT_FOUND`, as for a lock no longer held.
    pub(super) unlock_missing: bool,
    /// `Unlock` answers `PERMISSION_DENIED`, as for a client without lorehub's global admin role.
    pub(super) deny_unlock: bool,
    /// `Unlock` of a resource whose hash is listed answers that code.
    pub(super) unlock_answers: Vec<(Vec<u8>, tonic::Code)>,
    /// What `ServerInfo` answers.
    pub(super) info: ServerInfoResponse,
    /// The partition of each `Subscribe` that answered its headers.
    answered: Vec<Vec<u8>>,
    pub(super) seen: Vec<Seen>,
    /// The `repository` of each `Subscribe` body.
    pub(super) subscribed: Vec<Vec<u8>>,
    subscribers: Vec<Subscriber>,
    /// Set: as loreserver, `RepositoryCreate` and `RepositoryDelete` call this registry's
    /// `register` and `unregister` as this bridge client before they answer, and answer its refusal.
    pub(super) registry: Option<(Arc<crate::service::Service>, String)>,
    /// Set: runs before `registry` is called back, as a change landing between the op's check and
    /// loreserver's callback.
    pub(super) before_registry: Option<Arc<dyn Fn() + Send + Sync>>,
    /// Set: `RepositoryCreate` and `RepositoryDelete` answer this code before anything else.
    pub(super) repository_answer: Option<tonic::Code>,
    /// The repositories `RepositoryGet` knows by id; any other is `NOT_FOUND`.
    pub(super) repositories: Vec<WireRepository>,
    /// The blobs storage `Get` answers by hash ([`super::fake_storage`]).
    pub(super) blobs: HashMap<Vec<u8>, super::fake_storage::Blob>,
    /// Hashes storage `Get` answers this per-item code to.
    pub(super) item_errors: Vec<(Vec<u8>, tonic::Code)>,
    /// Hashes storage `Get` leaves unanswered.
    pub(super) unanswered: Vec<Vec<u8>>,
    /// Hashes storage `Get` answers first though no request asked for them.
    pub(super) unasked: Vec<Vec<u8>>,
    /// The number of answers after which storage `Get` breaks the stream with `UNAVAILABLE`.
    pub(super) break_after: Option<usize>,
    /// The address of each storage `Get` request, in arrival order.
    pub(super) got: Vec<lore_wire::lore::model::v1::Address>,
    /// What `RevisionDiff` answers for a pair of revisions ([`super::fake_diff`]).
    pub(super) diffs: HashMap<super::fake_diff::Pair, super::fake_diff::FakeDiff>,
    /// The pair of each `RevisionDiff`, in arrival order.
    pub(super) diffed: Vec<super::fake_diff::Pair>,
    /// The diff being answered ends without its trailers.
    pub(super) cut_diffs: bool,
}

#[derive(Clone, Default)]
pub(super) struct FakeLore {
    pub(super) state: Arc<Mutex<FakeState>>,
}

pub(super) fn wire_branch(id: &[u8], name: &str, head: &[u8]) -> BranchListResponse {
    BranchListResponse {
        branch: Some(WireBranch {
            id: Bytes::copy_from_slice(id),
            name: name.into(),
            latest: Bytes::copy_from_slice(head),
            ..Default::default()
        }),
    }
}

/// How many chain revisions one `RevisionList` page holds, as loreserver's.
pub(super) const PAGE_ITEMS: usize = 100;

/// A revision whose state is Lore's `StateData` with `parents`, and whose signature is that
/// state's `blake3`. `number` (its `revision_number`) makes otherwise equal states distinct.
///
/// Built from Lore's own layout, not the decoder's constants, so a wrong constant fails here
/// (`lore-revision/src/state.rs:1320-1364`): `#[repr(C)]` 320 bytes, `magic` 0xD37A208E at 0,
/// `format` at 4 (`LowerCaseHash` = 2), `revision_number` at 24, `parent: [Hash; 2]` at 32 and 64.
pub(super) fn revision_item(number: u64, parents: [[u8; 32]; 2]) -> RevisionItem {
    let mut state = vec![0u8; 320];
    state[0..4].copy_from_slice(&0xD37A208Eu32.to_le_bytes());
    state[4..8].copy_from_slice(&2u32.to_le_bytes());
    state[24..32].copy_from_slice(&number.to_le_bytes());
    state[32..64].copy_from_slice(&parents[0]);
    state[64..96].copy_from_slice(&parents[1]);
    signed(number, state)
}

/// A revision of `state`, signed with the state's `blake3`.
pub(super) fn signed(number: u64, state: Vec<u8>) -> RevisionItem {
    RevisionItem {
        number,
        signature: blake3::hash(&state).as_bytes().to_vec().into(),
        state: state.into(),
        ..Default::default()
    }
}

/// The `RevisionList` page anchored at `anchor`: `newer`, then `anchor` and its `parent[0]` chain.
fn revision_page(state: &FakeState, anchor: &[u8]) -> Option<Vec<RevisionItem>> {
    let find = |signature: &[u8]| state.revisions.iter().find(|item| item.signature == signature).cloned();
    let mut page = state.newer.clone();
    let mut next = find(anchor)?;
    for _ in 0..PAGE_ITEMS {
        let parent = next.state.get(32..64).map(<[u8]>::to_vec);
        page.push(next);
        match parent.and_then(|parent| find(&parent)) {
            Some(parent) => next = parent,
            None => break,
        }
    }
    Some(page)
}

pub(super) fn wire_lock(branch: &[u8], hash: &[u8], path: &str, owner: &str) -> WireLock {
    WireLock {
        resource: Some(Resource {
            branch: Bytes::copy_from_slice(branch),
            hash: Bytes::copy_from_slice(hash),
            description: path.into(),
        }),
        owner: owner.into(),
        locked_at: None,
    }
}

impl FakeLore {
    pub(super) fn seen(&self) -> Vec<Seen> {
        self.state.lock().unwrap().seen.clone()
    }

    /// Records a `BranchProtect` (`on`) or `BranchUnprotect` of `branch`, or refuses it under
    /// `deny_protect` or `invalid_protect`.
    fn protect(&self, branch: Vec<u8>, on: bool) -> Result<(), GrpcStatus> {
        let mut state = self.state.lock().unwrap();
        if state.deny_protect {
            return Err(GrpcStatus::permission_denied("the fake denies the admin role"));
        }
        if state.invalid_protect {
            return Err(GrpcStatus::invalid_argument("the fake cannot read the repository id"));
        }
        state.protected.push((branch, on));
        Ok(())
    }

    /// Sends `event` to every open subscription.
    pub(super) fn publish(&self, event: Event) {
        for (_, subscriber) in &self.state.lock().unwrap().subscribers {
            let _ = subscriber.send(Ok(event.clone()));
        }
    }

    /// Ends every open subscription with `UNAVAILABLE`.
    pub(super) fn fail_streams(&self) {
        for (_, subscriber) in self.state.lock().unwrap().subscribers.drain(..) {
            let _ = subscriber.send(Err(GrpcStatus::unavailable("the fake ends this stream")));
        }
    }

    /// The subscriptions of `repository` whose client still holds the stream.
    pub(super) fn open_streams(&self, repository: &[u8]) -> usize {
        let state = self.state.lock().unwrap();
        state
            .subscribers
            .iter()
            .filter(|(subscribed, sender)| subscribed == repository && !sender.is_closed())
            .count()
    }

    /// Records the call and refuses a bearer other than the accepted one.
    pub(super) fn check<M>(&self, method: &'static str, request: &Request<M>) -> Result<(), GrpcStatus> {
        if !self.record(method, request) {
            return Err(GrpcStatus::unauthenticated("the fake refuses this bearer"));
        }
        match self.state.lock().unwrap().refusal {
            Some((refused, code, words)) if refused == method => Err(GrpcStatus::new(code, words)),
            _ => Ok(()),
        }
    }

    /// Records the call; whether its bearer is the accepted one.
    fn record<M>(&self, method: &'static str, request: &Request<M>) -> bool {
        let metadata = request.metadata();
        let partition = metadata
            .get_bin(crate::client::PARTITION_KEY)
            .and_then(|v| v.to_bytes().ok())
            .map(|b| b.to_vec());
        let mut state = self.state.lock().unwrap();
        let answered = state
            .answered
            .iter()
            .filter(|answered| Some(*answered) == partition.as_ref())
            .count();
        let seen = Seen {
            method,
            scheme: request.extensions().get::<RequestScheme>().and_then(|s| s.0.clone()),
            partition,
            bearer: metadata
                .get("authorization")
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned),
            timeout: metadata
                .get("grpc-timeout")
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned),
            answered,
        };
        let accepted = match &state.accept {
            Some(token) => seen.bearer.as_deref() == Some(format!("Bearer {token}").as_str()),
            None => true,
        };
        state.seen.push(seen);
        accepted
    }

    /// The services under their `/<package>.<Service>/` paths.
    pub(super) fn router(&self) -> axum::Router {
        use lore_wire::lore::notification::notification_service_server::SERVICE_NAME as NOTIFICATION;
        use lore_wire::lore::repository::v1::repository_service_server::SERVICE_NAME as REPOSITORY;
        use lore_wire::lore::revision::v1::revision_service_server::SERVICE_NAME as REVISION;
        use lore_wire::lore::storage::v1::storage_service_server::{StorageServiceServer, SERVICE_NAME as STORAGE};
        use lore_wire::urc::lock::lock_service_server::SERVICE_NAME as LOCK;
        use lore_wire::urc::rpc::admin_service_server::SERVICE_NAME as ADMIN;
        use lore_wire::urc::rpc_legacy::revision_service_server::SERVICE_NAME as LEGACY_REVISION;
        axum::Router::new()
            .route_service(
                &format!("/{REVISION}/{{*method}}"),
                RevisionServiceServer::new(self.clone()),
            )
            .route_service(&format!("/{LOCK}/{{*method}}"), LockServiceServer::new(self.clone()))
            .route_service(
                &format!("/{NOTIFICATION}/{{*method}}"),
                NotificationServiceServer::new(self.clone()),
            )
            .route_service(
                &format!("/{REPOSITORY}/{{*method}}"),
                RepositoryServiceServer::new(self.clone()),
            )
            .route_service(&format!("/{ADMIN}/{{*method}}"), AdminServiceServer::new(self.clone()))
            .route_service(
                &format!("/{LEGACY_REVISION}/{{*method}}"),
                LegacyRevisionServiceServer::new(self.clone()),
            )
            .route_service(
                &format!("/{STORAGE}/{{*method}}"),
                StorageServiceServer::new(self.clone()),
            )
            .merge(super::fake_diff::router(self))
    }

    /// Serves the fake on a loopback port, over TLS when `tls` is set.
    pub(super) async fn serve(&self, tls: Option<Arc<rustls::ServerConfig>>) -> SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let router = self.router();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let router = router.clone();
                let tls = tls.clone();
                tokio::spawn(async move {
                    let svc = hyper::service::service_fn(move |mut req: hyper::Request<hyper::body::Incoming>| {
                        let scheme = RequestScheme(req.uri().scheme_str().map(str::to_owned));
                        req.extensions_mut().insert(scheme);
                        let mut router = router.clone();
                        async move { router.call(req).await }
                    });
                    let http2 = hyper::server::conn::http2::Builder::new(TokioExecutor::new());
                    match tls {
                        Some(config) => {
                            if let Ok(stream) = tokio_rustls::TlsAcceptor::from(config).accept(stream).await {
                                let _ = http2.serve_connection(TokioIo::new(stream), svc).await;
                            }
                        }
                        None => {
                            let _ = http2.serve_connection(TokioIo::new(stream), svc).await;
                        }
                    }
                });
            }
        });
        addr
    }
}

#[tonic::async_trait]
impl RevisionService for FakeLore {
    async fn branch_create(&self, _: Request<BranchCreateRequest>) -> Answer<BranchCreateResponse> {
        Err(GrpcStatus::unimplemented("fake"))
    }

    async fn branch_delete(&self, request: Request<BranchDeleteRequest>) -> Answer<BranchDeleteResponse> {
        self.check("BranchDelete", &request)?;
        let id = request.into_inner().id;
        let mut state = self.state.lock().unwrap();
        let (pushed, lose) = (state.push_before_delete.take(), state.lose_delete);
        let Some(branch) = state
            .branches
            .iter_mut()
            .filter_map(|listed| listed.branch.as_mut())
            .find(|branch| branch.id == id)
        else {
            return Err(GrpcStatus::not_found("the fake knows no such branch"));
        };
        if let Some(head) = pushed {
            branch.latest = head.into();
        }
        branch.deleted = true;
        if lose {
            return Err(GrpcStatus::unavailable("the fake loses this answer"));
        }
        Ok(Response::new(BranchDeleteResponse {
            branch: Some(branch.clone()),
        }))
    }

    async fn branch_get(&self, request: Request<BranchGetRequest>) -> Answer<BranchGetResponse> {
        self.check("BranchGet", &request)?;
        let Some(branch_get_request::Query::Id(id)) = request.into_inner().query else {
            return Err(GrpcStatus::invalid_argument("the fake looks branches up by id"));
        };
        let state = self.state.lock().unwrap();
        match state
            .branches
            .iter()
            .filter_map(|listed| listed.branch.clone())
            .find(|branch| branch.id == id)
        {
            Some(branch) => Ok(Response::new(BranchGetResponse { branch: Some(branch) })),
            None => Err(GrpcStatus::not_found("the fake knows no such branch")),
        }
    }

    type BranchListStream = Boxed<BranchListResponse>;

    async fn branch_list(&self, request: Request<BranchListRequest>) -> Answer<Self::BranchListStream> {
        self.check("BranchList", &request)?;
        let include_deleted = request.get_ref().include_deleted;
        let (stall, hold) = {
            let mut state = self.state.lock().unwrap();
            if state.fail_branch_list > 0 {
                state.fail_branch_list -= 1;
                return Err(GrpcStatus::unavailable("the fake fails this BranchList"));
            }
            (state.stall, state.hold_branch_list.take())
        };
        if let Some((entered, release)) = hold {
            entered.notify_one();
            release.notified().await;
        }
        let mut branches = self.state.lock().unwrap().branches.clone();
        branches.retain(|listed| include_deleted || listed.branch.as_ref().is_none_or(|branch| !branch.deleted));
        if stall {
            std::future::pending::<()>().await;
        }
        Ok(Response::new(Box::pin(futures::stream::iter(
            branches.into_iter().map(Ok),
        ))))
    }

    async fn branch_push(&self, _: Request<BranchPushRequest>) -> Answer<BranchPushResponse> {
        Err(GrpcStatus::unimplemented("fake"))
    }

    async fn branch_metadata_get(&self, _: Request<BranchMetadataGetRequest>) -> Answer<BranchMetadataGetResponse> {
        Err(GrpcStatus::unimplemented("fake"))
    }

    async fn branch_metadata_set(&self, _: Request<BranchMetadataSetRequest>) -> Answer<BranchMetadataSetResponse> {
        Err(GrpcStatus::unimplemented("fake"))
    }

    async fn revision_list(&self, request: Request<RevisionListRequest>) -> Answer<RevisionListResponse> {
        self.check("RevisionList", &request)?;
        let mut state = self.state.lock().unwrap();
        let start = request.into_inner().start;
        state.revision_starts.push(start.clone());
        let Some(revision_list_request::Start::Signature(anchor)) = start else {
            return Err(GrpcStatus::invalid_argument("the fake anchors pages at a signature"));
        };
        match revision_page(&state, &anchor) {
            Some(items) => Ok(Response::new(RevisionListResponse {
                items,
                ..Default::default()
            })),
            None => Err(GrpcStatus::not_found("the fake knows no such revision")),
        }
    }
}

#[tonic::async_trait]
impl LockService for FakeLore {
    async fn lock(&self, _: Request<LockRequest>) -> Answer<LockResponse> {
        Err(GrpcStatus::unimplemented("fake"))
    }

    async fn query(&self, request: Request<QueryRequest>) -> Answer<QueryResponse> {
        self.check("Query", &request)?;
        let branch = request.into_inner().branch;
        let mut result = self.state.lock().unwrap().locks.clone();
        if let Some(branch) = branch {
            result.retain(|lock| lock.resource.as_ref().is_some_and(|resource| resource.branch == branch));
        }
        Ok(Response::new(QueryResponse { result }))
    }

    async fn status(&self, _: Request<StatusRequest>) -> Answer<StatusResponse> {
        Err(GrpcStatus::unimplemented("fake"))
    }

    async fn unlock(&self, request: Request<UnlockRequest>) -> Answer<UnlockResponse> {
        self.check("Unlock", &request)?;
        let resources = request.into_inner().resources;
        let mut state = self.state.lock().unwrap();
        if state.deny_unlock {
            return Err(GrpcStatus::permission_denied("the fake denies the admin role"));
        }
        if state.unlock_missing {
            return Err(GrpcStatus::not_found("the fake holds no such lock"));
        }
        let answer = state
            .unlock_answers
            .iter()
            .find(|(hash, _)| resources.iter().any(|r| r.hash[..] == hash[..]));
        if let Some((_, code)) = answer {
            return Err(GrpcStatus::new(*code, "the fake answers this lock so"));
        }
        state.unlocked.push(resources.clone());
        Ok(Response::new(UnlockResponse { resources }))
    }

    async fn admin_lock(&self, _: Request<AdminLockRequest>) -> Answer<AdminLockResponse> {
        Err(GrpcStatus::unimplemented("fake"))
    }
}

#[tonic::async_trait]
impl NotificationService for FakeLore {
    type SubscribeStream = Boxed<Event>;

    async fn subscribe(&self, request: Request<SubscribeRequest>) -> Answer<Self::SubscribeStream> {
        self.check("Subscribe", &request)?;
        let (stall, hold) = {
            let state = self.state.lock().unwrap();
            (state.stall_subscribe, state.hold_subscribe.clone())
        };
        if stall {
            std::future::pending::<()>().await;
        }
        if let Some(hold) = hold {
            hold.notified().await;
        }
        let partition = request
            .metadata()
            .get_bin(crate::client::PARTITION_KEY)
            .and_then(|v| v.to_bytes().ok());
        let (sender, receiver) = mpsc::unbounded_channel();
        {
            let mut state = self.state.lock().unwrap();
            let repository = request.into_inner().repository.to_vec();
            state.subscribed.push(repository.clone());
            state.subscribers.push((repository, sender));
            if let Some(partition) = partition {
                state.answered.push(partition.to_vec());
            }
        }
        let stream = futures::stream::unfold(receiver, |mut receiver| async move {
            receiver.recv().await.map(|event| (event, receiver))
        });
        Ok(Response::new(Box::pin(stream)))
    }

    async fn publish(&self, _: Request<PublishRequest>) -> Answer<()> {
        Err(GrpcStatus::unimplemented("fake"))
    }
}

#[tonic::async_trait]
impl RepositoryService for FakeLore {
    async fn repository_create(&self, request: Request<RepositoryCreateRequest>) -> Answer<RepositoryCreateResponse> {
        self.check("RepositoryCreate", &request)?;
        let request = request.into_inner();
        let (registry, before) = {
            let mut state = self.state.lock().unwrap();
            if let Some(code) = state.repository_answer {
                return Err(GrpcStatus::new(code, "the fake answers this create so"));
            }
            if state.deny_create {
                return Err(GrpcStatus::permission_denied("the fake denies create-repo"));
            }
            if state.taken.contains(&request.name) {
                return Err(GrpcStatus::already_exists("the fake holds a repository of that name"));
            }
            state.created.push(request.clone());
            (state.registry.clone(), state.before_registry.clone())
        };
        if let Some((registry, bridge)) = registry {
            if let Some(before) = before {
                before();
            }
            registry
                .register(client(&bridge), request.id.to_vec(), request.name)
                .await
                .map_err(crate::grpc::status)?;
        }
        Ok(Response::new(RepositoryCreateResponse { repository: None }))
    }

    async fn repository_delete(&self, request: Request<RepositoryDeleteRequest>) -> Answer<RepositoryDeleteResponse> {
        self.check("RepositoryDelete", &request)?;
        let id = request.into_inner().id.to_vec();
        let (registry, before) = {
            let mut state = self.state.lock().unwrap();
            if let Some(code) = state.repository_answer {
                return Err(GrpcStatus::new(code, "the fake answers this delete so"));
            }
            state.deleted.push(id.clone());
            (state.registry.clone(), state.before_registry.clone())
        };
        if let Some((registry, bridge)) = registry {
            if let Some(before) = before {
                before();
            }
            registry
                .unregister(client(&bridge), id)
                .await
                .map_err(crate::grpc::status)?;
        }
        Ok(Response::new(RepositoryDeleteResponse { repository: None }))
    }

    async fn repository_get(&self, request: Request<RepositoryGetRequest>) -> Answer<RepositoryGetResponse> {
        self.check("RepositoryGet", &request)?;
        let Some(repository_get_request::Query::Id(id)) = request.into_inner().query else {
            return Err(GrpcStatus::invalid_argument("the fake looks repositories up by id"));
        };
        let state = self.state.lock().unwrap();
        match state.repositories.iter().find(|repository| repository.id == id) {
            Some(repository) => Ok(Response::new(RepositoryGetResponse {
                repository: Some(repository.clone()),
            })),
            None => Err(GrpcStatus::not_found("the fake knows no such repository")),
        }
    }

    type RepositoryListStream = Boxed<RepositoryListResponse>;

    async fn repository_list(&self, _: Request<RepositoryListRequest>) -> Answer<Self::RepositoryListStream> {
        Err(GrpcStatus::unimplemented("fake"))
    }

    async fn repository_metadata_get(
        &self,
        _: Request<RepositoryMetadataGetRequest>,
    ) -> Answer<RepositoryMetadataGetResponse> {
        Err(GrpcStatus::unimplemented("fake"))
    }

    async fn repository_metadata_set(
        &self,
        _: Request<RepositoryMetadataSetRequest>,
    ) -> Answer<RepositoryMetadataSetResponse> {
        Err(GrpcStatus::unimplemented("fake"))
    }

    async fn repository_rename(&self, _: Request<RepositoryRenameRequest>) -> Answer<RepositoryRenameResponse> {
        Err(GrpcStatus::unimplemented("fake"))
    }

    async fn scope_create(&self, _: Request<ScopeCreateRequest>) -> Answer<ScopeCreateResponse> {
        Err(GrpcStatus::unimplemented("fake"))
    }

    async fn scope_get(&self, _: Request<ScopeGetRequest>) -> Answer<ScopeGetResponse> {
        Err(GrpcStatus::unimplemented("fake"))
    }

    async fn scope_rename(&self, _: Request<ScopeRenameRequest>) -> Answer<ScopeRenameResponse> {
        Err(GrpcStatus::unimplemented("fake"))
    }

    async fn scope_archive(&self, _: Request<ScopeArchiveRequest>) -> Answer<ScopeArchiveResponse> {
        Err(GrpcStatus::unimplemented("fake"))
    }
}

#[tonic::async_trait]
impl AdminService for FakeLore {
    /// Answers any bearer or none: loreserver's `ServerInfo` needs no token.
    async fn server_info(&self, request: Request<ServerInfoRequest>) -> Answer<ServerInfoResponse> {
        self.record("ServerInfo", &request);
        Ok(Response::new(self.state.lock().unwrap().info.clone()))
    }

    async fn obliterate(&self, _: Request<legacy::ObliterateRequest>) -> Answer<legacy::ObliterateResponse> {
        Err(GrpcStatus::unimplemented("fake"))
    }
}

#[tonic::async_trait]
impl LegacyRevisionService for FakeLore {
    async fn branch_protect(
        &self,
        request: Request<legacy::BranchProtectRequest>,
    ) -> Answer<legacy::BranchProtectResponse> {
        self.check("BranchProtect", &request)?;
        self.protect(request.into_inner().branch.to_vec(), true)?;
        Ok(Response::new(legacy::BranchProtectResponse {}))
    }

    async fn branch_unprotect(
        &self,
        request: Request<legacy::BranchUnprotectRequest>,
    ) -> Answer<legacy::BranchUnprotectResponse> {
        self.check("BranchUnprotect", &request)?;
        self.protect(request.into_inner().branch.to_vec(), false)?;
        Ok(Response::new(legacy::BranchUnprotectResponse {}))
    }

    async fn branch_create(&self, _: Request<legacy::BranchCreateRequest>) -> Answer<legacy::BranchCreateResponse> {
        Err(GrpcStatus::unimplemented("fake"))
    }

    async fn branch_delete(&self, _: Request<legacy::BranchDeleteRequest>) -> Answer<legacy::BranchDeleteResponse> {
        Err(GrpcStatus::unimplemented("fake"))
    }

    async fn branch_query(&self, _: Request<legacy::BranchQueryRequest>) -> Answer<legacy::BranchQueryResponse> {
        Err(GrpcStatus::unimplemented("fake"))
    }

    async fn branch_get(&self, _: Request<legacy::BranchGetRequest>) -> Answer<legacy::BranchGetResponse> {
        Err(GrpcStatus::unimplemented("fake"))
    }

    async fn branch_list(&self, _: Request<legacy::BranchListRequest>) -> Answer<legacy::BranchListResponse> {
        Err(GrpcStatus::unimplemented("fake"))
    }

    async fn branch_push(&self, _: Request<legacy::BranchPushRequest>) -> Answer<legacy::BranchPushResponse> {
        Err(GrpcStatus::unimplemented("fake"))
    }

    async fn branch_diff(&self, _: Request<legacy::BranchDiffRequest>) -> Answer<legacy::BranchDiffResponse> {
        Err(GrpcStatus::unimplemented("fake"))
    }

    async fn branch_revision_list(
        &self,
        _: Request<legacy::BranchRevisionListRequest>,
    ) -> Answer<legacy::BranchRevisionListResponse> {
        Err(GrpcStatus::unimplemented("fake"))
    }

    async fn branch_metadata_get(
        &self,
        _: Request<legacy::BranchMetadataGetRequest>,
    ) -> Answer<legacy::BranchMetadataGetResponse> {
        Err(GrpcStatus::unimplemented("fake"))
    }

    async fn branch_metadata_set(
        &self,
        _: Request<legacy::BranchMetadataSetRequest>,
    ) -> Answer<legacy::BranchMetadataSetResponse> {
        Err(GrpcStatus::unimplemented("fake"))
    }

    async fn revision_describe(
        &self,
        _: Request<legacy::RevisionDescribeRequest>,
    ) -> Answer<legacy::RevisionDescribeResponse> {
        Err(GrpcStatus::unimplemented("fake"))
    }

    async fn revision_diff(&self, _: Request<legacy::RevisionDiffRequest>) -> Answer<legacy::RevisionDiffResponse> {
        Err(GrpcStatus::unimplemented("fake"))
    }

    async fn revision_state_history(
        &self,
        _: Request<legacy::RevisionStateHistoryRequest>,
    ) -> Answer<legacy::RevisionStateHistoryResponse> {
        Err(GrpcStatus::unimplemented("fake"))
    }

    async fn revision_tree(&self, _: Request<legacy::RevisionTreeRequest>) -> Answer<legacy::RevisionTreeResponse> {
        Err(GrpcStatus::unimplemented("fake"))
    }

    async fn revision_list(&self, _: Request<legacy::RevisionListRequest>) -> Answer<legacy::RevisionListResponse> {
        Err(GrpcStatus::unimplemented("fake"))
    }
}

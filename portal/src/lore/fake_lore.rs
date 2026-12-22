//! A fake loreserver in-process: lore-wire's own server traits behind a loopback HTTP/2 listener
//! (over TLS when given a server config). It records each call's method, partition and bearer,
//! answers from its state, and can refuse every call with one status or take every call and
//! never answer. Its `Get` answers from a blob map or a canned answer per hash, in a scripted
//! order when given one. Its `BranchRevisionList` walks a revision graph the way loreserver's
//! `list_revisions` does. Its `ContentDiff` answers a canned header per `to` address. Its
//! `LockService` keeps a lock list: `Lock` adds, `Query` filters exactly, `Unlock` removes.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures::{Stream, StreamExt as _};
use hyper_util::rt::{TokioExecutor, TokioIo};
use lore_wire::lore::model::v1::{Address, Branch, Fragment, ItemStatus, Repository, RevisionIdentifier};
use lore_wire::lore::repository::v1 as repo;
use lore_wire::lore::repository::v1::repository_service_server::{RepositoryService, RepositoryServiceServer};
use lore_wire::lore::revision::v1 as rev;
use lore_wire::lore::revision::v1::branch_get_request::Query;
use lore_wire::lore::revision::v1::revision_service_server::{RevisionService, RevisionServiceServer};
use lore_wire::lore::storage::v1 as store;
use lore_wire::lore::storage::v1::storage_service_server::{StorageService, StorageServiceServer};
use lore_wire::lore::thin_client::v1 as thin;
use lore_wire::lore::thin_client::v1::revision_diff_response::Payload as DiffPayload;
use lore_wire::lore::thin_client::v1::thin_client_service_server::{ThinClientService, ThinClientServiceServer};
use lore_wire::urc::lock;
use lore_wire::urc::lock::lock_service_server::{LockService, LockServiceServer};
use lore_wire::urc::model as urc;
use lore_wire::urc::rpc_legacy::revision_service_server::{
    RevisionService as LegacyRevisionService, RevisionServiceServer as LegacyRevisionServiceServer,
};
use tokio::net::TcpListener;
use tonic::codegen::tokio_stream::wrappers::UnboundedReceiverStream;
use tonic::codegen::{Bytes, Service as _};
use tonic::{Code, Request, Response, Status, Streaming};

use super::PARTITION_KEY;

type Answer<T> = Result<Response<T>, Status>;
type Boxed<T> = Pin<Box<dyn Stream<Item = Result<T, Status>> + Send>>;

/// One call as the fake took it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Seen {
    pub(crate) method: &'static str,
    pub(crate) partition: Option<Vec<u8>>,
    pub(crate) bearer: Option<String>,
    /// The lock resources the call carried (`Lock`, `Unlock`); empty for any other call.
    pub(crate) resources: Vec<lock::Resource>,
}

/// What the fake answers.
#[derive(Default)]
pub(crate) struct State {
    /// The signed-in user's repositories: `RepositoryGet` answers them.
    pub(crate) repositories: Vec<Repository>,
    /// The public repositories: `RepositoryGet` answers them too, and the fake gateway's
    /// `lorehub.publicList` lists them.
    pub(crate) public: Vec<Repository>,
    pub(crate) branches: Vec<Branch>,
    pub(crate) tree: Vec<thin::RevisionTreeResponse>,
    /// `RevisionTree`'s stream for a request whose path prefix is a key here (the root is `""`), in
    /// place of `tree`.
    pub(crate) levels: HashMap<String, Vec<thin::RevisionTreeResponse>>,
    /// The levels, keyed like `levels`, of a revision pushed once the first `RevisionTree` call was
    /// answered: a later request naming the branch tip (number 0) walks these, as loreserver resolves
    /// a tip anew for each request; one naming a signature walks `levels`.
    pub(crate) pushed: Option<HashMap<String, Vec<thin::RevisionTreeResponse>>>,
    /// The `RevisionTree` requests, in order.
    pub(crate) trees: Vec<thin::RevisionTreeRequest>,
    /// `Get`'s blobs by hash; an address not here is answered with an in-band `NOT_FOUND`.
    pub(crate) blobs: HashMap<Vec<u8>, (Fragment, Vec<u8>)>,
    /// `Get` answers a hash here with this answer as is, in place of the blob map's.
    pub(crate) answers: HashMap<Vec<u8>, store::GetResponse>,
    /// `Get` answers these hashes in this order, each held until it and those before it were asked
    /// for; any other hash is answered at once.
    pub(crate) order: Vec<Vec<u8>>,
    /// `Get` sends each answer only once a permit is added here; the requests are recorded meanwhile.
    pub(crate) held_gets: Option<Arc<tokio::sync::Semaphore>>,
    /// Every `Get` stream ends after this many answers, with this code or, without one, cleanly.
    pub(crate) cut_gets: Option<(usize, Option<Code>)>,
    /// The connection each `Get` call came on, in order.
    pub(crate) get_connections: Vec<usize>,
    /// How many `Get` streams are open.
    pub(crate) open_gets: usize,
    /// The hashes `Get` was asked for, in the order they arrived.
    pub(crate) gets: Vec<Vec<u8>>,
    /// `RevisionInfo`'s answer to a signature here, as loreserver keeps each revision.
    pub(crate) revisions: HashMap<Vec<u8>, thin::Revision>,
    /// `RevisionInfo`'s answer to any other query; none is `NOT_FOUND`.
    pub(crate) revision: Option<thin::Revision>,
    /// Every `RevisionInfo` call for a signature here is answered after its wait.
    pub(crate) late_revisions: HashMap<Vec<u8>, Duration>,
    /// `RevisionDiff`'s stream for a pair of revisions not in `diffs`. A stream that does not start with a header is
    /// sent after one, as loreserver sends every stream: `to` ahead of `from`, with no base unless the stream has a
    /// conflict, which loreserver sends only with one ([`THREE_WAY_BASE`]). Asked from that base, a pair not in
    /// `diffs` answers the changes and the source's half of each conflict.
    pub(crate) diff: Vec<thin::RevisionDiffResponse>,
    /// `RevisionDiff`'s stream by the signatures it is asked from and to.
    pub(crate) diffs: HashMap<(Vec<u8>, Vec<u8>), Vec<thin::RevisionDiffResponse>>,
    /// The signatures each `RevisionDiff` call was asked from and to, in order.
    pub(crate) diff_requests: Vec<(Vec<u8>, Vec<u8>)>,
    /// Every `RevisionDiff` call from the revision with this signature answers this code instead.
    pub(crate) refuse_diff_from: Option<(Vec<u8>, Code)>,
    /// Every `RevisionDiff` call from the revision with this signature is answered after this wait.
    pub(crate) late_diff: Option<(Vec<u8>, Duration)>,
    /// The revision graph `BranchRevisionList` walks, by signature; the branches' tips and fork
    /// points come from `branches`.
    pub(crate) graph: HashMap<Vec<u8>, urc::Revision>,
    /// The `BranchRevisionList` requests, in order.
    pub(crate) histories: Vec<urc::BranchRevisionListRequest>,
    /// Every call answers this code instead.
    pub(crate) refuse: Option<Code>,
    /// Every call of this one method answers this code instead.
    pub(crate) refuse_method: Option<(&'static str, Code)>,
    /// Every call is taken and never answered.
    pub(crate) stall: bool,
    /// Every `RevisionTree` stream sends `tree` and then never ends, silent.
    pub(crate) endless_tree: bool,
    /// Every `RevisionTree` call is answered after the first wait, and its stream sends `tree` after
    /// the second.
    pub(crate) late_tree: Option<(Duration, Duration)>,
    /// Every `BranchRevisionList` call that walks the branch with this id, or from the revision with this signature, is
    /// answered after this wait.
    pub(crate) late_history: Option<(Vec<u8>, Duration)>,
    /// `ContentDiff`'s header for a request whose `address_to` has a hash here; any other request is `NOT_FOUND`.
    pub(crate) content_diffs: HashMap<Vec<u8>, thin::ContentDiffHeader>,
    /// The `ContentDiff` requests, in order.
    pub(crate) content_diff_requests: Vec<thin::ContentDiffRequest>,
    /// Every `ContentDiff` call is answered after this wait.
    pub(crate) late_content_diff: Option<Duration>,
    /// The stream of a `RevisionTree` with no depth, a language scan's: these requests are in `scans`, not in
    /// `trees` or `seen`.
    pub(crate) whole: Vec<thin::RevisionTreeResponse>,
    /// The requests with no depth, in order.
    pub(crate) scans: Vec<thin::RevisionTreeRequest>,
    /// Every such call is answered after this wait.
    pub(crate) late_whole: Option<Duration>,
    /// Every such call is answered only once a permit is added here.
    pub(crate) held_whole: Option<Arc<tokio::sync::Semaphore>>,
    /// Every such call answers this code instead.
    pub(crate) refuse_whole: Option<Code>,
    /// The indexes in `trees` of the endless `RevisionTree` streams that have sent all of `tree`.
    pub(crate) drained: Vec<usize>,
    /// The locks loreserver holds: `Lock` adds one per resource, owned by `lock_owner`; `Unlock`
    /// removes those whose resource it names.
    pub(crate) locks: Vec<lock::Lock>,
    /// The owner `Lock` records, as loreserver records the caller's user id.
    pub(crate) lock_owner: String,
    /// Every `Query` call is answered after this wait.
    pub(crate) late_query: Option<Duration>,
    /// The `Query` requests, in order.
    pub(crate) lock_queries: Vec<lock::QueryRequest>,
    pub(crate) seen: Vec<Seen>,
    /// The one method (`BranchGet` or `RevisionInfo`) that answers with its message left out.
    pub(crate) hollow: Option<&'static str>,
}

#[derive(Clone, Default)]
pub(crate) struct FakeLore {
    pub(crate) state: Arc<Mutex<State>>,
}

impl FakeLore {
    pub(crate) fn seen(&self) -> Vec<Seen> {
        self.state.lock().unwrap().seen.clone()
    }

    /// Records the call, then stalls or refuses it when the state says so.
    async fn take<T>(&self, method: &'static str, request: &Request<T>) -> Result<(), Status> {
        self.take_holding(method, request, Vec::new()).await
    }

    /// [`FakeLore::take`] of a call that carries lock `resources`.
    async fn take_holding<T>(
        &self,
        method: &'static str,
        request: &Request<T>,
        resources: Vec<lock::Resource>,
    ) -> Result<(), Status> {
        let metadata = request.metadata();
        let seen = Seen {
            method,
            partition: metadata
                .get_bin(PARTITION_KEY)
                .and_then(|v| v.to_bytes().ok())
                .map(|b| b.to_vec()),
            bearer: metadata
                .get("authorization")
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned),
            resources,
        };
        let (stall, refuse) = {
            let mut state = self.state.lock().unwrap();
            state.seen.push(seen);
            let method_refused = state
                .refuse_method
                .and_then(|(refused, code)| (refused == method).then_some(code));
            (state.stall, state.refuse.or(method_refused))
        };
        if stall {
            std::future::pending::<()>().await;
        }
        match refuse {
            Some(code) => Err(Status::new(code, "refused by the fake")),
            None => Ok(()),
        }
    }

    /// The answer to one `Get` of `address`, recorded.
    fn get_one(&self, address: Address) -> store::GetResponse {
        let mut state = self.state.lock().unwrap();
        state.gets.push(address.hash.to_vec());
        if let Some(answer) = state.answers.get(address.hash.as_ref()) {
            return answer.clone();
        }
        match state.blobs.get(address.hash.as_ref()) {
            Some((fragment, payload)) => store::GetResponse {
                address: Some(address),
                fragment: Some(*fragment),
                payload: Bytes::copy_from_slice(payload),
                status: None,
            },
            None => store::GetResponse {
                address: Some(address),
                status: Some(ItemStatus {
                    code: Code::NotFound as u32,
                    message: "no such blob".to_string(),
                }),
                ..Default::default()
            },
        }
    }

    /// Serves the fake on a loopback port, over TLS when `tls` is set.
    pub(crate) async fn serve(&self, tls: Option<Arc<rustls::ServerConfig>>) -> SocketAddr {
        use lore_wire::lore::repository::v1::repository_service_server::SERVICE_NAME as REPOSITORY;
        use lore_wire::lore::revision::v1::revision_service_server::SERVICE_NAME as REVISION;
        use lore_wire::lore::storage::v1::storage_service_server::SERVICE_NAME as STORAGE;
        use lore_wire::lore::thin_client::v1::thin_client_service_server::SERVICE_NAME as THIN_CLIENT;
        use lore_wire::urc::lock::lock_service_server::SERVICE_NAME as LOCK;
        use lore_wire::urc::rpc_legacy::revision_service_server::SERVICE_NAME as LEGACY_REVISION;
        let router = axum::Router::new()
            .route_service(
                &format!("/{REPOSITORY}/{{*method}}"),
                RepositoryServiceServer::new(self.clone()),
            )
            .route_service(
                &format!("/{REVISION}/{{*method}}"),
                RevisionServiceServer::new(self.clone()),
            )
            .route_service(
                &format!("/{THIN_CLIENT}/{{*method}}"),
                ThinClientServiceServer::new(self.clone()),
            )
            .route_service(
                &format!("/{STORAGE}/{{*method}}"),
                StorageServiceServer::new(self.clone()),
            )
            .route_service(
                &format!("/{LEGACY_REVISION}/{{*method}}"),
                LegacyRevisionServiceServer::new(self.clone()),
            )
            .route_service(&format!("/{LOCK}/{{*method}}"), LockServiceServer::new(self.clone()));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let mut accepted = 0;
            while let Ok((stream, _)) = listener.accept().await {
                accepted += 1;
                let connection = Connection(accepted);
                let router = router.clone();
                let tls = tls.clone();
                tokio::spawn(async move {
                    let svc = hyper::service::service_fn(move |mut request: hyper::Request<hyper::body::Incoming>| {
                        request.extensions_mut().insert(connection);
                        let mut router = router.clone();
                        async move { router.call(request).await }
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

/// Which connection a request came on, counted from 1.
#[derive(Clone, Copy)]
struct Connection(usize);

/// Counts a `Get` stream as open until loreserver would drop it.
struct OpenGet(FakeLore);

impl OpenGet {
    fn new(fake: &FakeLore) -> OpenGet {
        fake.state.lock().unwrap().open_gets += 1;
        OpenGet(fake.clone())
    }
}

impl Drop for OpenGet {
    fn drop(&mut self) {
        self.0.state.lock().unwrap().open_gets -= 1;
    }
}

/// A fragment list: each reference's hash and absolute content offset, as Lore lays them out.
pub(crate) fn list(references: &[([u8; 32], u64)]) -> Vec<u8> {
    let mut payload = Vec::new();
    for (hash, offset) in references {
        payload.extend_from_slice(hash);
        payload.extend_from_slice(&offset.to_le_bytes());
    }
    payload
}

/// Stores a blob under `hash` whose payload decodes to `size` bytes of content.
pub(crate) fn put(fake: &FakeLore, hash: [u8; 32], flags: u32, payload: Vec<u8>, size: u64) {
    let fragment = Fragment {
        flags,
        size_payload: payload.len() as u32,
        size_content: size,
    };
    fake.state
        .lock()
        .unwrap()
        .blobs
        .insert(hash.to_vec(), (fragment, payload));
}

fn stream<T: Send + 'static>(items: Vec<T>) -> Boxed<T> {
    Box::pin(futures::stream::iter(items.into_iter().map(Ok)))
}

fn unimplemented<T>() -> Answer<T> {
    Err(Status::unimplemented("not in the fake"))
}

#[tonic::async_trait]
impl RepositoryService for FakeLore {
    type RepositoryListStream = Boxed<repo::RepositoryListResponse>;

    async fn repository_list(&self, _: Request<repo::RepositoryListRequest>) -> Answer<Self::RepositoryListStream> {
        unimplemented()
    }

    async fn repository_create(
        &self,
        _: Request<repo::RepositoryCreateRequest>,
    ) -> Answer<repo::RepositoryCreateResponse> {
        unimplemented()
    }

    async fn repository_delete(
        &self,
        _: Request<repo::RepositoryDeleteRequest>,
    ) -> Answer<repo::RepositoryDeleteResponse> {
        unimplemented()
    }

    async fn repository_rename(
        &self,
        _: Request<repo::RepositoryRenameRequest>,
    ) -> Answer<repo::RepositoryRenameResponse> {
        unimplemented()
    }

    async fn repository_get(
        &self,
        request: Request<repo::RepositoryGetRequest>,
    ) -> Answer<repo::RepositoryGetResponse> {
        self.take("RepositoryGet", &request).await?;
        let Some(repo::repository_get_request::Query::Id(id)) = request.into_inner().query else {
            return unimplemented();
        };
        let state = self.state.lock().unwrap();
        let found = state
            .repositories
            .iter()
            .chain(&state.public)
            .find(|r| r.id == id)
            .cloned();
        match found {
            Some(repository) => Ok(Response::new(repo::RepositoryGetResponse {
                repository: Some(repository),
            })),
            None => Err(Status::not_found("no such repository")),
        }
    }

    async fn repository_metadata_get(
        &self,
        _: Request<repo::RepositoryMetadataGetRequest>,
    ) -> Answer<repo::RepositoryMetadataGetResponse> {
        unimplemented()
    }

    async fn repository_metadata_set(
        &self,
        _: Request<repo::RepositoryMetadataSetRequest>,
    ) -> Answer<repo::RepositoryMetadataSetResponse> {
        unimplemented()
    }

    async fn scope_create(&self, _: Request<repo::ScopeCreateRequest>) -> Answer<repo::ScopeCreateResponse> {
        unimplemented()
    }

    async fn scope_get(&self, _: Request<repo::ScopeGetRequest>) -> Answer<repo::ScopeGetResponse> {
        unimplemented()
    }

    async fn scope_rename(&self, _: Request<repo::ScopeRenameRequest>) -> Answer<repo::ScopeRenameResponse> {
        unimplemented()
    }

    async fn scope_archive(&self, _: Request<repo::ScopeArchiveRequest>) -> Answer<repo::ScopeArchiveResponse> {
        unimplemented()
    }
}

#[tonic::async_trait]
impl RevisionService for FakeLore {
    type BranchListStream = Boxed<rev::BranchListResponse>;

    async fn branch_list(&self, request: Request<rev::BranchListRequest>) -> Answer<Self::BranchListStream> {
        self.take("BranchList", &request).await?;
        let listed_deleted = request.get_ref().include_deleted;
        let branches = self.state.lock().unwrap().branches.clone();
        let answers = branches
            .into_iter()
            .filter(|b| listed_deleted || !b.deleted)
            .map(|b| rev::BranchListResponse { branch: Some(b) });
        Ok(Response::new(stream(answers.collect())))
    }

    async fn branch_get(&self, request: Request<rev::BranchGetRequest>) -> Answer<rev::BranchGetResponse> {
        self.take("BranchGet", &request).await?;
        if self.state.lock().unwrap().hollow == Some("BranchGet") {
            return Ok(Response::new(rev::BranchGetResponse { branch: None }));
        }
        let branches = self.state.lock().unwrap().branches.clone();
        let found = branches.into_iter().find(|branch| match &request.get_ref().query {
            Some(Query::Id(id)) => branch.id == *id,
            Some(Query::Name(name)) => branch.name == *name,
            None => false,
        });
        match found {
            Some(branch) => Ok(Response::new(rev::BranchGetResponse { branch: Some(branch) })),
            None => Err(Status::not_found("no such branch")),
        }
    }

    async fn branch_create(&self, _: Request<rev::BranchCreateRequest>) -> Answer<rev::BranchCreateResponse> {
        unimplemented()
    }

    async fn branch_delete(&self, _: Request<rev::BranchDeleteRequest>) -> Answer<rev::BranchDeleteResponse> {
        unimplemented()
    }

    async fn branch_push(&self, _: Request<rev::BranchPushRequest>) -> Answer<rev::BranchPushResponse> {
        unimplemented()
    }

    async fn branch_metadata_get(
        &self,
        _: Request<rev::BranchMetadataGetRequest>,
    ) -> Answer<rev::BranchMetadataGetResponse> {
        unimplemented()
    }

    async fn branch_metadata_set(
        &self,
        _: Request<rev::BranchMetadataSetRequest>,
    ) -> Answer<rev::BranchMetadataSetResponse> {
        unimplemented()
    }

    async fn revision_list(&self, _: Request<rev::RevisionListRequest>) -> Answer<rev::RevisionListResponse> {
        unimplemented()
    }
}

#[tonic::async_trait]
impl ThinClientService for FakeLore {
    type ContentDiffStream = Boxed<thin::ContentDiffResponse>;
    type RevisionDiffStream = Boxed<thin::RevisionDiffResponse>;
    type RevisionTreeStream = Boxed<thin::RevisionTreeResponse>;

    async fn revision_tree(&self, request: Request<thin::RevisionTreeRequest>) -> Answer<Self::RevisionTreeStream> {
        if request.get_ref().max_depth.is_none() {
            let (whole, late, held, refused) = {
                let mut state = self.state.lock().unwrap();
                state.scans.push(request.get_ref().clone());
                let held = state.held_whole.clone();
                (state.whole.clone(), state.late_whole, held, state.refuse_whole)
            };
            if let Some(held) = held {
                let _permit = held.acquire().await;
            }
            if let Some(late) = late {
                tokio::time::sleep(late).await;
            }
            return match refused {
                Some(code) => Err(Status::new(code, "refused by the fake")),
                None => Ok(Response::new(stream(whole))),
            };
        }
        self.take("RevisionTree", &request).await?;
        // loreserver resolves the revision first and refuses a zeroed one.
        if let Some(thin::revision_tree_request::Query::Signature(signature)) = &request.get_ref().query {
            if super::unpushed(signature) {
                return Err(Status::invalid_argument("Cannot get the tree of a zeroed revision"));
            }
        }
        let (call, tree, endless, late) = {
            let mut state = self.state.lock().unwrap();
            state.trees.push(request.get_ref().clone());
            let prefix = request.get_ref().path_prefix.as_deref().unwrap_or_default();
            let tip = matches!(
                &request.get_ref().query,
                Some(thin::revision_tree_request::Query::Identifier(id)) if id.number == 0
            );
            let levels = match &state.pushed {
                Some(pushed) if tip && state.trees.len() > 1 => pushed,
                _ => &state.levels,
            };
            let tree = levels.get(prefix).unwrap_or(&state.tree).clone();
            (state.trees.len() - 1, tree, state.endless_tree, state.late_tree)
        };
        let level = match late {
            None => stream(tree),
            Some((answer, first)) => {
                tokio::time::sleep(answer).await;
                let wait = futures::stream::once(tokio::time::sleep(first)).filter_map(|()| async { None });
                Box::pin(wait.chain(stream(tree)))
            }
        };
        if !endless {
            return Ok(Response::new(level));
        }
        let shared = Arc::clone(&self.state);
        let drained = futures::stream::once(async move { shared.lock().unwrap().drained.push(call) })
            .filter_map(|()| async { None });
        Ok(Response::new(Box::pin(
            level.chain(drained).chain(futures::stream::pending()),
        )))
    }

    async fn content_diff(&self, request: Request<thin::ContentDiffRequest>) -> Answer<Self::ContentDiffStream> {
        self.take("ContentDiff", &request).await?;
        let (header, late) = {
            let mut state = self.state.lock().unwrap();
            state.content_diff_requests.push(request.get_ref().clone());
            let to = request
                .get_ref()
                .address_to
                .as_ref()
                .map(|a| a.hash.to_vec())
                .unwrap_or_default();
            (state.content_diffs.get(&to).cloned(), state.late_content_diff)
        };
        if let Some(wait) = late {
            tokio::time::sleep(wait).await;
        }
        let header = header.ok_or_else(|| Status::not_found("no such content"))?;
        Ok(Response::new(stream(vec![thin::ContentDiffResponse {
            payload: Some(thin::content_diff_response::Payload::Header(header)),
        }])))
    }

    async fn revision_info(&self, request: Request<thin::RevisionInfoRequest>) -> Answer<thin::RevisionInfoResponse> {
        self.take("RevisionInfo", &request).await?;
        if self.state.lock().unwrap().hollow == Some("RevisionInfo") {
            return Ok(Response::new(thin::RevisionInfoResponse { revision: None }));
        }
        let wait = match &request.get_ref().query {
            Some(thin::revision_info_request::Query::Signature(signature)) => self
                .state
                .lock()
                .unwrap()
                .late_revisions
                .get(signature.as_ref())
                .copied(),
            _ => None,
        };
        if let Some(wait) = wait {
            tokio::time::sleep(wait).await;
        }
        let state = self.state.lock().unwrap();
        let kept = match &request.get_ref().query {
            Some(thin::revision_info_request::Query::Signature(signature)) => state.revisions.get(signature.as_ref()),
            _ => None,
        };
        match kept.or(state.revision.as_ref()).cloned() {
            Some(revision) => Ok(Response::new(thin::RevisionInfoResponse {
                revision: Some(revision),
            })),
            None => Err(Status::not_found("no such revision")),
        }
    }

    async fn revision_diff(&self, request: Request<thin::RevisionDiffRequest>) -> Answer<Self::RevisionDiffStream> {
        self.take("RevisionDiff", &request).await?;
        let from = match &request.get_ref().query_from {
            Some(thin::revision_diff_request::QueryFrom::SignatureFrom(signature)) => signature.clone(),
            _ => Default::default(),
        };
        let to = match &request.get_ref().query_to {
            Some(thin::revision_diff_request::QueryTo::SignatureTo(signature)) => signature.clone(),
            _ => Default::default(),
        };
        let (mut diff, late, refused) = {
            let mut state = self.state.lock().unwrap();
            let pair = (from.to_vec(), to.to_vec());
            let diff = match state.diffs.get(&pair) {
                Some(diff) => diff.clone(),
                None if pair.0 == THREE_WAY_BASE => state.diff.iter().cloned().filter_map(source_side).collect(),
                None => state.diff.clone(),
            };
            state.diff_requests.push(pair);
            (diff, state.late_diff.clone(), state.refuse_diff_from.clone())
        };
        if let Some((_, code)) = refused.filter(|(signature, _)| from == signature.as_slice()) {
            return Err(Status::new(code, "refused"));
        }
        if let Some((_, wait)) = late.filter(|(signature, _)| from == signature.as_slice()) {
            tokio::time::sleep(wait).await;
        }
        if !matches!(
            diff.first(),
            Some(thin::RevisionDiffResponse {
                payload: Some(DiffPayload::Header(_))
            })
        ) {
            let conflicted = diff
                .iter()
                .any(|answer| matches!(answer.payload, Some(DiffPayload::Conflict(_))));
            let base = conflicted.then(|| Bytes::from_static(&THREE_WAY_BASE));
            diff.insert(0, diff_header((from, 1), (to, 2), base));
        }
        Ok(Response::new(stream(diff)))
    }
}

/// The common ancestor the header of a configured stream with a conflict names.
pub(crate) const THREE_WAY_BASE: [u8; 32] = [0xba; 32];

/// `answer` as the two-way diff from the common ancestor to the source has it: a conflict as the source's change.
fn source_side(mut answer: thin::RevisionDiffResponse) -> Option<thin::RevisionDiffResponse> {
    answer.payload = match answer.payload? {
        DiffPayload::Conflict(conflict) => Some(DiffPayload::Change(conflict.change_to?)),
        payload => Some(payload),
    };
    Some(answer)
}

/// `RevisionDiff`'s first message as loreserver sends it: each side's signature and revision number, and the common
/// ancestor `base` when both sides moved since it.
pub(crate) fn diff_header(
    (from, from_number): (Bytes, u64),
    (to, to_number): (Bytes, u64),
    base: Option<Bytes>,
) -> thin::RevisionDiffResponse {
    let identifier = |number| {
        Some(RevisionIdentifier {
            number,
            ..Default::default()
        })
    };
    thin::RevisionDiffResponse {
        payload: Some(DiffPayload::Header(thin::RevisionDiffHeader {
            identifier_from: identifier(from_number),
            signature_from: from,
            identifier_to: identifier(to_number),
            signature_to: to,
            identifier_base: None,
            signature_base: base,
        })),
    }
}

/// The legacy `urc.rpc.RevisionService`, of which the portal calls only `BranchRevisionList`.
#[tonic::async_trait]
impl LegacyRevisionService for FakeLore {
    /// Lore's `list_revisions`: from `source` (else the branch's tip) back along `parent_self` until
    /// `target` (else the branch's fork point), a zero or empty signature, or `limit` revisions;
    /// `has_more` when it stopped at the limit.
    async fn branch_revision_list(
        &self,
        request: Request<urc::BranchRevisionListRequest>,
    ) -> Answer<urc::BranchRevisionListResponse> {
        self.take("BranchRevisionList", &request).await?;
        let asked = request.into_inner();
        let late = self.state.lock().unwrap().late_history.clone();
        if let Some((_, wait)) =
            late.filter(|(id, _)| [asked.branch.as_deref(), asked.source.as_deref()].contains(&Some(id.as_slice())))
        {
            tokio::time::sleep(wait).await;
        }
        let mut state = self.state.lock().unwrap();
        state.histories.push(asked.clone());
        let branch = match &asked.branch {
            Some(id) => match state.branches.iter().find(|b| b.id == *id) {
                Some(branch) => Some(branch.clone()),
                None => return Err(Status::not_found("Branch does not exist")),
            },
            None => None,
        };
        let start = match (asked.source, &branch) {
            (Some(source), _) => source,
            (None, Some(branch)) => branch.latest.clone(),
            (None, None) => {
                return Err(Status::invalid_argument(
                    "branch is required when source is not provided",
                ))
            }
        };
        let end = match (asked.target, &branch) {
            (Some(target), _) => target,
            (None, Some(branch)) => branch
                .stack
                .first()
                .map(|f| f.revision_signature.clone())
                .unwrap_or_default(),
            (None, None) => {
                return Err(Status::unimplemented(
                    "not in the fake: a target from the source's branch",
                ))
            }
        };
        let limit = asked.limit.unwrap_or(100).min(100) as usize;
        let zero = |signature: &Bytes| signature.iter().all(|b| *b == 0);
        let mut revisions = Vec::new();
        let mut current = start;
        while current != end && !zero(&current) && revisions.len() < limit {
            let Some(revision) = state.graph.get(current.as_ref()) else {
                return Err(Status::internal("the fake's graph has no such revision"));
            };
            current = revision.parent_self.clone().unwrap_or_default();
            revisions.push(revision.clone());
        }
        let has_more = current != end && !zero(&current);
        Ok(Response::new(urc::BranchRevisionListResponse { revisions, has_more }))
    }

    async fn branch_create(&self, _: Request<urc::BranchCreateRequest>) -> Answer<urc::BranchCreateResponse> {
        unimplemented()
    }

    async fn branch_delete(&self, _: Request<urc::BranchDeleteRequest>) -> Answer<urc::BranchDeleteResponse> {
        unimplemented()
    }

    async fn branch_query(&self, _: Request<urc::BranchQueryRequest>) -> Answer<urc::BranchQueryResponse> {
        unimplemented()
    }

    async fn branch_get(&self, _: Request<urc::BranchGetRequest>) -> Answer<urc::BranchGetResponse> {
        unimplemented()
    }

    async fn branch_list(&self, _: Request<urc::BranchListRequest>) -> Answer<urc::BranchListResponse> {
        unimplemented()
    }

    async fn branch_push(&self, _: Request<urc::BranchPushRequest>) -> Answer<urc::BranchPushResponse> {
        unimplemented()
    }

    async fn branch_protect(&self, _: Request<urc::BranchProtectRequest>) -> Answer<urc::BranchProtectResponse> {
        unimplemented()
    }

    async fn branch_unprotect(&self, _: Request<urc::BranchUnprotectRequest>) -> Answer<urc::BranchUnprotectResponse> {
        unimplemented()
    }

    async fn branch_diff(&self, _: Request<urc::BranchDiffRequest>) -> Answer<urc::BranchDiffResponse> {
        unimplemented()
    }

    async fn branch_metadata_get(
        &self,
        _: Request<urc::BranchMetadataGetRequest>,
    ) -> Answer<urc::BranchMetadataGetResponse> {
        unimplemented()
    }

    async fn branch_metadata_set(
        &self,
        _: Request<urc::BranchMetadataSetRequest>,
    ) -> Answer<urc::BranchMetadataSetResponse> {
        unimplemented()
    }

    async fn revision_describe(
        &self,
        _: Request<urc::RevisionDescribeRequest>,
    ) -> Answer<urc::RevisionDescribeResponse> {
        unimplemented()
    }

    async fn revision_diff(&self, _: Request<urc::RevisionDiffRequest>) -> Answer<urc::RevisionDiffResponse> {
        unimplemented()
    }

    async fn revision_state_history(
        &self,
        _: Request<urc::RevisionStateHistoryRequest>,
    ) -> Answer<urc::RevisionStateHistoryResponse> {
        unimplemented()
    }

    async fn revision_tree(&self, _: Request<urc::RevisionTreeRequest>) -> Answer<urc::RevisionTreeResponse> {
        unimplemented()
    }

    async fn revision_list(&self, _: Request<urc::RevisionListRequest>) -> Answer<urc::RevisionListResponse> {
        unimplemented()
    }
}

#[tonic::async_trait]
impl StorageService for FakeLore {
    type GetStream = Boxed<store::GetResponse>;
    type GetMetadataStream = Boxed<store::GetResponse>;
    type GetResolvedStream = Boxed<store::GetResolvedResponse>;
    type PutResolvedStream = Boxed<store::PutResolvedResponse>;
    type PutStream = Boxed<store::PutResponse>;
    type CopyStream = Boxed<store::CopyResponse>;

    async fn get(&self, request: Request<Streaming<Address>>) -> Answer<Self::GetStream> {
        self.take("Get", &request).await?;
        let Connection(connection) = *request.extensions().get().expect("serve marks each request");
        self.state.lock().unwrap().get_connections.push(connection);
        let mut requests = request.into_inner();
        let (send, mut answers) = tokio::sync::mpsc::unbounded_channel();
        let (held, cut) = {
            let state = self.state.lock().unwrap();
            (state.held_gets.clone(), state.cut_gets)
        };
        let (out, receive) = tokio::sync::mpsc::unbounded_channel();
        tokio::spawn(async move {
            let mut sent = 0;
            loop {
                if let Some((_, code)) = cut.filter(|(after, _)| *after == sent) {
                    if let Some(code) = code {
                        let _ = out.send(Err(Status::new(code, "cut by the fake")));
                    }
                    return;
                }
                let Some(answer) = answers.recv().await else { return };
                if let Some(held) = &held {
                    held.acquire().await.unwrap().forget();
                }
                let _ = out.send(Ok(answer));
                sent += 1;
            }
        });
        let open = OpenGet::new(self);
        let fake = self.clone();
        tokio::spawn(async move {
            let order = fake.state.lock().unwrap().order.clone();
            let mut held = Vec::new();
            let mut next = 0;
            while let Ok(Some(address)) = requests.message().await {
                let answer = fake.get_one(address);
                let hash = answer.address.as_ref().map(|a| a.hash.to_vec()).unwrap_or_default();
                if !order.contains(&hash) {
                    let _ = send.send(answer);
                    continue;
                }
                held.push((hash, answer));
                while let Some(at) = order
                    .get(next)
                    .and_then(|h| held.iter().position(|(waiting, _)| waiting == h))
                {
                    let _ = send.send(held.remove(at).1);
                    next += 1;
                }
            }
        });
        let answers = UnboundedReceiverStream::new(receive).inspect(move |_| {
            let _ = &open;
        });
        Ok(Response::new(Box::pin(answers)))
    }

    async fn get_metadata(&self, _: Request<Streaming<Address>>) -> Answer<Self::GetMetadataStream> {
        unimplemented()
    }

    async fn get_resolved(&self, _: Request<Streaming<store::GetResolvedRequest>>) -> Answer<Self::GetResolvedStream> {
        unimplemented()
    }

    async fn put_resolved(&self, _: Request<Streaming<store::PutResolvedRequest>>) -> Answer<Self::PutResolvedStream> {
        unimplemented()
    }

    async fn put(&self, _: Request<Streaming<store::PutRequest>>) -> Answer<Self::PutStream> {
        unimplemented()
    }

    async fn query(&self, _: Request<store::QueryRequest>) -> Answer<store::QueryResponse> {
        unimplemented()
    }

    async fn verify(&self, _: Request<store::VerifyRequest>) -> Answer<store::VerifyResponse> {
        unimplemented()
    }

    async fn copy(&self, _: Request<Streaming<store::CopyRequest>>) -> Answer<Self::CopyStream> {
        unimplemented()
    }

    async fn mutable_load(&self, _: Request<store::MutableLoadRequest>) -> Answer<store::MutableLoadResponse> {
        unimplemented()
    }

    async fn mutable_store(&self, _: Request<store::MutableStoreRequest>) -> Answer<store::MutableStoreResponse> {
        unimplemented()
    }

    async fn mutable_compare_and_swap(
        &self,
        _: Request<store::MutableCompareAndSwapRequest>,
    ) -> Answer<store::MutableCompareAndSwapResponse> {
        unimplemented()
    }
}

#[tonic::async_trait]
impl LockService for FakeLore {
    async fn lock(&self, request: Request<lock::LockRequest>) -> Answer<lock::LockResponse> {
        let resources = request.get_ref().resources.clone();
        self.take_holding("Lock", &request, resources.clone()).await?;
        let mut state = self.state.lock().unwrap();
        let owner = state.lock_owner.clone();
        let taken: Vec<lock::Lock> = resources
            .into_iter()
            .map(|resource| lock::Lock {
                resource: Some(resource),
                owner: owner.clone(),
                locked_at: None,
            })
            .collect();
        state.locks.extend(taken.iter().cloned());
        Ok(Response::new(lock::LockResponse { locks: taken }))
    }

    async fn query(&self, request: Request<lock::QueryRequest>) -> Answer<lock::QueryResponse> {
        self.take("Query", &request).await?;
        let late = self.state.lock().unwrap().late_query;
        if let Some(wait) = late {
            tokio::time::sleep(wait).await;
        }
        let query = request.into_inner();
        let mut state = self.state.lock().unwrap();
        state.lock_queries.push(query.clone());
        let result = state
            .locks
            .iter()
            .filter(|held| {
                let resource = held.resource.clone().unwrap_or_default();
                query.branch.as_ref().is_none_or(|branch| *branch == resource.branch)
                    && query.owner.as_ref().is_none_or(|owner| *owner == held.owner)
                    && query
                        .description
                        .as_ref()
                        .is_none_or(|description| *description == resource.description)
            })
            .cloned()
            .collect();
        Ok(Response::new(lock::QueryResponse { result }))
    }

    async fn status(&self, _: Request<lock::StatusRequest>) -> Answer<lock::StatusResponse> {
        unimplemented()
    }

    async fn unlock(&self, request: Request<lock::UnlockRequest>) -> Answer<lock::UnlockResponse> {
        let resources = request.get_ref().resources.clone();
        self.take_holding("Unlock", &request, resources.clone()).await?;
        let mut state = self.state.lock().unwrap();
        let (released, kept): (Vec<lock::Lock>, Vec<lock::Lock>) =
            std::mem::take(&mut state.locks).into_iter().partition(|held| {
                held.resource
                    .as_ref()
                    .is_some_and(|resource| resources.contains(resource))
            });
        state.locks = kept;
        Ok(Response::new(lock::UnlockResponse {
            resources: released.into_iter().filter_map(|held| held.resource).collect(),
        }))
    }

    async fn admin_lock(&self, _: Request<lock::AdminLockRequest>) -> Answer<lock::AdminLockResponse> {
        unimplemented()
    }
}

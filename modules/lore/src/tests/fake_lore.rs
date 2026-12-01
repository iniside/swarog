//! A fake loreserver for the bridge's tests: lore-wire's server side of `RevisionService`,
//! `LockService` and `NotificationService` on a loopback HTTP/2 listener, in clear or over TLS. It
//! records each call's scheme, partition, bearer and `grpc-timeout`, and answers `UNAUTHENTICATED`
//! to a bearer other than the accepted one.

use super::*;
use futures::Stream;
use hyper_util::rt::{TokioExecutor, TokioIo};
use lore_wire::lore::model::v1::Branch as WireBranch;
use lore_wire::lore::notification::notification_service_server::{NotificationService, NotificationServiceServer};
use lore_wire::lore::notification::{Event, PublishRequest, SubscribeRequest};
use lore_wire::lore::revision::v1::revision_service_server::{RevisionService, RevisionServiceServer};
use lore_wire::lore::revision::v1::*;
use lore_wire::urc::lock::lock_service_server::{LockService, LockServiceServer};
use lore_wire::urc::lock::{
    AdminLockRequest, AdminLockResponse, Lock as WireLock, LockRequest, LockResponse, QueryRequest, QueryResponse,
    Resource, StatusRequest, StatusResponse, UnlockRequest, UnlockResponse,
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
    /// The partition of each `Subscribe` that answered its headers.
    answered: Vec<Vec<u8>>,
    pub(super) seen: Vec<Seen>,
    /// The `repository` of each `Subscribe` body.
    pub(super) subscribed: Vec<Vec<u8>>,
    subscribers: Vec<Subscriber>,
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

    /// Sends `event` to every open subscription.
    pub(super) fn publish(&self, event: Event) {
        for (_, subscriber) in &self.state.lock().unwrap().subscribers {
            let _ = subscriber.send(Ok(event.clone()));
        }
    }

    /// The subscriptions of `repository` whose client still holds the stream.
    pub(super) fn open_streams(&self, repository: &[u8]) -> usize {
        let state = self.state.lock().unwrap();
        state.subscribers.iter().filter(|(subscribed, sender)| subscribed == repository && !sender.is_closed()).count()
    }

    /// Records the call and refuses a bearer other than the accepted one.
    fn check<M>(&self, method: &'static str, request: &Request<M>) -> Result<(), GrpcStatus> {
        let metadata = request.metadata();
        let partition = metadata.get_bin(crate::client::PARTITION_KEY).and_then(|v| v.to_bytes().ok()).map(|b| b.to_vec());
        let mut state = self.state.lock().unwrap();
        let answered = state.answered.iter().filter(|answered| Some(*answered) == partition.as_ref()).count();
        let seen = Seen {
            method,
            scheme: request.extensions().get::<RequestScheme>().and_then(|s| s.0.clone()),
            partition,
            bearer: metadata.get("authorization").and_then(|v| v.to_str().ok()).map(str::to_owned),
            timeout: metadata.get("grpc-timeout").and_then(|v| v.to_str().ok()).map(str::to_owned),
            answered,
        };
        let accepted = match &state.accept {
            Some(token) => seen.bearer.as_deref() == Some(format!("Bearer {token}").as_str()),
            None => true,
        };
        state.seen.push(seen);
        if accepted {
            Ok(())
        } else {
            Err(GrpcStatus::unauthenticated("the fake refuses this bearer"))
        }
    }

    /// The three services under their `/<package>.<Service>/` paths.
    pub(super) fn router(&self) -> axum::Router {
        use lore_wire::lore::notification::notification_service_server::SERVICE_NAME as NOTIFICATION;
        use lore_wire::lore::revision::v1::revision_service_server::SERVICE_NAME as REVISION;
        use lore_wire::urc::lock::lock_service_server::SERVICE_NAME as LOCK;
        axum::Router::new()
            .route_service(&format!("/{REVISION}/*method"), RevisionServiceServer::new(self.clone()))
            .route_service(&format!("/{LOCK}/*method"), LockServiceServer::new(self.clone()))
            .route_service(&format!("/{NOTIFICATION}/*method"), NotificationServiceServer::new(self.clone()))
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

    async fn branch_delete(&self, _: Request<BranchDeleteRequest>) -> Answer<BranchDeleteResponse> {
        Err(GrpcStatus::unimplemented("fake"))
    }

    async fn branch_get(&self, _: Request<BranchGetRequest>) -> Answer<BranchGetResponse> {
        Err(GrpcStatus::unimplemented("fake"))
    }

    type BranchListStream = Boxed<BranchListResponse>;

    async fn branch_list(&self, request: Request<BranchListRequest>) -> Answer<Self::BranchListStream> {
        self.check("BranchList", &request)?;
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
        let branches = self.state.lock().unwrap().branches.clone();
        if stall {
            std::future::pending::<()>().await;
        }
        Ok(Response::new(Box::pin(futures::stream::iter(branches.into_iter().map(Ok)))))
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

    async fn revision_list(&self, _: Request<RevisionListRequest>) -> Answer<RevisionListResponse> {
        Err(GrpcStatus::unimplemented("fake"))
    }
}

#[tonic::async_trait]
impl LockService for FakeLore {
    async fn lock(&self, _: Request<LockRequest>) -> Answer<LockResponse> {
        Err(GrpcStatus::unimplemented("fake"))
    }

    async fn query(&self, request: Request<QueryRequest>) -> Answer<QueryResponse> {
        self.check("Query", &request)?;
        Ok(Response::new(QueryResponse { result: self.state.lock().unwrap().locks.clone() }))
    }

    async fn status(&self, _: Request<StatusRequest>) -> Answer<StatusResponse> {
        Err(GrpcStatus::unimplemented("fake"))
    }

    async fn unlock(&self, _: Request<UnlockRequest>) -> Answer<UnlockResponse> {
        Err(GrpcStatus::unimplemented("fake"))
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
        let partition = request.metadata().get_bin(crate::client::PARTITION_KEY).and_then(|v| v.to_bytes().ok());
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

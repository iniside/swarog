//! A fake loreserver in-process: lore-wire's own server traits behind a loopback HTTP/2 listener
//! (over TLS when given a server config). It records each call's method, partition and bearer,
//! answers from its state, and can refuse every call with one status or take every call and
//! never answer.

use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use futures::Stream;
use hyper_util::rt::{TokioExecutor, TokioIo};
use lore_wire::lore::model::v1::{Branch, Repository};
use lore_wire::lore::repository::v1 as repo;
use lore_wire::lore::repository::v1::repository_service_server::{RepositoryService, RepositoryServiceServer};
use lore_wire::lore::revision::v1 as rev;
use lore_wire::lore::revision::v1::branch_get_request::Query;
use lore_wire::lore::revision::v1::revision_service_server::{RevisionService, RevisionServiceServer};
use lore_wire::lore::thin_client::v1 as thin;
use lore_wire::lore::thin_client::v1::thin_client_service_server::{ThinClientService, ThinClientServiceServer};
use tokio::net::TcpListener;
use tonic::codegen::Service as _;
use tonic::{Code, Request, Response, Status};

use super::PARTITION_KEY;

type Answer<T> = Result<Response<T>, Status>;
type Boxed<T> = Pin<Box<dyn Stream<Item = Result<T, Status>> + Send>>;

/// One call as the fake took it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Seen {
    pub(crate) method: &'static str,
    pub(crate) partition: Option<Vec<u8>>,
    pub(crate) bearer: Option<String>,
}

/// What the fake answers.
#[derive(Default)]
pub(crate) struct State {
    pub(crate) repositories: Vec<Repository>,
    pub(crate) branches: Vec<Branch>,
    pub(crate) tree: Vec<thin::RevisionTreeResponse>,
    /// Every call answers this code instead.
    pub(crate) refuse: Option<Code>,
    /// Every call is taken and never answered.
    pub(crate) stall: bool,
    pub(crate) seen: Vec<Seen>,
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
        let metadata = request.metadata();
        let seen = Seen {
            method,
            partition: metadata.get_bin(PARTITION_KEY).and_then(|v| v.to_bytes().ok()).map(|b| b.to_vec()),
            bearer: metadata.get("authorization").and_then(|v| v.to_str().ok()).map(str::to_owned),
        };
        let (stall, refuse) = {
            let mut state = self.state.lock().unwrap();
            state.seen.push(seen);
            (state.stall, state.refuse)
        };
        if stall {
            std::future::pending::<()>().await;
        }
        match refuse {
            Some(code) => Err(Status::new(code, "refused by the fake")),
            None => Ok(()),
        }
    }

    /// Serves the fake on a loopback port, over TLS when `tls` is set.
    pub(crate) async fn serve(&self, tls: Option<Arc<rustls::ServerConfig>>) -> SocketAddr {
        use lore_wire::lore::repository::v1::repository_service_server::SERVICE_NAME as REPOSITORY;
        use lore_wire::lore::revision::v1::revision_service_server::SERVICE_NAME as REVISION;
        use lore_wire::lore::thin_client::v1::thin_client_service_server::SERVICE_NAME as THIN_CLIENT;
        let router = axum::Router::new()
            .route_service(&format!("/{REPOSITORY}/{{*method}}"), RepositoryServiceServer::new(self.clone()))
            .route_service(&format!("/{REVISION}/{{*method}}"), RevisionServiceServer::new(self.clone()))
            .route_service(&format!("/{THIN_CLIENT}/{{*method}}"), ThinClientServiceServer::new(self.clone()));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let router = router.clone();
                let tls = tls.clone();
                tokio::spawn(async move {
                    let svc = hyper::service::service_fn(move |request: hyper::Request<hyper::body::Incoming>| {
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

fn stream<T: Send + 'static>(items: Vec<T>) -> Boxed<T> {
    Box::pin(futures::stream::iter(items.into_iter().map(Ok)))
}

fn unimplemented<T>() -> Answer<T> {
    Err(Status::unimplemented("not in the fake"))
}

#[tonic::async_trait]
impl RepositoryService for FakeLore {
    type RepositoryListStream = Boxed<repo::RepositoryListResponse>;

    async fn repository_list(
        &self,
        request: Request<repo::RepositoryListRequest>,
    ) -> Answer<Self::RepositoryListStream> {
        self.take("RepositoryList", &request).await?;
        let repositories = self.state.lock().unwrap().repositories.clone();
        let answers = repositories.into_iter().map(|r| repo::RepositoryListResponse { repository: Some(r) });
        Ok(Response::new(stream(answers.collect())))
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

    async fn repository_get(&self, _: Request<repo::RepositoryGetRequest>) -> Answer<repo::RepositoryGetResponse> {
        unimplemented()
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
        let branches = self.state.lock().unwrap().branches.clone();
        let answers = branches.into_iter().map(|b| rev::BranchListResponse { branch: Some(b) });
        Ok(Response::new(stream(answers.collect())))
    }

    async fn branch_get(&self, request: Request<rev::BranchGetRequest>) -> Answer<rev::BranchGetResponse> {
        self.take("BranchGet", &request).await?;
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
        self.take("RevisionTree", &request).await?;
        let tree = self.state.lock().unwrap().tree.clone();
        Ok(Response::new(stream(tree)))
    }

    async fn content_diff(&self, _: Request<thin::ContentDiffRequest>) -> Answer<Self::ContentDiffStream> {
        unimplemented()
    }

    async fn revision_info(&self, _: Request<thin::RevisionInfoRequest>) -> Answer<thin::RevisionInfoResponse> {
        unimplemented()
    }

    async fn revision_diff(&self, _: Request<thin::RevisionDiffRequest>) -> Answer<Self::RevisionDiffStream> {
        unimplemented()
    }
}

//! `[LB1]`-`[LB3]` (tag `m` in the monolith): the lorehub event bridge (lore-event-bridge step 5).
//!
//! The harness is the loreserver: [`FakeLore`] serves lore-wire's `RevisionService`,
//! `LockService`, `NotificationService`, `RepositoryService` and `StorageService` on loopback h2c
//! at `processctl::PROOF_LORE_GRPC_URL`, where the `Proof` fleet points lorehub's bridge, and
//! records every call's partition and bearer. The bridge mints its service token as
//! `PROOF_LOREHUB_BRIDGE_CLIENT_ID`, which [`seed_client`] writes by SQL with lorehub's creator
//! role as its global role (the [CC4] survivor's pattern; the portal path is [CC1]'s proof).
//!
//! The at-risk path is the split's three crossings: lorehub-svc mints the token from accounts-svc
//! over its edge (`accounts.service_tokens`), reconciles the fake's state into `lorehub.*` and emits
//! on the durable plane in the same transaction, and audit-svc's sinks record the events. The
//! monolith runs the same pass, every call in-process.
//!
//! - [LB1] a granted repository the harness registers by SQL, the fake holding one branch at head
//!   H1 and no lock: the bridge's sweep picks it up and its first reconcile emits exactly one
//!   `lorehub.branch_created` at H1 and no `lorehub.branch_pushed`; the fake saw `BranchList`, lock
//!   `Query`, `RepositoryGet` and `Subscribe` for the repository, each bearer a service token
//!   accounts minted for the bridge client: `iss` this topology's issuer, `sub` and `client_id`
//!   the client, `aud` `PROOF_LORE_AUDIENCE`, `is_service_account` true.
//! - [LB2] the fake's head moves H1 -> H2 (a push the bridge learns from its sweep) -> exactly one
//!   `lorehub.branch_pushed` with `previous_head` H1 and `head` H2 (no hint, so no `pushed_by`),
//!   `lorehub.branch_heads` at H2, and audit's sink holds that event: an `audit.log` row of topic
//!   `lorehub.branch_pushed` with the event's id and payload.
//! - [LB3] the same reconcile sees a lock taken -> exactly one `lorehub.lock_changed` `locked=true`
//!   naming the branch, path, hash and owner, the `lorehub.locks` row, and the `audit.log` row.
//! - [LB0] / [LB0m] report a fault no check records: a failed database read or write.
//!
//! The pass deletes its repository (the cascade takes its branch and lock rows; nothing is emitted)
//! and forgets it in the fake, whether or not it completed. A repository an earlier, crashed run
//! left behind is deleted first, by its name prefix.
//!
//! Break runs (a full splitproof run, then reverted; 2026-12-01, step 5; the green run had every
//! [LB] check green, 430 passed, 36 failed, all expected, no new or stale red):
//! - the `BRANCH_PUSHED` `bus.emit_tx` in `apply_branches` and the `LOCK_CHANGED` one in
//!   `emit_lock` (`modules/lorehub/src/reconcile.rs`) both made no-ops: LB2 and LB2m red
//!   (`pushed=[] head_is_h2=true audit=None`), LB3 and LB3m red (`locked=[]` with the
//!   `lorehub.locks` row present, `audit=None`); LB1 and LB1m green; 426 passed, 40 failed: 36
//!   expected, 4 new, 0 stale.

use std::collections::HashMap;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use futures::Stream;
use lore_wire::lore::model::v1::{
    Address, Branch as WireBranch, Fragment, ItemStatus, Repository as WireRepository, RevisionItem,
};
use lore_wire::lore::notification::notification_service_server::{NotificationService, NotificationServiceServer};
use lore_wire::lore::notification::{event, BranchPushed as WireBranchPushed, Event, PublishRequest, SubscribeRequest};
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
use lore_wire::lore::storage::v1::storage_service_server::{StorageService, StorageServiceServer};
use lore_wire::lore::storage::v1::{
    CopyRequest, CopyResponse, GetResolvedRequest, GetResolvedResponse, GetResponse, MutableCompareAndSwapRequest,
    MutableCompareAndSwapResponse, MutableLoadRequest, MutableLoadResponse, MutableStoreRequest, MutableStoreResponse,
    PutRequest, PutResolvedRequest, PutResolvedResponse, PutResponse, QueryRequest as StorageQueryRequest,
    QueryResponse as StorageQueryResponse, VerifyRequest, VerifyResponse,
};
use lore_wire::urc::lock::lock_service_server::{LockService, LockServiceServer};
use lore_wire::urc::lock::{
    AdminLockRequest, AdminLockResponse, Lock as WireLock, LockRequest, LockResponse, QueryRequest, QueryResponse,
    Resource, StatusRequest, StatusResponse, UnlockRequest, UnlockResponse,
};
use processctl::{
    proof_lore_grpc_port, PROOF_LOREHUB_BRIDGE_CLIENT_ID, PROOF_LOREHUB_BRIDGE_CLIENT_SECRET, PROOF_LORE_AUDIENCE,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use tokio::sync::broadcast;
use tonic::codegen::Bytes;
use tonic::{Code, Request, Response, Status as GrpcStatus};

use crate::oidc_code_checks::{jwt_parts, s};
use crate::{pass_nonce, Proof};

/// The request metadata loreserver reads a call's repository from, restated from
/// `modules/lorehub/src/client.rs` so a bridge that stops naming its partition fails [LB1].
pub(super) const PARTITION_KEY: &str = "lore-partition-bin";
/// The name prefix of the pass's repositories, which the next run deletes when one is left over.
const NAME_PREFIX: &str = "splitproof-bridge-";
/// How long the pass waits for the bridge: a sweep period (`PROOF_LOREHUB_BRIDGE_SWEEP_SECS`) to
/// pick a repository up or see a change, the reconcile, and the audit delivery, with room.
const WAIT: Duration = Duration::from_secs(45);

pub(super) type Answer<T> = Result<Response<T>, GrpcStatus>;
pub(super) type Boxed<T> = Pin<Box<dyn Stream<Item = Result<T, GrpcStatus>> + Send>>;

/// One call the fake answered.
#[derive(Clone, Debug)]
pub(super) struct Seen {
    pub(super) method: &'static str,
    partition: Option<Vec<u8>>,
    pub(super) bearer: Option<String>,
}

/// What `BranchList`, `BranchGet`, `RevisionList`, `RepositoryGet`, `StorageService::Get` and
/// lock `Query` answer for one repository.
#[derive(Clone, Default)]
pub(super) struct Repo {
    pub(super) branches: Vec<BranchListResponse>,
    pub(super) locks: Vec<WireLock>,
    /// `(signature, state)` of every revision, oldest first; `RevisionList` answers them all.
    pub(super) revisions: Vec<(Vec<u8>, Vec<u8>)>,
    /// Optional metadata blob hash per revision signature, served in `RevisionItem.metadata`.
    pub(super) revision_metadata: HashMap<Vec<u8>, [u8; 32]>,
    /// Raw metadata blobs keyed by their SHA-256 hash, served by `StorageService::get`.
    pub(super) metadata_blobs: HashMap<[u8; 32], Vec<u8>>,
    /// Optional default branch id answered by `RepositoryService::repository_get`.
    pub(super) default_branch: Option<Vec<u8>>,
    /// What `RevisionDiff` answers ([RV22]).
    pub(super) diffs: crate::fake_lore_diffs::Diffs,
}

#[derive(Default)]
struct State {
    repos: HashMap<Vec<u8>, Repo>,
    seen: Vec<Seen>,
    notifiers: HashMap<Vec<u8>, broadcast::Sender<Event>>,
}

/// The loopback loreserver the `Proof` fleet's bridge dials. A repository it holds no state for
/// has no branch and no lock, so the other passes' repositories reconcile to nothing.
#[derive(Clone, Default)]
pub(super) struct FakeLore {
    state: Arc<Mutex<State>>,
}

/// The running fake; dropping it stops the server.
pub(super) struct FakeLoreServer {
    pub(super) fake: FakeLore,
    server: tokio::task::JoinHandle<()>,
}

impl Drop for FakeLoreServer {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl FakeLore {
    /// The gRPC router serving all mocked Lore services.
    pub(super) fn router(&self) -> axum::Router {
        use lore_wire::lore::notification::notification_service_server::SERVICE_NAME as NOTIFICATION;
        use lore_wire::lore::repository::v1::repository_service_server::SERVICE_NAME as REPOSITORY;
        use lore_wire::lore::revision::v1::revision_service_server::SERVICE_NAME as REVISION;
        use lore_wire::lore::storage::v1::storage_service_server::SERVICE_NAME as STORAGE;
        use lore_wire::urc::lock::lock_service_server::SERVICE_NAME as LOCK;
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
            .route_service(
                &format!("/{STORAGE}/{{*method}}"),
                StorageServiceServer::new(self.clone()),
            )
            .merge(crate::fake_lore_diffs::router(self))
    }

    /// Binds `PROOF_LORE_GRPC_URL`'s port before the fleet starts. Not best-effort, like the
    /// OIDC fixture: a taken port means another process would answer the bridge.
    pub(super) async fn start() -> Result<FakeLoreServer> {
        let fake = FakeLore::default();
        let router = fake.router();
        let port = proof_lore_grpc_port();
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", port))
            .await
            .with_context(|| format!("bind the fake loreserver on :{port}"))?;
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        Ok(FakeLoreServer { fake, server })
    }

    pub(super) fn set(&self, repository: &[u8], repo: Repo) {
        self.state.lock().unwrap().repos.insert(repository.to_vec(), repo);
    }

    pub(super) fn forget(&self, repository: &[u8]) {
        self.state.lock().unwrap().repos.remove(repository);
    }

    fn notifier(&self, repository: &[u8]) -> broadcast::Sender<Event> {
        let mut state = self.state.lock().unwrap();
        state
            .notifiers
            .entry(repository.to_vec())
            .or_insert_with(|| broadcast::channel(32).0)
            .clone()
    }

    /// Emits a `BranchPushed` notification on `repository`'s `Subscribe` stream.
    #[allow(dead_code)] // Used by [TR7] in tracker_checks.
    pub(super) fn notify_push(&self, repository: &[u8], branch: &[u8], revision: &[u8], user_id: &str) {
        let sender = self.notifier(repository);
        let _ = sender.send(Event {
            id: String::new(),
            time: None,
            repository: Bytes::copy_from_slice(repository),
            event: Some(event::Event::BranchPushed(WireBranchPushed {
                revision: Bytes::copy_from_slice(revision),
                revision_number: 1,
                branch: Bytes::copy_from_slice(branch),
                user_id: user_id.to_owned(),
            })),
        });
    }

    /// Whether at least one `Subscribe` stream is currently listening on `repository`.
    #[allow(dead_code)] // Used by [TR7] in tracker_checks.
    pub(super) fn has_subscriber(&self, repository: &[u8]) -> bool {
        self.state
            .lock()
            .unwrap()
            .notifiers
            .get(repository)
            .is_some_and(|tx| tx.receiver_count() > 0)
    }

    pub(super) fn repo(&self, request_partition: Option<&[u8]>) -> Repo {
        let state = self.state.lock().unwrap();
        request_partition
            .and_then(|p| state.repos.get(p))
            .cloned()
            .unwrap_or_default()
    }

    /// The calls naming `repository` as their partition.
    pub(super) fn seen(&self, repository: &[u8]) -> Vec<Seen> {
        let state = self.state.lock().unwrap();
        state
            .seen
            .iter()
            .filter(|seen| seen.partition.as_deref() == Some(repository))
            .cloned()
            .collect()
    }

    /// Records the call; answers its partition.
    pub(super) fn record<M>(&self, method: &'static str, request: &Request<M>) -> Option<Vec<u8>> {
        let metadata = request.metadata();
        let partition = metadata
            .get_bin(PARTITION_KEY)
            .and_then(|v| v.to_bytes().ok())
            .map(|b| b.to_vec());
        let bearer = metadata
            .get("authorization")
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        self.state.lock().unwrap().seen.push(Seen {
            method,
            partition: partition.clone(),
            bearer,
        });
        partition
    }
}

#[tonic::async_trait]
impl RevisionService for FakeLore {
    async fn branch_create(&self, _: Request<BranchCreateRequest>) -> Answer<BranchCreateResponse> {
        Err(GrpcStatus::unimplemented("fake"))
    }

    /// Archives the branch as loreserver does: `BranchList` leaves it out, `BranchGet` answers it deleted ([RV19]).
    async fn branch_delete(&self, request: Request<BranchDeleteRequest>) -> Answer<BranchDeleteResponse> {
        let partition = self.record("BranchDelete", &request);
        let wanted = request.into_inner().id;
        let mut state = self.state.lock().unwrap();
        let repo = partition.and_then(|p| state.repos.get_mut(&p));
        let mut held = repo.into_iter().flat_map(|repo| &mut repo.branches);
        match held.find_map(|listed| listed.branch.as_mut().filter(|branch| branch.id == wanted)) {
            Some(branch) => {
                branch.deleted = true;
                let branch = Some(branch.clone());
                Ok(Response::new(BranchDeleteResponse { branch }))
            }
            None => Err(GrpcStatus::not_found("fake: no such branch")),
        }
    }

    /// A branch of the partition's repository by id, as review's `branch_head` reads it over lorehub
    /// ([RV1]); NOT_FOUND for an id the repository does not hold.
    async fn branch_get(&self, request: Request<BranchGetRequest>) -> Answer<BranchGetResponse> {
        let partition = self.record("BranchGet", &request);
        let Some(branch_get_request::Query::Id(wanted)) = request.into_inner().query else {
            return Err(GrpcStatus::unimplemented("fake: BranchGet by id only"));
        };
        let found = self
            .repo(partition.as_deref())
            .branches
            .into_iter()
            .filter_map(|listed| listed.branch)
            .find(|branch| branch.id == wanted);
        match found {
            Some(branch) => Ok(Response::new(BranchGetResponse { branch: Some(branch) })),
            None => Err(GrpcStatus::not_found("fake: no such branch")),
        }
    }

    type BranchListStream = Boxed<BranchListResponse>;

    async fn branch_list(&self, request: Request<BranchListRequest>) -> Answer<Self::BranchListStream> {
        let partition = self.record("BranchList", &request);
        let mut branches = self.repo(partition.as_deref()).branches;
        branches.retain(|listed| !listed.branch.as_ref().is_some_and(|branch| branch.deleted));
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

    /// Every revision of the partition's repository as one page, newest first, when it holds the
    /// anchor, so the page also holds revisions newer than the anchor, as loreserver's may
    /// (`RevisionListResponse`); NOT_FOUND otherwise. lorehub's ancestry walk reads it for [RV5].
    async fn revision_list(&self, request: Request<RevisionListRequest>) -> Answer<RevisionListResponse> {
        let partition = self.record("RevisionList", &request);
        let Some(revision_list_request::Start::Signature(anchor)) = request.into_inner().start else {
            return Err(GrpcStatus::unimplemented("fake: RevisionList by signature only"));
        };
        let repo = self.repo(partition.as_deref());
        if !repo.revisions.iter().any(|(signature, _)| signature[..] == anchor[..]) {
            return Err(GrpcStatus::not_found("fake: no such revision"));
        }
        let revision_metadata = repo.revision_metadata;
        let items = repo
            .revisions
            .into_iter()
            .rev()
            .map(|(signature, state)| {
                let metadata = revision_metadata
                    .get(&signature)
                    .map(|h| Bytes::copy_from_slice(h))
                    .unwrap_or_default();
                RevisionItem {
                    signature: Bytes::from(signature),
                    metadata,
                    state: Bytes::from(state),
                    ..Default::default()
                }
            })
            .collect();
        Ok(Response::new(RevisionListResponse {
            items,
            ..Default::default()
        }))
    }
}

#[tonic::async_trait]
impl LockService for FakeLore {
    async fn lock(&self, _: Request<LockRequest>) -> Answer<LockResponse> {
        Err(GrpcStatus::unimplemented("fake"))
    }

    async fn query(&self, request: Request<QueryRequest>) -> Answer<QueryResponse> {
        let partition = self.record("Query", &request);
        Ok(Response::new(QueryResponse {
            result: self.repo(partition.as_deref()).locks,
        }))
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

    /// Answers its headers and yields events sent via [`FakeLore::notify_push`] for the
    /// requested repository, staying idle by default when nothing is pushed.
    async fn subscribe(&self, request: Request<SubscribeRequest>) -> Answer<Self::SubscribeStream> {
        self.record("Subscribe", &request);
        let repository = request.into_inner().repository.to_vec();
        let rx = self.notifier(&repository).subscribe();
        let stream = futures::stream::unfold(rx, |mut rx| async move {
            loop {
                match rx.recv().await {
                    Ok(event) => return Some((Ok(event), rx)),
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => return None,
                }
            }
        });
        Ok(Response::new(Box::pin(stream)))
    }

    async fn publish(&self, _: Request<PublishRequest>) -> Answer<()> {
        Err(GrpcStatus::unimplemented("fake"))
    }
}

#[tonic::async_trait]
impl RepositoryService for FakeLore {
    async fn repository_create(&self, _: Request<RepositoryCreateRequest>) -> Answer<RepositoryCreateResponse> {
        Err(GrpcStatus::unimplemented("fake"))
    }

    async fn repository_delete(&self, _: Request<RepositoryDeleteRequest>) -> Answer<RepositoryDeleteResponse> {
        Err(GrpcStatus::unimplemented("fake"))
    }

    async fn repository_get(&self, request: Request<RepositoryGetRequest>) -> Answer<RepositoryGetResponse> {
        let partition = self.record("RepositoryGet", &request);
        let Some(repository_get_request::Query::Id(id)) = request.into_inner().query else {
            return Err(GrpcStatus::invalid_argument("fake: RepositoryGet by id only"));
        };
        let repo = self.repo(partition.as_deref());
        match repo.default_branch {
            Some(default_branch_id) => {
                let default_branch_name = repo
                    .branches
                    .iter()
                    .filter_map(|listed| listed.branch.as_ref())
                    .find(|branch| branch.id == default_branch_id)
                    .map(|branch| branch.name.clone())
                    .unwrap_or_default();
                Ok(Response::new(RepositoryGetResponse {
                    repository: Some(WireRepository {
                        id,
                        default_branch_id: Bytes::from(default_branch_id),
                        default_branch_name,
                        ..Default::default()
                    }),
                }))
            }
            None => Err(GrpcStatus::not_found("fake: no default branch")),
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
impl StorageService for FakeLore {
    type GetStream = Boxed<GetResponse>;

    async fn get(&self, request: Request<tonic::Streaming<Address>>) -> Answer<Self::GetStream> {
        let partition = self.record("Get", &request);
        let mut addresses = request.into_inner();
        let mut asked = Vec::new();
        while let Some(address) = addresses.message().await? {
            asked.push(address);
        }
        let repo = self.repo(partition.as_deref());
        let answers: Vec<Result<GetResponse, GrpcStatus>> = asked
            .into_iter()
            .map(|address| {
                let mut answer = GetResponse {
                    address: Some(address.clone()),
                    ..Default::default()
                };
                if let Some(payload) = <[u8; 32]>::try_from(address.hash.as_ref())
                    .ok()
                    .and_then(|hash| repo.metadata_blobs.get(&hash))
                {
                    answer.fragment = Some(Fragment {
                        flags: 0,
                        size_payload: payload.len() as u32,
                        size_content: payload.len() as u64,
                    });
                    answer.payload = Bytes::copy_from_slice(payload);
                    answer.status = Some(ItemStatus {
                        code: Code::Ok as u32,
                        message: String::new(),
                    });
                } else {
                    answer.status = Some(ItemStatus {
                        code: Code::NotFound as u32,
                        message: "fake: no such blob".into(),
                    });
                }
                Ok(answer)
            })
            .collect();
        Ok(Response::new(Box::pin(futures::stream::iter(answers))))
    }

    type GetMetadataStream = Boxed<GetResponse>;

    async fn get_metadata(&self, _: Request<tonic::Streaming<Address>>) -> Answer<Self::GetMetadataStream> {
        Err(GrpcStatus::unimplemented("fake"))
    }

    type GetResolvedStream = Boxed<GetResolvedResponse>;

    async fn get_resolved(&self, _: Request<tonic::Streaming<GetResolvedRequest>>) -> Answer<Self::GetResolvedStream> {
        Err(GrpcStatus::unimplemented("fake"))
    }

    type PutResolvedStream = Boxed<PutResolvedResponse>;

    async fn put_resolved(&self, _: Request<tonic::Streaming<PutResolvedRequest>>) -> Answer<Self::PutResolvedStream> {
        Err(GrpcStatus::unimplemented("fake"))
    }

    type PutStream = Boxed<PutResponse>;

    async fn put(&self, _: Request<tonic::Streaming<PutRequest>>) -> Answer<Self::PutStream> {
        Err(GrpcStatus::unimplemented("fake"))
    }

    async fn query(&self, _: Request<StorageQueryRequest>) -> Answer<StorageQueryResponse> {
        Err(GrpcStatus::unimplemented("fake"))
    }

    async fn verify(&self, _: Request<VerifyRequest>) -> Answer<VerifyResponse> {
        Err(GrpcStatus::unimplemented("fake"))
    }

    type CopyStream = Boxed<CopyResponse>;

    async fn copy(&self, _: Request<tonic::Streaming<CopyRequest>>) -> Answer<Self::CopyStream> {
        Err(GrpcStatus::unimplemented("fake"))
    }

    async fn mutable_load(&self, _: Request<MutableLoadRequest>) -> Answer<MutableLoadResponse> {
        Err(GrpcStatus::unimplemented("fake"))
    }

    async fn mutable_store(&self, _: Request<MutableStoreRequest>) -> Answer<MutableStoreResponse> {
        Err(GrpcStatus::unimplemented("fake"))
    }

    async fn mutable_compare_and_swap(
        &self,
        _: Request<MutableCompareAndSwapRequest>,
    ) -> Answer<MutableCompareAndSwapResponse> {
        Err(GrpcStatus::unimplemented("fake"))
    }
}

/// Encodes commit metadata in Lore's v1 binary format (`modules/lorehub/src/metadata.rs`),
/// returning `(sha256_hash, raw_payload)` suitable for `Fragment { flags: 0, size_payload, size_content }`.
#[allow(dead_code)] // Used by [TR7] in tracker_checks.
pub(super) fn encode_lore_metadata_v1(
    message: &str,
    committed_by: &str,
    created_by: &str,
    timestamp_ms: u64,
) -> ([u8; 32], Vec<u8>) {
    const MAGIC: u32 = 0x6D65_7461;
    const VERSION: u32 = 1;
    const NUMERIC: u32 = 5;
    const STRING: u32 = 6;
    let mut payload = Vec::new();
    payload.extend_from_slice(&MAGIC.to_le_bytes());
    payload.extend_from_slice(&VERSION.to_le_bytes());
    let ts = timestamp_ms.to_le_bytes();
    let entries: [(&[u8], u32, &[u8]); 4] = [
        (b"message", STRING, message.as_bytes()),
        (b"committed-by", STRING, committed_by.as_bytes()),
        (b"created-by", STRING, created_by.as_bytes()),
        (b"timestamp", NUMERIC, &ts),
    ];
    for (key, tag, value) in entries {
        payload.extend_from_slice(&(key.len() as u32).to_le_bytes());
        payload.extend_from_slice(&(value.len() as u32).to_le_bytes());
        payload.extend_from_slice(&tag.to_le_bytes());
        payload.extend_from_slice(key);
        payload.extend_from_slice(value);
    }
    let hash: [u8; 32] = Sha256::digest(&payload).into();
    (hash, payload)
}

/// Writes the bridge's client (`client_credentials` only, the secret's digest as accounts stores
/// it) and its global role on kind `lorehub`, lorehub's creator role, in one transaction; a repeat
/// rewrites both. Fails while kind `lorehub` has no creator role row, which lorehub's declaration writes.
pub(super) async fn seed_client(pool: &PgPool) -> Result<()> {
    let digest = URL_SAFE_NO_PAD.encode(Sha256::digest(PROOF_LOREHUB_BRIDGE_CLIENT_SECRET.as_bytes()));
    let mut tx = pool.begin().await?;
    sqlx::query(
        "INSERT INTO accounts.oidc_clients (client_id, display_name, grant_types, audience, secret_digest) \
         VALUES ($1, 'splitproof lore bridge', $2, $3, $4) \
         ON CONFLICT (client_id) DO UPDATE SET grant_types = EXCLUDED.grant_types, audience = EXCLUDED.audience, \
         secret_digest = EXCLUDED.secret_digest",
    )
    .bind(PROOF_LOREHUB_BRIDGE_CLIENT_ID)
    .bind(vec![accountsapi::grant_types::CLIENT_CREDENTIALS.to_string()])
    .bind(accountsapi::SWAROG_AUDIENCE)
    .bind(&digest)
    .execute(&mut *tx)
    .await
    .context("seed the lorehub bridge's client")?;
    sqlx::query(
        "INSERT INTO authz.global_roles (kind, principal_kind, principal_id, role) VALUES ('lorehub', 'client', $1, $2) \
         ON CONFLICT ON CONSTRAINT global_roles_pkey DO UPDATE SET role = EXCLUDED.role",
    )
    .bind(PROOF_LOREHUB_BRIDGE_CLIENT_ID)
    .bind(authzapi::CREATOR_ROLE)
    .execute(&mut *tx)
    .await
    .context("seed the lorehub bridge client's global role")?;
    tx.commit().await?;
    Ok(())
}

/// Deletes what [`seed_client`] wrote, the client's global role on kind `lorehub` and the client
/// (its codes and tokens go with it, by cascade), so a run leaves no client with a known secret
/// holding lorehub's creator role on the shared database. Called once after the proof phase, the
/// monolith phase needing both rows; best-effort and never fatal, like the wallet knobs' clear:
/// it runs on the failure path too, and each delete runs whether or not the other failed. An
/// early return while the fleet starts, before the proof phase, skips it and leaves both rows.
pub(super) async fn clear_client(pool: &PgPool) {
    let role = sqlx::query(
        "DELETE FROM authz.global_roles WHERE kind = 'lorehub' AND principal_kind = 'client' AND principal_id = $1",
    )
    .bind(PROOF_LOREHUB_BRIDGE_CLIENT_ID)
    .execute(pool)
    .await;
    if let Err(e) = role {
        println!("[splitproof] WARN: could not delete the lorehub bridge client's global role: {e}");
    }
    let client = sqlx::query("DELETE FROM accounts.oidc_clients WHERE client_id = $1")
        .bind(PROOF_LOREHUB_BRIDGE_CLIENT_ID)
        .execute(pool)
        .await;
    if let Err(e) = client {
        println!("[splitproof] WARN: could not delete the lorehub bridge's client: {e}");
    }
}

/// `[LB1{tag}]`-`[LB3{tag}]` against the fleet whose accounts issues tokens as `issuer`. A
/// database fault is ONE named failing check, `[LB0{tag}]`.
pub(super) async fn assertions(pool: &PgPool, p: &mut Proof, fake: &FakeLore, issuer: &str, tag: &str) {
    let nonce = pass_nonce(tag);
    let repository = id(&format!("lb-repo-{nonce}"));
    let outcome = checks(pool, p, fake, issuer, &nonce, &repository, tag).await;
    fake.forget(&repository);
    let cleanup = sqlx::query("DELETE FROM lorehub.repositories WHERE id = $1")
        .bind(&repository[..])
        .execute(pool)
        .await
        .map(|_| ())
        .context("delete the pass's repository");
    if let Err(e) = outcome.and(cleanup) {
        p.check(
            &format!("[LB0{tag}] the lorehub bridge pass ran to completion"),
            false,
            format!("{e:#}"),
        );
    }
}

async fn checks(
    pool: &PgPool,
    p: &mut Proof,
    fake: &FakeLore,
    issuer: &str,
    nonce: &str,
    repository: &[u8],
    tag: &str,
) -> Result<()> {
    sqlx::query("DELETE FROM lorehub.repositories WHERE name LIKE $1")
        .bind(format!("{NAME_PREFIX}%"))
        .execute(pool)
        .await
        .context("delete a repository an earlier run left behind")?;
    let branch = id(&format!("lb-branch-{nonce}"));
    let (h1, h2) = (
        Sha256::digest(format!("lb-h1-{nonce}")).to_vec(),
        Sha256::digest(format!("lb-h2-{nonce}")).to_vec(),
    );
    let lock_hash = Sha256::digest(format!("lb-lock-{nonce}")).to_vec();
    let (path, owner) = ("Content/Maps/Splitproof.umap", format!("artist-{nonce}"));
    let repo = hex(repository);

    // ---- [LB1] the first sighting, read with the bridge's service token ---------------------
    fake.set(
        repository,
        Repo {
            branches: vec![wire_branch(&branch, "main", &h1)],
            ..Default::default()
        },
    );
    sqlx::query(
        "INSERT INTO lorehub.repositories (id, name, registered_by, granted) VALUES ($1, $2, 'splitproof', true)",
    )
    .bind(repository)
    .bind(format!("{NAME_PREFIX}{nonce}"))
    .execute(pool)
    .await
    .context("register the pass's repository")?;
    let created = poll_events(pool, "lorehub.branch_created", &repo, 1).await?;
    let pushed_early = events(pool, "lorehub.branch_pushed", &repo).await?;
    // The stream and the reconcile of a new repository race (the sweep may reconcile first), so
    // the three calls are awaited, not read once.
    let deadline = Instant::now() + WAIT;
    let (seen, methods) = loop {
        let seen = fake.seen(repository);
        let mut methods: Vec<&'static str> = seen.iter().map(|s| s.method).collect();
        methods.sort_unstable();
        methods.dedup();
        if methods.len() == 4 || Instant::now() >= deadline {
            break (seen, methods);
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    };
    let mut bearers: Vec<String> = seen.iter().map(|s| s.bearer.clone().unwrap_or_default()).collect();
    bearers.sort();
    bearers.dedup();
    let tokens: Vec<(bool, String)> = bearers.iter().map(|b| service_token(b, issuer)).collect();
    let want_created = json!({
        "repository": repo,
        "branch": hex(&branch),
        "branch_name": "main",
        "head": hex(&h1),
        "pushed_by": null,
        "seeded": true,
        "revisions": [],
        "revisions_truncated": false,
        "on_default_branch": false,
    });
    p.check(
        &format!("[LB1{tag}] a granted repository registered by SQL, the fake holding branch main at H1 and no lock -> the bridge's first reconcile emits exactly one lorehub.branch_created at H1 and no lorehub.branch_pushed; the fake saw BranchList, Query, RepositoryGet and Subscribe for the repository, every bearer a service token accounts minted for {PROOF_LOREHUB_BRIDGE_CLIENT_ID} (iss {issuer}, aud {PROOF_LORE_AUDIENCE}, is_service_account)"),
        created.len() == 1
            && created[0].1 == want_created
            && pushed_early.is_empty()
            && methods == ["BranchList", "Query", "RepositoryGet", "Subscribe"]
            && !tokens.is_empty()
            && tokens.iter().all(|(ok, _)| *ok),
        format!(
            "created={created:?} pushed={} methods={methods:?} calls={} tokens={:?} repository={repo}",
            pushed_early.len(),
            seen.len(),
            tokens.iter().map(|(_, d)| d.as_str()).collect::<Vec<_>>(),
        ),
    );

    // ---- [LB2]/[LB3] a push and a lock, seen by one sweep ---------------------------------------
    fake.set(
        repository,
        Repo {
            branches: vec![wire_branch(&branch, "main", &h2)],
            locks: vec![wire_lock(&branch, &lock_hash, path, &owner)],
            ..Default::default()
        },
    );
    let pushed = poll_events(pool, "lorehub.branch_pushed", &repo, 1).await?;
    let locked = poll_events(pool, "lorehub.lock_changed", &repo, 1).await?;
    let head: Option<Vec<u8>> =
        sqlx::query_scalar("SELECT head FROM lorehub.branch_heads WHERE repository = $1 AND branch = $2")
            .bind(repository)
            .bind(&branch[..])
            .fetch_optional(pool)
            .await
            .context("read the branch head")?;
    let lock_row: Option<(String, String)> =
        sqlx::query_as("SELECT path, owner FROM lorehub.locks WHERE repository = $1 AND branch = $2 AND hash = $3")
            .bind(repository)
            .bind(&branch[..])
            .bind(&lock_hash)
            .fetch_optional(pool)
            .await
            .context("read the lock row")?;

    let want_pushed = json!({
        "repository": repo,
        "branch": hex(&branch),
        "branch_name": "main",
        "previous_head": hex(&h1),
        "head": hex(&h2),
        "pushed_by": null,
        "revision_number": null,
        "first_push": false,
        "revisions": [],
        "revisions_truncated": true,
        "on_default_branch": false,
    });
    let audit_pushed = audited(pool, "lorehub.branch_pushed", pushed.first()).await?;
    p.check(
        &format!("[LB2{tag}] the fake's head of main moves H1 -> H2 -> exactly one lorehub.branch_pushed (previous_head H1, head H2, no pushed_by), lorehub.branch_heads at H2, and audit's sink records it: an audit.log row of topic lorehub.branch_pushed with the event's id and payload"),
        pushed.len() == 1
            && pushed[0].1 == want_pushed
            && head.as_deref() == Some(&h2[..])
            && audit_pushed.as_ref() == Some(&pushed[0].1),
        format!("pushed={pushed:?} head_is_h2={} head_is_h1={} audit={audit_pushed:?}", head.as_deref() == Some(&h2[..]), head.as_deref() == Some(&h1[..])),
    );

    let want_locked = json!({
        "repository": repo, "branch": hex(&branch), "path": path, "hash": hex(&lock_hash), "owner": owner, "locked": true,
    });
    let audit_locked = audited(pool, "lorehub.lock_changed", locked.first()).await?;
    p.check(
        &format!("[LB3{tag}] the fake holds a lock on {path} -> exactly one lorehub.lock_changed locked=true naming the branch, path, hash and owner, the lorehub.locks row, and audit's sink records it: an audit.log row of topic lorehub.lock_changed with the event's id and payload"),
        locked.len() == 1
            && locked[0].1 == want_locked
            && lock_row == Some((path.to_string(), owner.clone()))
            && audit_locked.as_ref() == Some(&locked[0].1),
        format!("locked={locked:?} row={lock_row:?} audit={audit_locked:?}"),
    );
    Ok(())
}

/// Whether `bearer` is `Bearer <token>` with a service token accounts minted for the bridge's
/// client and lorehub's audience under `issuer`, and the claims either way.
fn service_token(bearer: &str, issuer: &str) -> (bool, String) {
    let token = bearer.strip_prefix("Bearer ").unwrap_or_default();
    let (header, claims) = jwt_parts(token);
    let ok = s(&header, "typ") == "at+jwt"
        && s(&claims, "iss") == issuer
        && s(&claims, "sub") == PROOF_LOREHUB_BRIDGE_CLIENT_ID
        && s(&claims, "client_id") == PROOF_LOREHUB_BRIDGE_CLIENT_ID
        && s(&claims, "aud") == PROOF_LORE_AUDIENCE
        && claims["is_service_account"] == Value::Bool(true);
    let detail = format!(
        "bearer_prefix={} typ={:?} iss={:?} sub={:?} client_id={:?} aud={:?} is_service_account={}",
        bearer.starts_with("Bearer "),
        s(&header, "typ"),
        s(&claims, "iss"),
        s(&claims, "sub"),
        s(&claims, "client_id"),
        s(&claims, "aud"),
        claims["is_service_account"],
    );
    (ok, detail)
}

/// The `(event_id, payload)` of every `topic` event naming `repository`.
pub(super) async fn events(pool: &PgPool, topic: &str, repository: &str) -> Result<Vec<(String, Value)>> {
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT event_id, payload::text FROM asyncevents.events WHERE topic = $1 AND payload->>'repository' = $2 \
         ORDER BY event_id",
    )
    .bind(topic)
    .bind(repository)
    .fetch_all(pool)
    .await
    .with_context(|| format!("read the {topic} events"))?;
    Ok(rows
        .into_iter()
        .map(|(id, payload)| (id, serde_json::from_str(&payload).unwrap_or(Value::Null)))
        .collect())
}

/// [`events`] once at least `want` are there, or what is there after [`WAIT`].
pub(super) async fn poll_events(
    pool: &PgPool,
    topic: &str,
    repository: &str,
    want: usize,
) -> Result<Vec<(String, Value)>> {
    let deadline = Instant::now() + WAIT;
    loop {
        let found = events(pool, topic, repository).await?;
        if found.len() >= want || Instant::now() >= deadline {
            return Ok(found);
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

/// The payload of audit's `topic` row for `event`, once its sink delivered it, or `None` after
/// [`WAIT`] (and at once when there is no event).
async fn audited(pool: &PgPool, topic: &str, event: Option<&(String, Value)>) -> Result<Option<Value>> {
    let Some((event_id, _)) = event else {
        return Ok(None);
    };
    let deadline = Instant::now() + WAIT;
    loop {
        let row: Option<String> =
            sqlx::query_scalar("SELECT payload::text FROM audit.log WHERE topic = $1 AND event_id = $2")
                .bind(topic)
                .bind(event_id)
                .fetch_optional(pool)
                .await
                .with_context(|| format!("read audit's {topic} row"))?;
        if let Some(payload) = row {
            return Ok(serde_json::from_str(&payload).ok());
        }
        if Instant::now() >= deadline {
            return Ok(None);
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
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

/// A 16-byte id (a Lore repository or branch id) derived from `seed`.
pub(super) fn id(seed: &str) -> Vec<u8> {
    Sha256::digest(seed.as_bytes())[..16].to_vec()
}

pub(super) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
#[path = "lorehub_bridge_checks_tests.rs"]
mod tests;

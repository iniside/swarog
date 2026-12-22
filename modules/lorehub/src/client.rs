//! lorehub's gRPC client to loreserver over one channel: the bridge's `BranchList` and lock `Query`
//! behind [`LoreReads`] and `Subscribe`; `Revisions`' `BranchGet`, `RevisionList`, `RepositoryGet`, lock `Query` of
//! one branch and `BranchDelete`; storage `Get` of
//! whole blobs; `RevisionDiff`, whose stream `touched.rs` reads; the admin
//! provider's force `Unlock`, legacy `BranchProtect`/`BranchUnprotect`, `RepositoryCreate` and
//! `ServerInfo`. Every call but
//! `ServerInfo` carries the service token as its bearer, and every call on a repository names it in
//! `lore-partition-bin`; an `UNAUTHENTICATED` answer renews the token and retries the call once,
//! and a renewed token refused again is a setup error the token cache answers until the sweep
//! period has passed. Any other refusal keeps its gRPC code ([`Answered`]). HTTP/2 keepalive pings
//! on the channel notice a dead connection under a stream that stays quiet.
//!
//! [`health`] is the one HTTP call: `GET /health_check` on loreserver's HTTP listener.

use std::collections::HashMap;
use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::{Arc, OnceLock};
use std::task::{Context, Poll};
use std::time::Duration;

use anyhow::Context as _;
use async_trait::async_trait;
use hyper_util::rt::TokioIo;
use lore_wire::lore::model::v1::Address;
use lore_wire::lore::notification::notification_service_client::NotificationServiceClient;
use lore_wire::lore::notification::{Event, SubscribeRequest};
use lore_wire::lore::repository::v1::repository_service_client::RepositoryServiceClient;
use lore_wire::lore::repository::v1::{
    repository_get_request, RepositoryCreateRequest, RepositoryDeleteRequest, RepositoryGetRequest,
};
use lore_wire::lore::revision::v1::revision_service_client::RevisionServiceClient;
use lore_wire::lore::revision::v1::{
    branch_get_request, revision_list_request, BranchDeleteRequest, BranchGetRequest, BranchListRequest,
    BranchListResponse, RevisionListRequest,
};
use lore_wire::lore::storage::v1::storage_service_client::StorageServiceClient;
use lore_wire::lore::storage::v1::GetResponse;
use lore_wire::lore::thin_client::v1::thin_client_service_client::ThinClientServiceClient;
use lore_wire::lore::thin_client::v1::{revision_diff_request, RevisionDiffRequest, RevisionDiffResponse};
use lore_wire::urc::lock::lock_service_client::LockServiceClient;
use lore_wire::urc::lock::{QueryRequest, Resource, UnlockRequest};
use lore_wire::urc::model::{BranchProtectRequest, BranchUnprotectRequest};
use lore_wire::urc::rpc::admin_service_client::AdminServiceClient;
use lore_wire::urc::rpc::{ServerInfoRequest, ServerInfoResponse};
use lore_wire::urc::rpc_legacy::revision_service_client::RevisionServiceClient as LegacyRevisionServiceClient;
use rustls::pki_types::ServerName;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tonic::codegen::http::Uri;
use tonic::codegen::{Bytes, Service};
use tonic::metadata::{AsciiMetadataValue, BinaryMetadataValue};
use tonic::transport::{Channel, Endpoint};
use tonic::{Code, Request, Streaming};

use crate::ancestry::{self, Budget, Signature};
use crate::bridge::{Bridge, BridgeConfig, HealthTarget, Secret};
use crate::metadata::{self, Meta};
use crate::reconcile::{Branch, Lock, LoreReads, READ_DEADLINE};
use crate::service::to_hex;
use crate::store::RepositoryId;
use crate::token::{SetupError, TokenCache};

/// The largest blob lorehub reads, Lore's `METADATA_MAX_SIZE` (1 MiB).
pub(crate) const MAX_BLOB_SIZE: u64 = 1 << 20;

/// The Unavailable answer of a loreserver-backed call when no bridge is configured.
pub(crate) const NO_LORESERVER: &str = "LORE_GRPC_URL is not set: lorehub has no loreserver to call";

/// The request metadata loreserver reads a call's repository from.
pub(crate) const PARTITION_KEY: &str = "lore-partition-bin";

/// How often the channel pings loreserver, idle or not, and how long it waits for the answer
/// before it drops the connection and every stream on it.
pub(crate) const KEEPALIVE_INTERVAL: Duration = Duration::from_secs(30);
pub(crate) const KEEPALIVE_TIMEOUT: Duration = Duration::from_secs(10);

/// loreserver's health endpoint on its HTTP listener, and how long the check waits for its answer.
pub(crate) const HEALTH_PATH: &str = "/health_check";
pub(crate) const HEALTH_DEADLINE: Duration = Duration::from_secs(5);

/// loreserver answered a call with a status other than `OK` or `UNAUTHENTICATED`; the code is kept
/// so a caller tells a name clash (`ALREADY_EXISTS`) or a missing role (`PERMISSION_DENIED`) from an
/// outage.
#[derive(Debug)]
pub(crate) struct Answered {
    pub(crate) code: Code,
    /// loreserver's own words.
    pub(crate) message: String,
    shown: String,
}

impl std::fmt::Display for Answered {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.shown)
    }
}

impl std::error::Error for Answered {}

/// A repository to create: both ids caller-generated, so a retry with the same request is
/// idempotent on loreserver.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct NewRepository {
    pub(crate) id: RepositoryId,
    pub(crate) name: String,
    pub(crate) description: String,
    pub(crate) default_branch_id: [u8; 16],
    pub(crate) default_branch_name: String,
}

/// One revision of a `RevisionList` page: its signature, the hash of its metadata blob and its
/// serialized state header.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Revision {
    pub(crate) signature: Vec<u8>,
    pub(crate) metadata: Vec<u8>,
    pub(crate) state: Vec<u8>,
}

/// A loreserver client built on the first call over the bridge's config and token cache; the
/// channel connects lazily. Without a bridge every call answers Unavailable [`NO_LORESERVER`].
#[derive(Default)]
pub(crate) struct LazyClient(OnceLock<LoreClient>);

impl LazyClient {
    pub(crate) fn get(&self, bridge: Option<&Bridge>) -> Result<&LoreClient, opsapi::Error> {
        if let Some(client) = self.0.get() {
            return Ok(client);
        }
        let bridge = bridge.ok_or_else(|| opsapi::Error::unavailable(NO_LORESERVER))?;
        let client = LoreClient::new(&bridge.config, bridge.tokens.clone())
            .map_err(|e| opsapi::Error::unavailable(format!("lorehub: no loreserver client: {e:#}")))?;
        // A concurrent first call may have set it; either client is equivalent.
        let _ = self.0.set(client);
        Ok(self.0.get().expect("set above"))
    }
}

pub(crate) struct LoreClient {
    channel: Channel,
    tokens: Arc<TokenCache>,
    deadline: Duration,
}

impl LoreClient {
    /// A client whose calls each have [`READ_DEADLINE`]. Connects on first use; needs a runtime.
    pub(crate) fn new(config: &BridgeConfig, tokens: Arc<TokenCache>) -> anyhow::Result<LoreClient> {
        LoreClient::with_deadline(config, tokens, READ_DEADLINE, READ_DEADLINE)
    }

    /// A client whose calls each have `deadline` and whose connect is bounded by `connect`.
    pub(crate) fn with_deadline(
        config: &BridgeConfig,
        tokens: Arc<TokenCache>,
        deadline: Duration,
        connect: Duration,
    ) -> anyhow::Result<LoreClient> {
        let authority = config
            .url
            .authority()
            .ok_or_else(|| anyhow::anyhow!("lorehub bridge: {} has no host", config.url))?;
        // Built with any tonic TLS feature, tonic's connector refuses an https URI that has no tonic
        // TLS config (tonic 0.14.9 src/transport/channel/service/connector.rs:79-93); TLS is ours, so
        // the endpoint dials the plain URI. The origin is the configured URL: every request carries
        // its scheme and authority, not the plain URI's (tonic's AddOrigin rewrites each request).
        let plain: Uri = format!("http://{authority}").parse()?;
        let connector = Connector {
            tls: config
                .tls
                .as_ref()
                .map(|tls| (TlsConnector::from(tls.config.clone()), tls.server_name.clone())),
        };
        let channel = Endpoint::from(plain)
            .origin(config.url.clone())
            .connect_timeout(connect)
            .http2_keep_alive_interval(KEEPALIVE_INTERVAL)
            .keep_alive_timeout(KEEPALIVE_TIMEOUT)
            .keep_alive_while_idle(true)
            .connect_with_connector_lazy(connector);
        Ok(LoreClient {
            channel,
            tokens,
            deadline,
        })
    }

    /// The event stream of `repository`, once loreserver answered its headers. Only the wait for
    /// the headers has the deadline; the stream itself has none.
    pub(crate) async fn subscribe(&self, repository: &RepositoryId) -> anyhow::Result<Streaming<Event>> {
        self.authorized("Subscribe", |token| async move {
            let message = SubscribeRequest {
                repository: Bytes::copy_from_slice(repository),
            };
            let request = self.request(message, Some(repository), &token, None)?;
            Ok(NotificationServiceClient::new(self.channel.clone())
                .subscribe(request)
                .await?
                .into_inner())
        })
        .await
    }

    /// Releases the lock on `path` (`hash`) of `branch` in `repository` whoever holds it:
    /// loreserver skips the owner check for a caller holding `owner` or `admin` there, which the
    /// service client's global lorehub role gives. The resource is sent as the lock `Query` answered it.
    pub(crate) async fn unlock(
        &self,
        repository: &RepositoryId,
        branch: &[u8],
        hash: &[u8],
        path: &str,
    ) -> anyhow::Result<()> {
        self.authorized("Unlock", |token| async move {
            let resource = Resource {
                branch: Bytes::copy_from_slice(branch),
                hash: Bytes::copy_from_slice(hash),
                description: path.to_owned(),
            };
            let message = UnlockRequest {
                resources: vec![resource],
            };
            let request = self.request(message, Some(repository), &token, Some(self.deadline))?;
            LockServiceClient::new(self.channel.clone()).unlock(request).await?;
            Ok(())
        })
        .await
    }

    /// Protects `branch` of `repository` (`on`) or lifts its protection, through the legacy
    /// `urc.rpc.RevisionService`, which needs repository administration. No RPC reads the bit back.
    pub(crate) async fn protect(&self, repository: &RepositoryId, branch: &[u8], on: bool) -> anyhow::Result<()> {
        let what = if on { "BranchProtect" } else { "BranchUnprotect" };
        self.authorized(what, |token| async move {
            let branch = Bytes::copy_from_slice(branch);
            let mut client = LegacyRevisionServiceClient::new(self.channel.clone());
            if on {
                let request = self.request(
                    BranchProtectRequest { branch },
                    Some(repository),
                    &token,
                    Some(self.deadline),
                )?;
                client.branch_protect(request).await?;
            } else {
                let request = self.request(
                    BranchUnprotectRequest { branch },
                    Some(repository),
                    &token,
                    Some(self.deadline),
                )?;
                client.branch_unprotect(request).await?;
            }
            Ok(())
        })
        .await
    }

    /// Creates `new` on loreserver, which registers it with lore's `RepositoryRegister` under the
    /// caller's bearer: the creator is the service client, which needs lorehub's global `create-repo`
    /// and receives the creator grant (D7, `docs/reference/lorehub.md`). No partition: the repository
    /// does not exist yet. A name clash is `ALREADY_EXISTS` in [`Answered`].
    pub(crate) async fn create_repository(&self, new: &NewRepository) -> anyhow::Result<()> {
        self.authorized("RepositoryCreate", |token| async move {
            let message = RepositoryCreateRequest {
                id: Bytes::copy_from_slice(&new.id),
                name: new.name.clone(),
                description: new.description.clone(),
                default_branch_id: Bytes::copy_from_slice(&new.default_branch_id),
                default_branch_name: new.default_branch_name.clone(),
                creator: None,
            };
            let request = self.request(message, None, &token, Some(self.deadline))?;
            RepositoryServiceClient::new(self.channel.clone())
                .repository_create(request)
                .await?;
            Ok(())
        })
        .await
    }

    /// Deletes `repository` on loreserver, which unregisters it with lore's `RepositoryUnregister`
    /// under the caller's bearer, the service client's. A repository loreserver does not know, or
    /// one the client may not reach, is `NOT_FOUND` in [`Answered`].
    pub(crate) async fn delete_repository(&self, repository: &RepositoryId) -> anyhow::Result<()> {
        self.authorized("RepositoryDelete", |token| async move {
            let message = RepositoryDeleteRequest {
                id: Bytes::copy_from_slice(repository),
            };
            let request = self.request(message, Some(repository), &token, Some(self.deadline))?;
            RepositoryServiceClient::new(self.channel.clone())
                .repository_delete(request)
                .await?;
            Ok(())
        })
        .await
    }

    /// The default branch id and name of `repository` as `RepositoryGet` answers it by id, as they
    /// are on the wire (an id loreserver left unset is empty), or `None` when loreserver knows no
    /// such repository (`NOT_FOUND`).
    pub(crate) async fn default_branch(&self, repository: &RepositoryId) -> anyhow::Result<Option<(Vec<u8>, String)>> {
        let found = self
            .authorized("RepositoryGet", |token| async move {
                let query = repository_get_request::Query::Id(Bytes::copy_from_slice(repository));
                let message = RepositoryGetRequest { query: Some(query) };
                let request = self.request(message, Some(repository), &token, Some(self.deadline))?;
                match RepositoryServiceClient::new(self.channel.clone())
                    .repository_get(request)
                    .await
                {
                    Ok(answer) => Ok(answer.into_inner().repository),
                    Err(status) if status.code() == Code::NotFound => Ok(None),
                    Err(status) => Err(status),
                }
            })
            .await?;
        Ok(found.map(|repository| (repository.default_branch_id.to_vec(), repository.default_branch_name)))
    }

    /// `branch` of `repository` as `BranchGet` answers it by id, or `None` when loreserver knows no
    /// such branch (`NOT_FOUND`) or answers it deleted.
    pub(crate) async fn branch_get(&self, repository: &RepositoryId, branch: &[u8]) -> anyhow::Result<Option<Branch>> {
        let found = self.branch_record(repository, branch).await?;
        Ok(found.filter(|(_, deleted)| !deleted).map(|(branch, _)| branch))
    }

    /// `branch` of `repository`, archived ones included, and whether it is archived; `None` when
    /// loreserver knows no such branch (`NOT_FOUND`).
    pub(crate) async fn branch_record(
        &self,
        repository: &RepositoryId,
        branch: &[u8],
    ) -> anyhow::Result<Option<(Branch, bool)>> {
        let found = self
            .authorized("BranchGet", |token| async move {
                let query = branch_get_request::Query::Id(Bytes::copy_from_slice(branch));
                let message = BranchGetRequest { query: Some(query) };
                let request = self.request(message, Some(repository), &token, Some(self.deadline))?;
                match RevisionServiceClient::new(self.channel.clone())
                    .branch_get(request)
                    .await
                {
                    Ok(answer) => Ok(answer.into_inner().branch),
                    Err(status) if status.code() == Code::NotFound => Ok(None),
                    Err(status) => Err(status),
                }
            })
            .await?;
        Ok(found.map(|branch| {
            let deleted = branch.deleted;
            let branch = Branch {
                fork_point: fork_point(&branch),
                id: branch.id.to_vec(),
                name: branch.name,
                head: branch.latest.to_vec(),
            };
            (branch, deleted)
        }))
    }

    /// Whether loreserver holds a lock naming `branch` of `repository`: a lock names the one branch
    /// it was taken on.
    pub(crate) async fn branch_locked(&self, repository: &RepositoryId, branch: &[u8]) -> anyhow::Result<bool> {
        self.authorized("lock Query", |token| async move {
            let message = QueryRequest {
                branch: Some(Bytes::copy_from_slice(branch)),
                owner: None,
                description: None,
            };
            let request = self.request(message, Some(repository), &token, Some(self.deadline))?;
            let held = LockServiceClient::new(self.channel.clone()).query(request).await?;
            Ok(!held.into_inner().result.is_empty())
        })
        .await
    }

    /// Archives `branch` of `repository`, which needs `write` there, and answers the head loreserver
    /// names after it (empty when it names none). loreserver answers a branch already archived the
    /// same way and compares no head. A call past its deadline may have archived the branch.
    pub(crate) async fn delete_branch(&self, repository: &RepositoryId, branch: &[u8]) -> anyhow::Result<Vec<u8>> {
        self.authorized("BranchDelete", |token| async move {
            let message = BranchDeleteRequest {
                id: Bytes::copy_from_slice(branch),
            };
            let request = self.request(message, Some(repository), &token, Some(self.deadline))?;
            let answer = RevisionServiceClient::new(self.channel.clone())
                .branch_delete(request)
                .await?;
            Ok(answer
                .into_inner()
                .branch
                .map(|branch| branch.latest.to_vec())
                .unwrap_or_default())
        })
        .await
    }

    /// The `RevisionList` page of `repository` anchored at the revision `signature`, newest first,
    /// or `None` when loreserver knows no such revision (`NOT_FOUND`). It holds that revision and
    /// may hold newer ones.
    pub(crate) async fn revision_list(
        &self,
        repository: &RepositoryId,
        signature: &[u8],
    ) -> anyhow::Result<Option<Vec<Revision>>> {
        let items = self
            .authorized("RevisionList", |token| async move {
                let start = revision_list_request::Start::Signature(Bytes::copy_from_slice(signature));
                let message = RevisionListRequest { start: Some(start) };
                let request = self.request(message, Some(repository), &token, Some(self.deadline))?;
                match RevisionServiceClient::new(self.channel.clone())
                    .revision_list(request)
                    .await
                {
                    Ok(answer) => Ok(Some(answer.into_inner().items)),
                    Err(status) if status.code() == Code::NotFound => Ok(None),
                    Err(status) => Err(status),
                }
            })
            .await?;
        Ok(items.map(|items| {
            items
                .into_iter()
                .map(|item| Revision {
                    signature: item.signature.to_vec(),
                    metadata: item.metadata.to_vec(),
                    state: item.state.to_vec(),
                })
                .collect()
        }))
    }

    /// The stream of what changed from revision `from` to revision `to` of `repository`, once
    /// loreserver answered its headers. `within` bounds that wait and is the `grpc-timeout` of the
    /// whole stream; the caller bounds its own reading. Dropping the stream cancels the call.
    pub(crate) async fn revision_diff(
        &self,
        repository: &RepositoryId,
        from: &[u8],
        to: &[u8],
        within: Duration,
    ) -> anyhow::Result<Streaming<RevisionDiffResponse>> {
        self.authorized_within("RevisionDiff", within, |token| async move {
            let (from, to) = (Bytes::copy_from_slice(from), Bytes::copy_from_slice(to));
            let message = RevisionDiffRequest {
                autoresolve: false,
                query_from: Some(revision_diff_request::QueryFrom::SignatureFrom(from)),
                query_to: Some(revision_diff_request::QueryTo::SignatureTo(to)),
            };
            let request = self.request(message, Some(repository), &token, Some(within))?;
            Ok(ThinClientServiceClient::new(self.channel.clone())
                .revision_diff(request)
                .await?
                .into_inner())
        })
        .await
    }

    /// The content of the blob `hash` of `repository`, as [`Self::fetch_blobs`] reads it.
    #[cfg(test)]
    pub(crate) async fn fetch_blob(&self, repository: &RepositoryId, hash: &[u8]) -> anyhow::Result<Option<Vec<u8>>> {
        let mut blobs = self.fetch_blobs(repository, &[hash.to_vec()]).await?;
        Ok(blobs.pop().flatten())
    }

    /// The metadata of each revision metadata blob of `hashes`, in their order, read over one
    /// [`Self::fetch_blobs`] stream. The zero hash (empty metadata, stored as no blob, never asked
    /// for) and a blob with no entries are an empty [`Meta`]; one is `None` when its blob cannot be
    /// fetched or does not decode ([`metadata::decode`]); a failed fetch gives `None` for every
    /// hash, so a caller never fails on metadata. Each failure is logged.
    pub(crate) async fn revision_metadata(&self, repository: &RepositoryId, hashes: &[Vec<u8>]) -> Vec<Option<Meta>> {
        let stored: Vec<Vec<u8>> = hashes
            .iter()
            .filter(|hash| hash.iter().any(|b| *b != 0))
            .cloned()
            .collect();
        let mut blobs = match self.fetch_blobs(repository, &stored).await {
            Ok(blobs) => blobs.into_iter(),
            Err(e) => {
                tracing::warn!(repository = %to_hex(repository), "lorehub: revision metadata not fetched: {e:#}");
                return vec![None; hashes.len()];
            }
        };
        hashes
            .iter()
            .map(|hash| {
                if hash.iter().all(|b| *b == 0) {
                    return Some(Meta::default());
                }
                let blob = blobs.next().flatten()?;
                match metadata::decode(&blob) {
                    Ok(meta) => Some(meta.unwrap_or_default()),
                    Err(e) => {
                        tracing::warn!(hash = %to_hex(hash), "lorehub: revision metadata Lore cannot read: {e}");
                        None
                    }
                }
            })
            .collect()
    }

    /// The content of each blob of `hashes`, in their order, read over one `Get` stream with an
    /// empty addressing context. loreserver answers in any order, each answer naming its address.
    /// A blob is `None` when loreserver does not hold it (`NOT_FOUND`), holds it in a form lore does
    /// not read ([`lorefragment::decode`]), or fails it alone (logged): another per-item status, a
    /// payload that does not decode or is over the limit, or no answer before the stream ended or
    /// broke after an earlier answer. Opening the stream, a stream broken before any answer and the
    /// deadline fail the call.
    pub(crate) async fn fetch_blobs(
        &self,
        repository: &RepositoryId,
        hashes: &[Vec<u8>],
    ) -> anyhow::Result<Vec<Option<Vec<u8>>>> {
        if hashes.is_empty() {
            return Ok(Vec::new());
        }
        let mut wanted: Vec<&[u8]> = hashes.iter().map(Vec::as_slice).collect();
        wanted.sort_unstable();
        wanted.dedup();
        let wanted = &wanted;
        let answers = self
            .authorized("Get", |token| async move {
                let addresses: Vec<Address> = wanted
                    .iter()
                    .map(|hash| Address {
                        hash: Bytes::copy_from_slice(hash),
                        context: Bytes::new(),
                    })
                    .collect();
                let request = self.request(
                    futures::stream::iter(addresses),
                    Some(repository),
                    &token,
                    Some(self.deadline),
                )?;
                let mut stream = StorageServiceClient::new(self.channel.clone())
                    .get(request)
                    .await?
                    .into_inner();
                let mut answers: HashMap<Vec<u8>, GetResponse> = HashMap::new();
                while answers.len() < wanted.len() {
                    let answer = match stream.message().await {
                        Ok(Some(answer)) => answer,
                        Ok(None) => break,
                        Err(status) if answers.is_empty() => return Err(status),
                        Err(status) => {
                            let code = status.code();
                            tracing::warn!(
                                answered = answers.len(),
                                ?code,
                                "lorehub: Get: the stream broke after an answer: {}",
                                status.message()
                            );
                            break;
                        }
                    };
                    let hash = answer
                        .address
                        .as_ref()
                        .map(|address| address.hash.to_vec())
                        .unwrap_or_default();
                    if wanted.binary_search(&hash.as_slice()).is_ok() {
                        answers.insert(hash, answer);
                    }
                }
                Ok(answers)
            })
            .await?;
        Ok(hashes
            .iter()
            .map(|hash| {
                let Some(answer) = answers.get(hash.as_slice()) else {
                    tracing::warn!(hash = %to_hex(hash), "lorehub: Get: the stream ended before this blob was answered");
                    return None;
                };
                blob_of(hash, answer).unwrap_or_else(|e| {
                    tracing::warn!(hash = %to_hex(hash), "lorehub: a blob Lore cannot read: {e:#}");
                    None
                })
            })
            .collect())
    }

    /// loreserver's version, features, settings and host. `ServerInfo` needs no token and no
    /// partition, so it sends neither and answers whatever state the token cache is in.
    pub(crate) async fn server_info(&self) -> anyhow::Result<ServerInfoResponse> {
        let call = async {
            let mut request = Request::new(ServerInfoRequest {});
            request.set_timeout(self.deadline);
            AdminServiceClient::new(self.channel.clone()).server_info(request).await
        };
        match tokio::time::timeout(self.deadline, call).await {
            Err(_) => anyhow::bail!("lorehub: ServerInfo past its deadline"),
            Ok(Ok(answer)) => Ok(answer.into_inner()),
            Ok(Err(status)) => Err(answered("ServerInfo", &status).into()),
        }
    }

    fn request<M>(
        &self,
        message: M,
        repository: Option<&RepositoryId>,
        token: &Secret,
        timeout: Option<Duration>,
    ) -> Result<Request<M>, tonic::Status> {
        let mut request = Request::new(message);
        if let Some(repository) = repository {
            request
                .metadata_mut()
                .insert_bin(PARTITION_KEY, BinaryMetadataValue::from_bytes(repository));
        }
        let mut bearer = AsciiMetadataValue::try_from(format!("Bearer {}", token.expose()))
            .map_err(|_| tonic::Status::internal("the service token is no valid header value"))?;
        bearer.set_sensitive(true);
        request.metadata_mut().insert("authorization", bearer);
        if let Some(timeout) = timeout {
            request.set_timeout(timeout);
        }
        Ok(request)
    }

    /// [`Self::authorized_within`] the client's deadline.
    async fn authorized<T, F, Fut>(&self, what: &str, call: F) -> anyhow::Result<T>
    where
        F: Fn(Secret) -> Fut,
        Fut: Future<Output = Result<T, tonic::Status>>,
    {
        self.authorized_within(what, self.deadline, call).await
    }

    /// Runs `call` with the cached token, and once more with a renewed one when loreserver answers
    /// `UNAUTHENTICATED`; the whole of it, the mint included, within `within`. A renewed token
    /// refused again is a setup error: the cache answers it without minting until the sweep period.
    async fn authorized_within<T, F, Fut>(&self, what: &str, within: Duration, call: F) -> anyhow::Result<T>
    where
        F: Fn(Secret) -> Fut,
        Fut: Future<Output = Result<T, tonic::Status>>,
    {
        let attempts = async {
            let mut renewed = false;
            loop {
                let token = self.tokens.bearer().await?;
                match call(token.clone()).await {
                    Ok(answer) => return Ok(answer),
                    Err(status) if status.code() == Code::Unauthenticated && !renewed => {
                        self.tokens.reject(&token).await;
                        renewed = true;
                    }
                    Err(status) if status.code() == Code::Unauthenticated => {
                        self.tokens.refuse(&token).await;
                        let refused = format!(
                            "lorehub: {what}: {:?}: {}{}",
                            status.code(),
                            status.message(),
                            causes(&status)
                        );
                        return Err(SetupError(refused).into());
                    }
                    Err(status) => return Err(answered(what, &status).into()),
                }
            }
        };
        tokio::time::timeout(within, attempts)
            .await
            .map_err(|_| anyhow::anyhow!("lorehub: {what} past its deadline"))?
    }
}

#[async_trait]
impl LoreReads for LoreClient {
    async fn branches(&self, repository: &RepositoryId) -> anyhow::Result<Vec<Branch>> {
        let listed = self
            .authorized("BranchList", |token| async move {
                let message = BranchListRequest {
                    creator: None,
                    include_deleted: false,
                };
                let request = self.request(message, Some(repository), &token, Some(self.deadline))?;
                let mut stream = RevisionServiceClient::new(self.channel.clone())
                    .branch_list(request)
                    .await?
                    .into_inner();
                let mut listed = Vec::new();
                while let Some(item) = stream.message().await? {
                    listed.push(item);
                }
                Ok(listed)
            })
            .await?;
        Ok(listed
            .into_iter()
            .filter_map(|item| branch_of(repository, item))
            .collect())
    }

    async fn locks(&self, repository: &RepositoryId) -> anyhow::Result<Vec<Lock>> {
        let locks = self
            .authorized("lock Query", |token| async move {
                let message = QueryRequest {
                    branch: None,
                    owner: None,
                    description: None,
                };
                let request = self.request(message, Some(repository), &token, Some(self.deadline))?;
                Ok(LockServiceClient::new(self.channel.clone())
                    .query(request)
                    .await?
                    .into_inner()
                    .result)
            })
            .await?;
        Ok(locks.into_iter().filter_map(|lock| lock_of(repository, lock)).collect())
    }

    async fn first_parent_line(
        &self,
        repository: &RepositoryId,
        head: Signature,
        stop_at: Signature,
        max: usize,
        budget: &mut Budget,
    ) -> (Vec<Revision>, bool) {
        ancestry::first_parent_line(self, repository, head, stop_at, max, budget).await
    }

    async fn revision_metadata(&self, repository: &RepositoryId, hashes: &[Vec<u8>]) -> Vec<Option<Meta>> {
        LoreClient::revision_metadata(self, repository, hashes).await
    }

    async fn default_branch_id(&self, repository: &RepositoryId) -> anyhow::Result<Option<Vec<u8>>> {
        Ok(self
            .default_branch(repository)
            .await?
            .map(|(id, _)| id)
            .filter(|id| !id.is_empty()))
    }
}

/// One `Get` answer's blob: a per-item status other than `OK` decides it before its fragment is read.
fn blob_of(hash: &[u8], answer: &GetResponse) -> anyhow::Result<Option<Vec<u8>>> {
    if let Some(status) = answer.status.as_ref().filter(|status| status.code != Code::Ok as u32) {
        if status.code == Code::NotFound as u32 {
            return Ok(None);
        }
        let code = Code::from(status.code as i32);
        anyhow::bail!("lorehub: Get {}: {code:?}: {}", to_hex(hash), status.message);
    }
    let fragment = answer
        .fragment
        .ok_or_else(|| anyhow::anyhow!("lorehub: Get {}: an answer without its fragment", to_hex(hash)))?;
    let blob = lorefragment::decode(fragment.flags, fragment.size_content, &answer.payload, MAX_BLOB_SIZE)
        .with_context(|| format!("lorehub: Get {}", to_hex(hash)))?;
    if blob.is_none() {
        tracing::warn!(hash = %to_hex(hash), flags = fragment.flags, "lorehub: a blob stored in a form Lore does not read");
    }
    Ok(blob)
}

/// `status` as the [`Answered`] error of the call `what`.
pub(crate) fn answered(what: &str, status: &tonic::Status) -> Answered {
    Answered {
        code: status.code(),
        message: status.message().to_owned(),
        shown: format!(
            "lorehub: {what}: {:?}: {}{}",
            status.code(),
            status.message(),
            causes(status)
        ),
    }
}

/// The source chain of `status`, each cause after a colon: a transport failure's reason, such as
/// a refused certificate, sits there, not in the message.
fn causes(status: &tonic::Status) -> String {
    let mut shown = String::new();
    let mut cause = std::error::Error::source(status);
    while let Some(e) = cause {
        shown.push_str(&format!(": {e}"));
        cause = e.source();
    }
    shown
}

/// A listed branch, or `None` (logged) when it has no branch or its id is not 16 bytes.
fn branch_of(repository: &RepositoryId, item: BranchListResponse) -> Option<Branch> {
    let Some(branch) = item.branch else {
        tracing::warn!(repository = %to_hex(repository), "lorehub: skipped a BranchList answer with no branch");
        return None;
    };
    if branch.id.len() != 16 {
        tracing::warn!(
            repository = %to_hex(repository),
            id = %to_hex(&branch.id),
            "lorehub: skipped a branch whose id is not 16 bytes"
        );
        return None;
    }
    Some(Branch {
        fork_point: fork_point(&branch),
        id: branch.id.to_vec(),
        name: branch.name,
        head: branch.latest.to_vec(),
    })
}

/// The revision `branch` forked from: `stack[0]`, parent-first, its immediate parent; `None` for an
/// empty stack or an empty signature.
fn fork_point(branch: &lore_wire::lore::model::v1::Branch) -> Option<Vec<u8>> {
    branch
        .stack
        .first()
        .map(|point| point.revision_signature.to_vec())
        .filter(|signature| !signature.is_empty())
}

/// A held lock, or `None` (logged) when it has no resource or its branch id is not 16 bytes.
fn lock_of(repository: &RepositoryId, lock: lore_wire::urc::lock::Lock) -> Option<Lock> {
    let Some(resource) = lock.resource else {
        tracing::warn!(repository = %to_hex(repository), "lorehub: skipped a lock with no resource");
        return None;
    };
    if resource.branch.len() != 16 {
        tracing::warn!(
            repository = %to_hex(repository),
            branch = %to_hex(&resource.branch),
            "lorehub: skipped a lock whose branch id is not 16 bytes"
        );
        return None;
    }
    let locked_at = lock.locked_at.and_then(|at| {
        let micros = micros(at.seconds, at.nanos);
        if micros.is_none() {
            tracing::warn!(repository = %to_hex(repository), seconds = at.seconds, "lorehub: kept a lock without its locked_at, out of range");
        }
        micros
    });
    Some(Lock {
        branch: resource.branch.to_vec(),
        hash: resource.hash.to_vec(),
        path: resource.description,
        owner: lock.owner,
        locked_at,
    })
}

/// The first and last second of years 1 to 9999 since the Unix epoch, the range
/// `reconcile::timestamp` writes.
const MIN_SECONDS: i64 = -62_135_596_800;
const MAX_SECONDS: i64 = 253_402_300_799;

/// A protobuf `Timestamp` in microseconds since the Unix epoch, sub-microsecond digits dropped;
/// `None` outside years 1 to 9999 or with `nanos` outside 0 to 999 999 999.
pub(crate) fn micros(seconds: i64, nanos: i32) -> Option<i64> {
    if !(MIN_SECONDS..=MAX_SECONDS).contains(&seconds) || !(0..1_000_000_000).contains(&nanos) {
        return None;
    }
    Some(seconds * 1_000_000 + i64::from(nanos / 1_000))
}

/// The status loreserver's `GET /health_check` answered at `target` (200 healthy; 503 only with
/// its store check on), within [`HEALTH_DEADLINE`] from the dial on. No token: the endpoint needs none.
pub(crate) async fn health(target: &HealthTarget) -> anyhow::Result<u16> {
    let probe = async {
        let mut connector = Connector {
            tls: target
                .tls
                .as_ref()
                .map(|tls| (TlsConnector::from(tls.config.clone()), tls.server_name.clone())),
        };
        let io = connector.call(target.url.clone()).await?;
        let (mut sender, connection) = hyper::client::conn::http1::handshake::<_, String>(io).await?;
        let host = target
            .url
            .authority()
            .map(|a| a.as_str().to_owned())
            .unwrap_or_default();
        let request = hyper::Request::get(HEALTH_PATH)
            .header(hyper::header::HOST, host)
            .body(String::new())?;
        // The connection is driven until the answer's head arrives, then dropped with it. A server
        // that closes right after answering ends the connection first, with the answer delivered.
        let mut connection = std::pin::pin!(connection);
        let mut answer = std::pin::pin!(sender.send_request(request));
        let answer = tokio::select! {
            answer = &mut answer => answer?,
            ended = &mut connection => {
                ended?;
                answer.await?
            }
        };
        anyhow::Ok(answer.status().as_u16())
    };
    tokio::time::timeout(HEALTH_DEADLINE, probe)
        .await
        .map_err(|_| anyhow::anyhow!("lorehub: {HEALTH_PATH} past its deadline"))?
        .map_err(|e| anyhow::anyhow!("lorehub: {HEALTH_PATH} at {}: {e:#}", target.url))
}

trait Io: AsyncRead + AsyncWrite + Send + Unpin {}

impl<T: AsyncRead + AsyncWrite + Send + Unpin> Io for T {}

/// Dials the endpoint's host and port over TCP, then TLS when the bridge's URL is `https`.
#[derive(Clone)]
struct Connector {
    tls: Option<(TlsConnector, ServerName<'static>)>,
}

impl Service<Uri> for Connector {
    type Response = TokioIo<Box<dyn Io>>;
    type Error = io::Error;
    type Future = Pin<Box<dyn Future<Output = Result<Self::Response, io::Error>> + Send>>;

    fn poll_ready(&mut self, _: &mut Context<'_>) -> Poll<Result<(), io::Error>> {
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, uri: Uri) -> Self::Future {
        let tls = self.tls.clone();
        Box::pin(async move {
            let authority = uri
                .authority()
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no host to dial"))?
                .to_string();
            let tcp = TcpStream::connect(authority).await?;
            tcp.set_nodelay(true)?;
            let io: Box<dyn Io> = match tls {
                Some((connector, name)) => Box::new(connector.connect(name, tcp).await?),
                None => Box::new(tcp),
            };
            Ok(TokioIo::new(io))
        })
    }
}

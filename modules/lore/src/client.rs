//! The bridge's gRPC client to loreserver over one shared channel: `BranchList` and the lock
//! `Query` behind [`LoreReads`], and `Subscribe`. Every call names its repository in
//! `lore-partition-bin` and carries the service token as its bearer; an `UNAUTHENTICATED` answer
//! renews the token and retries the call once, and a renewed token refused again is a setup error
//! the token cache answers until the sweep period has passed. HTTP/2 keepalive pings on the channel
//! notice a dead connection under a stream that stays quiet.

use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use async_trait::async_trait;
use hyper_util::rt::TokioIo;
use lore_wire::lore::notification::notification_service_client::NotificationServiceClient;
use lore_wire::lore::notification::{Event, SubscribeRequest};
use lore_wire::lore::revision::v1::revision_service_client::RevisionServiceClient;
use lore_wire::lore::revision::v1::{BranchListRequest, BranchListResponse};
use lore_wire::urc::lock::lock_service_client::LockServiceClient;
use lore_wire::urc::lock::QueryRequest;
use rustls::pki_types::ServerName;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tonic::codegen::http::Uri;
use tonic::codegen::{Bytes, Service};
use tonic::metadata::{AsciiMetadataValue, BinaryMetadataValue};
use tonic::transport::{Channel, Endpoint};
use tonic::{Code, Request, Streaming};

use crate::bridge::{BridgeConfig, Secret};
use crate::reconcile::{Branch, Lock, LoreReads, READ_DEADLINE};
use crate::service::to_hex;
use crate::store::RepositoryId;
use crate::token::{SetupError, TokenCache};

/// The request metadata loreserver reads a call's repository from.
pub(crate) const PARTITION_KEY: &str = "lore-partition-bin";

/// How often the channel pings loreserver, idle or not, and how long it waits for the answer
/// before it drops the connection and every stream on it.
pub(crate) const KEEPALIVE_INTERVAL: Duration = Duration::from_secs(30);
pub(crate) const KEEPALIVE_TIMEOUT: Duration = Duration::from_secs(10);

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
            .ok_or_else(|| anyhow::anyhow!("lore bridge: {} has no host", config.url))?;
        // Built with any tonic TLS feature, tonic's connector refuses an https URI that has no tonic
        // TLS config (tonic 0.14.9 src/transport/channel/service/connector.rs:79-93); TLS is ours, so
        // the endpoint dials the plain URI. The origin is the configured URL: every request carries
        // its scheme and authority, not the plain URI's (tonic's AddOrigin rewrites each request).
        let plain: Uri = format!("http://{authority}").parse()?;
        let connector = Connector {
            tls: config.tls.as_ref().map(|tls| (TlsConnector::from(tls.config.clone()), tls.server_name.clone())),
        };
        let channel = Endpoint::from(plain)
            .origin(config.url.clone())
            .connect_timeout(connect)
            .http2_keep_alive_interval(KEEPALIVE_INTERVAL)
            .keep_alive_timeout(KEEPALIVE_TIMEOUT)
            .keep_alive_while_idle(true)
            .connect_with_connector_lazy(connector);
        Ok(LoreClient { channel, tokens, deadline })
    }

    /// The event stream of `repository`, once loreserver answered its headers. Only the wait for
    /// the headers has the deadline; the stream itself has none.
    pub(crate) async fn subscribe(&self, repository: &RepositoryId) -> anyhow::Result<Streaming<Event>> {
        self.authorized("Subscribe", |token| async move {
            let message = SubscribeRequest { repository: Bytes::copy_from_slice(repository) };
            let request = self.request(message, repository, &token, None)?;
            Ok(NotificationServiceClient::new(self.channel.clone()).subscribe(request).await?.into_inner())
        })
        .await
    }

    fn request<M>(
        &self,
        message: M,
        repository: &RepositoryId,
        token: &Secret,
        timeout: Option<Duration>,
    ) -> Result<Request<M>, tonic::Status> {
        let mut request = Request::new(message);
        request.metadata_mut().insert_bin(PARTITION_KEY, BinaryMetadataValue::from_bytes(repository));
        let mut bearer = AsciiMetadataValue::try_from(format!("Bearer {}", token.expose()))
            .map_err(|_| tonic::Status::internal("the service token is no valid header value"))?;
        bearer.set_sensitive(true);
        request.metadata_mut().insert("authorization", bearer);
        if let Some(timeout) = timeout {
            request.set_timeout(timeout);
        }
        Ok(request)
    }

    /// Runs `call` with the cached token, and once more with a renewed one when loreserver answers
    /// `UNAUTHENTICATED`; the whole of it, the mint included, within the deadline. A renewed token
    /// refused again is a setup error: the cache answers it without minting until the sweep period.
    async fn authorized<T, F, Fut>(&self, what: &str, call: F) -> anyhow::Result<T>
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
                        let refused = format!("lore: {what}: {:?}: {}{}", status.code(), status.message(), causes(&status));
                        return Err(SetupError(refused).into());
                    }
                    Err(status) => anyhow::bail!("lore: {what}: {:?}: {}{}", status.code(), status.message(), causes(&status)),
                }
            }
        };
        tokio::time::timeout(self.deadline, attempts)
            .await
            .map_err(|_| anyhow::anyhow!("lore: {what} past its deadline"))?
    }
}

#[async_trait]
impl LoreReads for LoreClient {
    async fn branches(&self, repository: &RepositoryId) -> anyhow::Result<Vec<Branch>> {
        let listed = self
            .authorized("BranchList", |token| async move {
                let message = BranchListRequest { creator: None, include_deleted: false };
                let request = self.request(message, repository, &token, Some(self.deadline))?;
                let mut stream = RevisionServiceClient::new(self.channel.clone()).branch_list(request).await?.into_inner();
                let mut listed = Vec::new();
                while let Some(item) = stream.message().await? {
                    listed.push(item);
                }
                Ok(listed)
            })
            .await?;
        Ok(listed.into_iter().filter_map(|item| branch_of(repository, item)).collect())
    }

    async fn locks(&self, repository: &RepositoryId) -> anyhow::Result<Vec<Lock>> {
        let locks = self
            .authorized("lock Query", |token| async move {
                let message = QueryRequest { branch: None, owner: None, description: None };
                let request = self.request(message, repository, &token, Some(self.deadline))?;
                Ok(LockServiceClient::new(self.channel.clone()).query(request).await?.into_inner().result)
            })
            .await?;
        Ok(locks.into_iter().filter_map(|lock| lock_of(repository, lock)).collect())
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
        tracing::warn!(repository = %to_hex(repository), "lore: skipped a BranchList answer with no branch");
        return None;
    };
    if branch.id.len() != 16 {
        tracing::warn!(
            repository = %to_hex(repository),
            id = %to_hex(&branch.id),
            "lore: skipped a branch whose id is not 16 bytes"
        );
        return None;
    }
    Some(Branch { id: branch.id.to_vec(), name: branch.name, head: branch.latest.to_vec() })
}

/// A held lock, or `None` (logged) when it has no resource or its branch id is not 16 bytes.
fn lock_of(repository: &RepositoryId, lock: lore_wire::urc::lock::Lock) -> Option<Lock> {
    let Some(resource) = lock.resource else {
        tracing::warn!(repository = %to_hex(repository), "lore: skipped a lock with no resource");
        return None;
    };
    if resource.branch.len() != 16 {
        tracing::warn!(
            repository = %to_hex(repository),
            branch = %to_hex(&resource.branch),
            "lore: skipped a lock whose branch id is not 16 bytes"
        );
        return None;
    }
    let locked_at = lock.locked_at.and_then(|at| {
        let micros = micros(at.seconds, at.nanos);
        if micros.is_none() {
            tracing::warn!(repository = %to_hex(repository), seconds = at.seconds, "lore: kept a lock without its locked_at, out of range");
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

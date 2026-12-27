//! A connection to a loreserver over Lore's own crates, which this crate wraps completely: no Lore
//! type is in its interface. Stores are in memory; nothing is read from or written to the home or
//! the working directory, and the credentials are the caller's token alone.
//!
//! Lore acts on the process in these ways:
//! - `lore-base` is the global allocator of every binary that links it, with no feature to turn it
//!   off; `LORE_ALLOCATOR=system` in the environment selects the system allocator instead.
//! - The first [`Server::open`] starts Lore's network runtime and its heap thread, at most
//!   [`LORE_THREADS`] threads in its pools; work polled here runs on the caller's runtime.
//! - On Unix the first open raises the soft limit of open files (up to the hard one).
//! - Its log callback is never set, so it logs nothing.
//! - The `LORE_*` variables its crates read are refused by name ([`Error::Environment`]).
//! - Cargo unifies features over a binary, so linking Lore turns on reqwest's OS trust store, HTTP/2
//!   and system proxy, which `outbound::http_builder` turns off again for our own clients, and
//!   tracing's `release_max_level_debug`, which compiles every TRACE log out of a release build.
//!
//! TLS (`lores://`) trusts the bundled webpki roots and the OS trust store together. Lore's crates
//! take no CA from a caller: the QUIC client's `CertificateSettings::custom_ca` is always `None` and
//! the gRPC client has no such setting. A private CA therefore has to be in the OS trust store, or in
//! the file `SSL_CERT_FILE` names in its place, and always beside the webpki roots, never alone.

mod change;
mod compare;
mod create;
mod line;
mod merge;
mod push;
mod replay;
mod stored;

use std::fmt;
use std::panic;
use std::path::PathBuf;
use std::sync::{Arc, Once, OnceLock};
use std::time::Duration;

use lore_base::env::CallEnvironment;
use lore_base::runtime::LORE_CONTEXT;
use lore_base::types::{Hash, Partition};
use lore_revision::interface::{ExecutionContext, LoreGlobalArgs, LoreString};
use lore_revision::protocol::RemoteEndpoint;
use lore_revision::relay::EventDispatcher;
use lore_revision::repository::{
    InMemoryContext, RepositoryContext, RepositoryContextCreationArgs, RepositoryWriteToken,
};
use lore_revision::state::State;
use lore_storage::local::immutable_store::{create, ImmutableStoreCreateOptions, ImmutableStoreSettings};
use lore_storage::local::mutable_store::{LocalMutableStore, MutableStoreSettings};
use lore_storage::{ImmutableStore, LocalMutableStoreError};
use lore_transport::{Connection, ProtocolError, Revision, SessionPool};

pub use change::{Action, Change, ChangeError, Contents, FileChange, Reason, Refusal};
pub use create::{CreateError, NewBranch};
pub use line::{LineChange, LineError};
pub use merge::{BuildError, Built, Clash, ClashKind, Merge};
pub use push::{Landed, Lock, Push, PushError, PushRefusal};
pub use replay::{Direction, Original, Replay, ReplayError, Replayed};
pub use stored::STORED_CHECK_WITHIN;

/// The threads of Lore's pools together, its smallest working size.
const LORE_THREADS: usize = 8;

/// How long Lore keeps a connection no [`Repository`] uses.
const IDLE_CONNECTION: Duration = Duration::from_secs(60);

/// The variables Lore v0.16.0 reads outside a call's own environment, but for `LORE_ALLOCATOR` and
/// `LORE_MEMORY_STATS`, which act before `main`, and `LORE_KEEP_TEST_DATA` of its test helpers.
const REFUSED_VARIABLES: &[&str] = &[
    "LORE_BLOCKING_THREADS",
    "LORE_CACHE_GETS",
    "LORE_COMPRESSION_LEVEL",
    "LORE_COMPUTE_THREADS",
    "LORE_CORE_TIMER",
    "LORE_FRAGMENT_BUDGET_MIB",
    "LORE_FUSE_RECORD_DIR",
    "LORE_GENERATE_RETRY_RATE",
    "LORE_GRPC_PORT",
    "LORE_HTTP2_KEEP_ALIVE_INTERVAL",
    "LORE_HTTP2_KEEP_ALIVE_TIMEOUT",
    "LORE_IMMUTABLE_NO_OODLE_MIGRATION",
    "LORE_IMMUTABLE_STORE_VERIFY_WRITE",
    "LORE_IO_BACKEND",
    "LORE_IO_IOCP_REAPERS",
    "LORE_IO_POOL_THREADS",
    "LORE_IO_POOL_WAIT_WEIGHT",
    "LORE_MAX_THREADS",
    "LORE_MISS_FRAGMENT_WRITES",
    "LORE_NET_THREADS",
    "LORE_P4_CHANGELIST",
    "LORE_QUIC_CONGESTION_ALGORITHM",
    "LORE_REFUSE_FRAGMENT_WRITES",
    "LORE_STORE_RETAIN",
    "LORE_THROTTLE_COPIES",
    "LORE_TREE_PREFETCH_DEPTH",
    "LORE_UDS_SOCKET",
    "LORE_USER_AGENT",
    "LORE_USER_AGENT_PRODUCT",
    "LORE_VIRTUAL_FILE_LOG",
    "LORE_WORKER_THREADS",
];

/// Why a call failed; the text never holds the token.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// A variable that would change how Lore's crates act is set.
    #[error("{0} is set, which Lore's crates would act on")]
    Environment(&'static str),
    #[error("not a loreserver address: {0}")]
    Address(String),
    /// loreserver refused the token.
    #[error("loreserver refused the token: {0}")]
    Refused(String),
    #[error("not found: {0}")]
    NotFound(String),
    #[error("loreserver failed or is not reachable: {0}")]
    Unavailable(String),
}

/// Whose token a connection carries. Lore shares connections by address and label and replaces the
/// token of a shared one, so the label Lore gets names the token too: no two tokens share a connection.
#[derive(Clone)]
pub struct Credentials {
    label: String,
    token: String,
}

impl Credentials {
    /// `label` is any text that is not empty; it names the holder in Lore's own messages.
    pub fn new(label: impl Into<String>, token: impl Into<String>) -> Result<Credentials, Error> {
        let (label, token) = (label.into(), token.into());
        // Lore looks an empty label or token up in the login store of the home directory.
        if label.is_empty() || token.is_empty() {
            return Err(Error::Refused("an empty label or token".to_owned()));
        }
        let digest = lore_storage::hash::hash_slice(token.as_bytes());
        Ok(Credentials {
            label: format!("{label}#{digest}"),
            token,
        })
    }
}

impl fmt::Debug for Credentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Credentials")
            .field("label", &self.label)
            .finish_non_exhaustive()
    }
}

/// A loreserver.
#[derive(Clone, Debug)]
pub struct Server {
    url: String,
}

impl Server {
    /// `url` is `lore://<host>:<port>`, or `lores://` for TLS (what it trusts: the crate
    /// doc). Opens nothing.
    pub fn new(url: &str) -> Result<Server, Error> {
        let address = url.strip_prefix("lore://").or_else(|| url.strip_prefix("lores://"));
        let port = address
            .and_then(|address| address.rsplit_once(':'))
            .filter(|(host, _)| !host.is_empty() && !host.contains(['/', '@']))
            .and_then(|(_, port)| port.parse::<u16>().ok());
        if port.is_none() {
            return Err(Error::Address(url.to_owned()));
        }
        Ok(Server { url: url.to_owned() })
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    /// Opens `repository` with `credentials`, over a connection Lore may already hold for them.
    pub async fn open(&self, repository: [u8; 16], credentials: Credentials) -> Result<Repository, Error> {
        if let Some(name) = refused_variable(&|name| std::env::var_os(name).is_some()) {
            return Err(Error::Environment(name));
        }
        prepare();
        let Credentials { label, token } = credentials;
        let globals = LoreGlobalArgs {
            identity: LoreString::from(label.as_str()),
            access_token: LoreString::from(token.as_str()),
            in_memory: 1,
            ..Default::default()
        };
        let context = keeping_panic_hook(|| ExecutionContext::new_client(globals, EventDispatcher::no_dispatch()))
            .with_environment(CallEnvironment::default());
        let context = Arc::new(context);
        let id = Partition::from(repository);
        let endpoint = RemoteEndpoint::new(self.url.clone(), Some(&label));
        let opening = async {
            let remote = endpoint.connection(id).await.map_err(|e| error(e, &token))?;
            let internal = |e: &dyn fmt::Display| Error::Unavailable(without(&token, &e.to_string()));
            let immutable = create(
                None::<PathBuf>,
                ImmutableStoreCreateOptions::none(),
                false,
                ImmutableStoreSettings::default(),
            )
            .await
            .map_err(|e| internal(&e))?;
            context_of(remote, id, immutable).await.map_err(|e| internal(&e))
        };
        let lore = LORE_CONTEXT.scope(context.clone(), opening).await?;
        Ok(Repository {
            lore: Arc::new(lore),
            context,
            token,
        })
    }
}

/// A context over `remote` and `immutable` whose store of branches is in memory, empty and its own.
async fn context_of(
    remote: Arc<Connection>,
    id: Partition,
    immutable: Arc<dyn ImmutableStore>,
) -> Result<RepositoryContext, LocalMutableStoreError> {
    let mutable = LocalMutableStore::new(None::<PathBuf>, MutableStoreSettings::default(), immutable.clone()).await?;
    let context = RepositoryContext::new(RepositoryContextCreationArgs {
        paths: None,
        immutable_store: immutable,
        mutable_store: Arc::new(mutable),
        id,
        instance_id: Default::default(),
        remote: Ok(remote),
        filter: Arc::default(),
        filesystem_provider: None,
    });
    // Without it the connection keeps the storage sessions of every repository opened on it.
    Ok(context
        .holding_its_sessions()
        .with_write_token(RepositoryWriteToken::in_memory(&InMemory)))
}

struct InMemory;

impl InMemoryContext for InMemory {}

/// An open repository, whose calls all carry the token it was opened with.
pub struct Repository {
    lore: Arc<RepositoryContext>,
    context: Arc<ExecutionContext>,
    token: String,
}

/// A branch as loreserver holds it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Branch {
    pub id: [u8; 16],
    pub head: [u8; 32],
}

impl Repository {
    /// The live branch named `name` with its head, read from loreserver; a deleted one is
    /// [`Error::NotFound`].
    pub async fn branch_head(&self, name: &str) -> Result<Branch, Error> {
        self.live_branch(None, Some(name)).await
    }

    /// [`Repository::branch_head`] of the branch with the id `id`.
    pub async fn branch(&self, id: [u8; 16]) -> Result<Branch, Error> {
        self.live_branch(Some(id), None).await
    }

    async fn live_branch(&self, id: Option<[u8; 16]>, name: Option<&str>) -> Result<Branch, Error> {
        let reading = async {
            let revisions = self.remote_revisions().await?;
            let found = revisions.branch_query(id.map(Into::into), name).await;
            found.map_err(|e| error(e, &self.token))
        };
        let branch = LORE_CONTEXT.scope(self.context.clone(), reading).await?;
        if branch.deleted {
            return Err(Error::NotFound(format!("{} is deleted", branch.id)));
        }
        Ok(Branch {
            id: branch.id.into(),
            head: branch.latest.into(),
        })
    }
}

/// The [`Error`] of any of Lore's error sets, which share no trait that tells their variants.
macro_rules! failure {
    ($repository:expr, $what:literal, $e:expr) => {{
        let e = $e;
        let text = $crate::without(&$repository.token, &format!("{}: {e}", $what));
        if e.is_not_authorized() || e.is_not_authenticated() {
            $crate::Error::Refused(text)
        } else if e.is_not_found() || e.is_address_not_found() {
            $crate::Error::NotFound(text)
        } else {
            $crate::Error::Unavailable(text)
        }
    }};
}
use failure;

impl Repository {
    async fn remote_revisions(&self) -> Result<Arc<dyn Revision>, Error> {
        let opening = async { self.lore.remote().await?.revision(self.lore.id).await };
        opening.await.map_err(|e| error(e, &self.token))
    }

    /// Sessions of the repository's storage on loreserver.
    async fn sessions(&self) -> Result<Arc<SessionPool>, Error> {
        let caller = self.context.globals().correlation_id.as_str();
        let opening = async {
            self.lore
                .remote()
                .await?
                .unpinned_session_pool(self.lore.id, caller)
                .await
        };
        opening.await.map_err(|e| error(e, &self.token))
    }

    async fn state(&self, revision: Hash) -> Result<Arc<State>, Error> {
        State::deserialize(self.lore.clone(), revision)
            .await
            .map_err(|e| failure!(self, "a revision", e))
    }
}

fn refused_variable(is_set: &dyn Fn(&str) -> bool) -> Option<&'static str> {
    REFUSED_VARIABLES.iter().copied().find(|name| is_set(name))
}

/// Sizes Lore's pools and starts the closing of idle connections, once per process.
fn prepare() {
    static CLOSING: OnceLock<Box<dyn std::any::Any + Send + Sync>> = OnceLock::new();
    CLOSING.get_or_init(|| {
        lore_base::runtime::set_thread_limit(LORE_THREADS);
        lore_base::log::set_log_level(lore_base::log::LoreLogLevel::Error);
        Box::new(lore_transport::connection::close_idle_connections(IDLE_CONNECTION))
    });
}

/// Runs `first` and, the first time, puts back the panic hook that a debug build of Lore replaces.
fn keeping_panic_hook<T>(first: impl FnOnce() -> T) -> T {
    static HOOK: Once = Once::new();
    let mut first = Some(first);
    let mut made = None;
    HOOK.call_once(|| {
        let hook = panic::take_hook();
        made = first.take().map(|first| first());
        panic::set_hook(hook);
    });
    match (made, first) {
        (Some(made), _) => made,
        (None, Some(first)) => first(),
        (None, None) => unreachable!("either the first call ran it or it is still here"),
    }
}

fn error(e: ProtocolError, token: &str) -> Error {
    let text = without(token, &e.to_string());
    if e.is_not_authorized() || e.is_not_authenticated() {
        Error::Refused(text)
    } else if e.is_not_found() || e.is_address_not_found() {
        Error::NotFound(text)
    } else {
        Error::Unavailable(text)
    }
}

/// `text` with `token` cut out.
fn without(token: &str, text: &str) -> String {
    text.replace(token, "<token>")
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;

#[cfg(test)]
#[path = "live_support.rs"]
mod live_support;

#[cfg(test)]
#[path = "live_tests.rs"]
mod live_tests;

#[cfg(test)]
#[path = "live_squash_tests.rs"]
mod live_squash_tests;

#[cfg(test)]
#[path = "live_change_tests.rs"]
mod live_change_tests;

#[cfg(test)]
#[path = "live_stored_tests.rs"]
mod live_stored_tests;

#[cfg(test)]
#[path = "live_branch_tests.rs"]
mod live_branch_tests;

#[cfg(test)]
#[path = "live_update_tests.rs"]
mod live_update_tests;

#[cfg(test)]
#[path = "live_replay_tests.rs"]
mod live_replay_tests;

#[cfg(test)]
#[path = "live_line_tests.rs"]
mod live_line_tests;

#[cfg(test)]
#[path = "live_measure.rs"]
mod live_measure;

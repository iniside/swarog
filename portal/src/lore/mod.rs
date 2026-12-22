//! The portal's gRPC client to loreserver: lazily dialed channels ([`channel`]: TLS for
//! `https`, verified against the configured CA file or the OS trust store; h2c for `http`), every
//! call bounded by [`Timeouts`] (D5b) and answered as a [`LoreError`] that maps to a page (D6).
//! Every call carries `authorization: Bearer <token>`; a call on one repository also carries
//! `lore-partition-bin`, the repository's 16-byte id. [`browse`] binds the calls to a session:
//! every call with the repository's token (the lists come from the gateway, [`crate::gateway`]).
//! [`content`] reads a small file's content through its fragments (D7), [`transfer`] streams one of any size; [`history`] reads
//! revisions, diffs and a branch's history; [`linked`] decides what of a linked
//! repository a stream shows (only its link); [`locks`] reads, takes and releases file locks. Every listing keeps at most [`LISTING_CAP`] entries.

pub(crate) mod browse;
mod channel;
pub(crate) mod content;
#[cfg(test)]
pub(crate) mod fake_lore;
mod fragments;
pub(crate) mod history;
pub(crate) mod linked;
pub(crate) mod locks;
#[cfg(test)]
mod tests;
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "no route reads through it before Raw and Download do (SWG-730)")
)]
pub(crate) mod transfer;

use std::future::Future;
use std::path::Path;
use std::sync::atomic::AtomicUsize;
use std::time::Duration;

use lore_wire::lore::model::v1::Branch;
use lore_wire::lore::repository::v1::repository_get_request::Query as RepositoryQuery;
use lore_wire::lore::repository::v1::repository_service_client::RepositoryServiceClient;
use lore_wire::lore::repository::v1::RepositoryGetRequest;
use lore_wire::lore::revision::v1::revision_service_client::RevisionServiceClient;
use lore_wire::lore::revision::v1::{BranchGetRequest, BranchListRequest};
use lore_wire::lore::thin_client::v1::revision_tree_response::Payload;
use lore_wire::lore::thin_client::v1::thin_client_service_client::ThinClientServiceClient;
use lore_wire::lore::thin_client::v1::{revision_tree_request, RevisionTreeRequest, TreeNode, TreeRevision};
use tonic::codegen::Bytes;
use tonic::metadata::{AsciiMetadataValue, BinaryMetadataValue};
use tonic::transport::Channel;
use tonic::{Code, Request, Status};
use url::Url;

use self::linked::{Kind, Link, Partitions};
use crate::auth::Timeouts;
use crate::languages::{Tally, Walk};

pub(crate) use lore_wire::lore::revision::v1::branch_get_request::Query as BranchQuery;

/// The request metadata loreserver reads a call's repository from.
pub(crate) const PARTITION_KEY: &str = "lore-partition-bin";

/// The most entries the portal keeps of one listing (repositories, branches, one tree level,
/// D11 Q9); it stops reading the stream there and marks the listing cut.
pub(crate) const LISTING_CAP: usize = 1000;

/// The most messages [`Lore::find`] reads of one level's stream before it gives up. D11 Q9 caps what
/// a listing shows, not which node a direct URL reaches, so a lookup reads past [`LISTING_CAP`], but
/// not without end: past this many it answers [`Lookup::TooLarge`].
pub(crate) const SCAN_BOUND: usize = 1_000_000;

/// The longest [`Lore::find`] reads one level's stream, counted from loreserver's answer to the call,
/// before it gives up with [`Lookup::TooLarge`], however the stream went until then. It is shorter
/// than the request bound (10 s in [`Timeouts::DEFAULT`]) so a level too large to read in time ends as
/// too large to search; under the request bound alone it would end as a loreserver that does not
/// answer, the retry page, and a retry would read the same level again.
pub(crate) const SCAN_TIME: Duration = Duration::from_secs(5);

/// A listing read up to [`LISTING_CAP`] entries; `cut` when the server had more.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Listing<T> {
    pub(crate) entries: Vec<T>,
    pub(crate) cut: bool,
}

impl<T> Default for Listing<T> {
    fn default() -> Self {
        Listing {
            entries: Vec::new(),
            cut: false,
        }
    }
}

impl<T> Listing<T> {
    /// Keeps `entry`, or, when the listing already holds [`LISTING_CAP`], marks it cut and answers
    /// false: the caller stops reading, and dropping the stream cancels the call.
    pub(crate) fn keep(&mut self, entry: T) -> bool {
        if self.entries.len() >= LISTING_CAP {
            self.cut = true;
            return false;
        }
        self.entries.push(entry);
        true
    }
}

/// A repository's id: Lore's 16 bytes, shown as 32 lowercase hex digits (its authz resource).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct RepositoryId(pub(crate) [u8; 16]);

impl RepositoryId {
    /// The id written as 32 lowercase hex digits; anything else is no id.
    pub(crate) fn parse(hex: &str) -> Option<RepositoryId> {
        if hex.len() != 32 || !hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
            return None;
        }
        let mut id = [0u8; 16];
        for (i, byte) in id.iter_mut().enumerate() {
            *byte = u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).ok()?;
        }
        Some(RepositoryId(id))
    }

    /// The id as 32 lowercase hex digits.
    pub(crate) fn hex(&self) -> String {
        self.0.iter().map(|b| format!("{b:02x}")).collect()
    }
}

/// A repository the caller may read, as `lorehub.list` or `lorehub.publicList` answered it; a row whose
/// description and default branch lorehub does not keep (a CLI or admin create) has them empty until
/// `RepositoryGet` fills them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ListedRepository {
    pub(crate) id: RepositoryId,
    pub(crate) name: String,
    /// Lorehub's description: none when it never set one (only then does a page show loreserver's), empty when
    /// cleared.
    pub(crate) description: Option<String>,
    pub(crate) default_branch: String,
    /// The topics lorehub keeps, in the order given.
    pub(crate) topics: Vec<String>,
    /// When lorehub registered the repository, RFC3339 in UTC; none from a repository's own record.
    pub(crate) registered_at: Option<String>,
    /// The anonymous client may read it too (its row says Public).
    pub(crate) public: bool,
    /// The caller's lorehub actions there as `lorehub.list` answered them; empty on a row only the public
    /// list or a repository's own record named.
    pub(crate) actions: Vec<String>,
    /// When lorehub last heard a push there, RFC3339 in UTC.
    pub(crate) last_push_at: Option<String>,
    /// The handle of that push's user.
    pub(crate) last_push_handle: Option<String>,
    /// The locks held there as lorehub last saw them.
    pub(crate) locks: Option<u32>,
    /// How many users starred it and how many watch it; 0 from a repository's own record.
    pub(crate) stars: u32,
    pub(crate) watchers: u32,
}

impl ListedRepository {
    /// Whether the caller holds `admin` or `owner` there: the Settings tab is theirs.
    pub(crate) fn manages(&self) -> bool {
        self.actions.iter().any(|action| action == "admin" || action == "owner")
    }

    /// Whether the caller holds `owner` there: `lorehub.delete` needs it, so the danger zone is theirs.
    pub(crate) fn owns(&self) -> bool {
        self.actions.iter().any(|action| action == "owner")
    }

    /// Whether the caller holds `set-protected` there: `lorehub.protect` needs it, so the Branch
    /// protection panel is theirs.
    pub(crate) fn protects(&self) -> bool {
        self.actions.iter().any(|action| action == "set-protected")
    }

    /// Whether the caller holds `write` there: loreserver's lock and push need it.
    pub(crate) fn writes(&self) -> bool {
        self.actions.iter().any(|action| action == "write")
    }

    /// The caller's access there as the pages label it, the highest of `owner`, `admin`, `write` and `read`
    /// they hold; `read` for a row with none of them (a repository only the public list named).
    pub(crate) fn access(&self) -> &'static str {
        ["owner", "admin", "write"]
            .into_iter()
            .find(|level| self.actions.iter().any(|action| action == level))
            .unwrap_or("read")
    }
}

/// Which folder `RevisionTree` reads: the direct children of `path_prefix` (the root when unset)
/// in the revision whose signature is `revision`, with each node's last revision when
/// `last_revision` is set. One folder level per request (D11 Q9). A query names a revision, never a
/// branch tip: loreserver resolves a tip anew for each request, so the requests of one page would
/// read different trees when a push lands between them.
#[derive(Clone, Debug, Default)]
pub(crate) struct TreeQuery {
    pub(crate) revision: Bytes,
    pub(crate) path_prefix: Option<String>,
    pub(crate) last_revision: bool,
}

/// Whether `signature` names no revision: loreserver answers the `latest` of a branch nothing was
/// pushed to with 32 zero bytes (lore-revision `load_latest`) and refuses the tree of a zeroed
/// revision; an empty signature names none either.
pub(crate) fn unpushed(signature: &[u8]) -> bool {
    signature.iter().all(|byte| *byte == 0)
}

/// One entry of a tree level: a node of this repository, or a link mount (D11 Q16).
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum TreeEntry {
    Node(TreeNode),
    Link(Link),
}

/// One folder level as `RevisionTree` streamed it: the entries in order (at most [`LISTING_CAP`])
/// and the revisions of this repository the nodes' `last_revision_index` point at.
#[derive(Clone, Debug, Default)]
pub(crate) struct Tree {
    pub(crate) listing: Listing<TreeEntry>,
    pub(crate) revisions: Vec<TreeRevision>,
}

/// What [`Lore::find`] made of a folder level.
#[derive(Debug)]
pub(crate) enum Lookup {
    /// The first node of this repository in the level that matched.
    Found(TreeNode),
    /// The level was read whole and no node of this repository matched.
    Missing,
    /// No node matched within the level's first [`Lore::scan_bound`] messages, or the lookup's
    /// scan time ([`Lore::find`]) ran out after loreserver answered the call.
    TooLarge,
}

/// Why a loreserver call gave no answer, by the page it maps to (D6).
#[derive(Debug, thiserror::Error)]
pub(crate) enum LoreError {
    /// `PERMISSION_DENIED` or `NOT_FOUND`: one answer for both, so a page is no existence oracle.
    #[error("loreserver: not found or not permitted")]
    NotFound,
    /// The call outlived its bound, or loreserver said `DEADLINE_EXCEEDED`: the retry page.
    #[error("loreserver did not answer in time")]
    Timeout,
    /// `UNAVAILABLE`, a failed dial included: the retry page.
    #[error("loreserver is unavailable: {0}")]
    Unavailable(String),
    /// Any other status.
    #[error("loreserver answered {code:?}: {message}")]
    Failed { code: Code, message: String },
}

impl From<Status> for LoreError {
    fn from(status: Status) -> Self {
        match status.code() {
            Code::PermissionDenied | Code::NotFound => {
                tracing::warn!("loreserver answered {:?}: {}", status.code(), status.message());
                LoreError::NotFound
            }
            Code::DeadlineExceeded => LoreError::Timeout,
            Code::Unavailable => LoreError::Unavailable(status.message().to_string()),
            code => LoreError::Failed {
                code,
                message: status.message().to_string(),
            },
        }
    }
}

/// How many connections [`transfer`] spreads its streams over. The portal runs up to 192 transfers at
/// once, and hyper's server allows 200 streams on one connection by default.
const TRANSFER_CONNECTIONS: usize = 4;

/// The client: its channels, each dialed on first use, and the bound of each call.
pub(crate) struct Lore {
    channel: Channel,
    /// The connections of [`transfer`] alone: a page read shares none of its flow control with a download.
    transfers: Vec<Channel>,
    next_transfer: AtomicUsize,
    request: Duration,
    /// The most messages [`Lore::find`] reads of one level: [`SCAN_BOUND`], smaller in tests.
    pub(crate) scan_bound: usize,
    /// How long [`Lore::find`] reads once loreserver has answered the call: [`SCAN_TIME`], at most
    /// half the request bound, so a level that opens in the first half is judged by its scan.
    scan_time: Duration,
}

impl Lore {
    /// A client of the loreserver at `url` (`http` or `https`); an `https` one is verified
    /// against the certificates of `ca_file` when given, else the OS trust store. Each call is
    /// bounded by `timeouts.request`, its dial by `timeouts.connect`. Needs a runtime.
    pub(crate) fn new(url: &Url, ca_file: Option<&Path>, timeouts: Timeouts) -> anyhow::Result<Lore> {
        let channel = channel::connect(url, ca_file, timeouts.connect)?;
        let transfers = (0..TRANSFER_CONNECTIONS)
            .map(|_| channel::connect(url, ca_file, timeouts.connect))
            .collect::<anyhow::Result<_>>()?;
        let scan_time = SCAN_TIME.min(timeouts.request / 2);
        Ok(Lore {
            channel,
            transfers,
            next_transfer: AtomicUsize::new(0),
            request: timeouts.request,
            scan_bound: SCAN_BOUND,
            scan_time,
        })
    }

    /// `repository`'s own record (`RepositoryGet` by id) read with `token`, that repository's: its
    /// name, description and default branch. No record answers not found.
    pub(crate) async fn repository(
        &self,
        repository: &RepositoryId,
        token: &str,
    ) -> Result<ListedRepository, LoreError> {
        let query = RepositoryQuery::Id(Bytes::copy_from_slice(&repository.0));
        let request = self.request(RepositoryGetRequest { query: Some(query) }, None, token)?;
        let mut client = RepositoryServiceClient::new(self.channel.clone());
        let id = *repository;
        self.bounded(async move {
            let answer = client.repository_get(request).await?.into_inner();
            let found = answer
                .repository
                .ok_or_else(|| Status::not_found("RepositoryGet answered no repository"))?;
            Ok(ListedRepository {
                id,
                name: found.name,
                description: Some(found.description),
                default_branch: found.default_branch_name,
                topics: Vec::new(),
                registered_at: None,
                public: false,
                actions: Vec::new(),
                last_push_at: None,
                last_push_handle: None,
                locks: None,
                stars: 0,
                watchers: 0,
            })
        })
        .await
    }

    /// The live branches of `repository`, read up to [`LISTING_CAP`].
    pub(crate) async fn branches(&self, repository: &RepositoryId, token: &str) -> Result<Listing<Branch>, LoreError> {
        let message = BranchListRequest {
            creator: None,
            include_deleted: false,
        };
        let request = self.request(message, Some(repository), token)?;
        let mut client = RevisionServiceClient::new(self.channel.clone());
        self.bounded(async move {
            let mut stream = client.branch_list(request).await?.into_inner();
            let mut branches = Listing::default();
            while let Some(answer) = stream.message().await? {
                let Some(branch) = answer.branch else { continue };
                if !branches.keep(branch) {
                    break;
                }
            }
            Ok(branches)
        })
        .await
    }

    /// The branch of `repository` that `query` names; an answer with no branch is a failure, not a not found:
    /// loreserver answers a branch it does not have with `NOT_FOUND`.
    pub(crate) async fn branch(
        &self,
        repository: &RepositoryId,
        token: &str,
        query: BranchQuery,
    ) -> Result<Branch, LoreError> {
        let request = self.request(BranchGetRequest { query: Some(query) }, Some(repository), token)?;
        let mut client = RevisionServiceClient::new(self.channel.clone());
        let answer = self
            .bounded(async move { Ok(client.branch_get(request).await?.into_inner()) })
            .await?;
        answer.branch.ok_or_else(|| {
            tracing::warn!(
                "loreserver answered BranchGet for repository {} with no branch",
                repository.hex()
            );
            LoreError::Failed {
                code: tonic::Code::Internal,
                message: "BranchGet answered with no branch".to_string(),
            }
        })
    }

    /// The folder level of `repository` that `query` names, read up to [`LISTING_CAP`] entries
    /// (`max_depth` 1 on the wire). A link mount of this repository is kept as a [`Link`]; a node
    /// or revision of a linked repository and a link under a mount already seen are dropped before
    /// they count ([`Partitions::admit`]).
    pub(crate) async fn tree(
        &self,
        repository: &RepositoryId,
        token: &str,
        query: TreeQuery,
    ) -> Result<Tree, LoreError> {
        let request = self.request(tree_request(query), Some(repository), token)?;
        let mut client = ThinClientServiceClient::new(self.channel.clone());
        self.bounded(async move {
            let mut stream = client.revision_tree(request).await?.into_inner();
            let mut tree = Tree::default();
            let mut partitions = Partitions::default();
            while let Some(answer) = stream.message().await? {
                let entry = match answer.payload {
                    Some(Payload::Header(_)) => continue,
                    Some(Payload::Partition(announcement)) => {
                        partitions.announce(&announcement);
                        continue;
                    }
                    Some(Payload::Revision(revision)) => {
                        if !linked::is_linked(revision.link_repository_index) {
                            tree.revisions.push(revision);
                        }
                        continue;
                    }
                    Some(Payload::Node(node)) => {
                        match partitions.admit(&node.path, node.node_type, node.link_repository_index, false) {
                            Kind::Own => TreeEntry::Node(node),
                            Kind::Link => {
                                let index = node.link_repository_index;
                                TreeEntry::Link(partitions.link(node.path, index, node.tracking))
                            }
                            Kind::Hidden => continue,
                        }
                    }
                    None => continue,
                };
                if !tree.listing.keep(entry) {
                    break;
                }
            }
            Ok(tree)
        })
        .await
    }

    /// Reads `revision`'s whole tree into a [`Tally`] as the stream is read: no depth, no last revisions, and nothing
    /// of the stream kept. Past `most` stream messages of any kind it answers [`Walk::TooMany`], past `time`, which
    /// bounds the call in place of the request bound, [`Walk::TooSlow`]; never a part. The future owns what it needs,
    /// so it may outlive the page that started it.
    pub(crate) fn walk_tree(
        &self,
        repository: &RepositoryId,
        token: &str,
        revision: Bytes,
        most: usize,
        time: Duration,
    ) -> impl Future<Output = Result<Walk, LoreError>> + Send + 'static {
        let message = RevisionTreeRequest {
            path_prefix: None,
            max_depth: None,
            include_last_revision: false,
            query: Some(revision_tree_request::Query::Signature(revision)),
        };
        let request = self.request(message, Some(repository), token);
        let mut client = ThinClientServiceClient::new(self.channel.clone());
        async move {
            let request = request?;
            let walk = async move {
                let mut stream = client.revision_tree(request).await?.into_inner();
                let mut tally = Tally::default();
                let mut read = 0usize;
                while let Some(answer) = stream.message().await? {
                    read += 1;
                    if read > most {
                        return Ok(Walk::TooMany);
                    }
                    if let Some(Payload::Node(node)) = answer.payload {
                        tally.add(&node);
                    }
                }
                Ok::<_, Status>(Walk::Whole(tally))
            };
            match tokio::time::timeout(time, walk).await {
                Ok(walked) => walked.map_err(LoreError::from),
                Err(_) => Ok(Walk::TooSlow),
            }
        }
    }

    /// The first node of this repository that `wanted` accepts in the folder level `query` names,
    /// read with the request [`Lore::tree`] sends and kept by no listing: the stream is read until
    /// the match, past [`LISTING_CAP`], up to [`Lore::scan_bound`] messages (then
    /// [`Lookup::TooLarge`]) and for [`Lore::scan_time`] after loreserver answered the call. A level
    /// still unread when that time runs out is too large to search ([`Lookup::TooLarge`]), whether
    /// the stream was sending or silent: loreserver computes a whole level before it streams its
    /// first node, so silence is what a large level looks like, and a stream that hangs mid-level
    /// reads the same (D9 erratum). A scan cut short by the request bound, the time gone to a slow
    /// answer, is [`LoreError::Unavailable`], and a call never answered is [`LoreError::Timeout`]:
    /// both the retry page. A link mount
    /// and a node of a linked repository are never returned ([`linked`]). The level is asked for
    /// without attribution, whatever `query` says: keeping the revisions it streams would grow
    /// with it.
    pub(crate) async fn find(
        &self,
        repository: &RepositoryId,
        token: &str,
        query: TreeQuery,
        wanted: impl Fn(&TreeNode) -> bool,
    ) -> Result<Lookup, LoreError> {
        let query = TreeQuery {
            last_revision: false,
            ..query
        };
        let request = self.request(tree_request(query), Some(repository), token)?;
        let mut client = ThinClientServiceClient::new(self.channel.clone());
        let (bound, scan_time, request_bound) = (self.scan_bound, self.scan_time, self.request);
        let started = tokio::time::Instant::now();
        self.bounded(async move {
            let mut stream = client.revision_tree(request).await?.into_inner();
            // The scan's clock starts once the call is answered, so a slow answer is not charged to
            // the level. It is cut to the request bound, which `bounded` started after `started`
            // and polls after this future, so the scan's own answer always wins over `Timeout`.
            let opened = tokio::time::Instant::now();
            let (full, cut) = (opened + scan_time, started + request_bound);
            let scan = async {
                let mut read = 0usize;
                let mut mounts = Partitions::default();
                while let Some(answer) = stream.message().await? {
                    read += 1;
                    if read > bound {
                        return Ok(Lookup::TooLarge);
                    }
                    if let Some(Payload::Node(node)) = answer.payload {
                        let kind = mounts.admit(&node.path, node.node_type, node.link_repository_index, false);
                        if kind == Kind::Own && wanted(&node) {
                            return Ok(Lookup::Found(node));
                        }
                    }
                }
                Ok::<_, Status>(Lookup::Missing)
            };
            match tokio::time::timeout_at(full.min(cut), scan).await {
                Ok(answer) => answer,
                Err(_) if full <= cut => Ok(Lookup::TooLarge),
                // The request bound ended the scan before its time: the time went to a slow answer.
                Err(_) => Err(Status::unavailable("loreserver answered too late to scan the level")),
            }
        })
        .await
    }

    /// `message` with the bearer and the partition of `repository` when given. It sends no
    /// `grpc-timeout`: tonic would enforce that one itself and answer `CANCELLED`, so
    /// [`Lore::bounded`] is the call's only bound.
    fn request<M>(&self, message: M, repository: Option<&RepositoryId>, token: &str) -> Result<Request<M>, LoreError> {
        let mut request = Request::new(message);
        if let Some(repository) = repository {
            request
                .metadata_mut()
                .insert_bin(PARTITION_KEY, BinaryMetadataValue::from_bytes(&repository.0));
        }
        let mut bearer = AsciiMetadataValue::try_from(format!("Bearer {token}")).map_err(|_| LoreError::Failed {
            code: Code::Internal,
            message: "the token is no valid header value".to_string(),
        })?;
        bearer.set_sensitive(true);
        request.metadata_mut().insert("authorization", bearer);
        Ok(request)
    }

    /// Runs `call`, the dial, the answer and the whole stream, within the request bound.
    async fn bounded<T>(&self, call: impl Future<Output = Result<T, Status>>) -> Result<T, LoreError> {
        match tokio::time::timeout(self.request, call).await {
            Err(_) => Err(LoreError::Timeout),
            Ok(answer) => answer.map_err(LoreError::from),
        }
    }
}

/// The `RevisionTree` request of the folder level `query` names: one level (`max_depth` 1, D11 Q9).
fn tree_request(query: TreeQuery) -> RevisionTreeRequest {
    RevisionTreeRequest {
        path_prefix: query.path_prefix,
        max_depth: Some(1),
        include_last_revision: query.last_revision,
        query: Some(revision_tree_request::Query::Signature(query.revision)),
    }
}

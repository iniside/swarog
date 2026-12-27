//! The `lorehubapi::Merges` capability: a merge, or an update of a branch, built and pushed over Lore's own crates (`loreclient`)
//! with the repository token of the person who asked. accounts' `TokenVerifier` says whose the token is
//! before loreserver is dialled; what that person may do is loreserver's answer.
//!
//! An open repository holds what a build read and made, up to about 150 MiB, so it lives for one call:
//! the push opens another, over the connection Lore keeps for the token a while.

use std::collections::HashSet;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use accountsapi::{SubjectKind, TokenVerifier};
use async_trait::async_trait;
use loreclient::{BuildError, Credentials, Landed, Merge, Push, PushError, Repository, Server};
use lorehubapi::{
    BuildMerge, BuildOutcome, BuildRefusal, BuildUpdate, BuiltMerge, ClashKind, MergeClash, MergeLock, Merges,
    PushMerge, PushOutcome, PushRefusal, PushUpdate, MAX_MERGE_LISTED, MAX_MERGE_MESSAGE_BYTES,
    MAX_REPOSITORY_TOKEN_BYTES, MAX_USER_ID_BYTES, MERGE_BUILD_SECS, MERGE_PUSH_ANSWER_SECS,
};
use opsapi::Error;
use tokio::time::Instant;

use crate::ancestry::{Signature, NONE};
use crate::bridge::{Bridge, BridgeConfig, Secret, CA_FILE_VAR, GRPC_URL_VAR};
use crate::revisions::{branch_id, repository_id, revision};
use crate::service::to_hex;
use crate::store::RepositoryId;

const _: () = assert!(MAX_REPOSITORY_TOKEN_BYTES == accountsapi::MAX_ACCESS_TOKEN_BYTES);

/// How far ahead a push may start at most, so that a wrong clock cannot hold one back for long.
pub(crate) const PUSH_STARTS_WITHIN: Duration = Duration::from_secs(30);

/// Bytes the texts of one listed answer hold at most, well inside an edge frame.
pub(crate) const LISTED_BYTES: usize = 4 << 20;

struct Wired {
    bridge: Option<Arc<Bridge>>,
    verifier: Arc<dyn TokenVerifier>,
}

/// Provided at `register`; `init` hands it the bridge and the verifier.
pub(crate) struct LorehubMerges {
    wired: OnceLock<Wired>,
    building: Mutex<HashSet<String>>,
    build_within: Duration,
}

impl Default for LorehubMerges {
    fn default() -> Self {
        LorehubMerges::building_within(Duration::from_secs(MERGE_BUILD_SECS))
    }
}

/// Why a call ended before or beside the merge itself; both answers name each of them.
#[derive(Debug, PartialEq, Eq)]
enum Stopped {
    NotFound,
    TokenRefused,
    NotAllowed,
    NotSetUp(String),
    Unreachable,
}

impl From<Stopped> for BuildRefusal {
    fn from(stopped: Stopped) -> Self {
        match stopped {
            Stopped::NotFound => BuildRefusal::NotFound,
            Stopped::TokenRefused => BuildRefusal::TokenRefused,
            Stopped::NotAllowed => BuildRefusal::NotAllowed,
            Stopped::NotSetUp(reason) => BuildRefusal::NotSetUp { reason },
            Stopped::Unreachable => BuildRefusal::Unreachable,
        }
    }
}

impl From<Stopped> for PushRefusal {
    fn from(stopped: Stopped) -> Self {
        match stopped {
            Stopped::NotFound => PushRefusal::NotFound,
            Stopped::TokenRefused => PushRefusal::TokenRefused,
            Stopped::NotAllowed => PushRefusal::NotAllowed,
            Stopped::NotSetUp(reason) => PushRefusal::NotSetUp { reason },
            Stopped::Unreachable => PushRefusal::Unreachable,
        }
    }
}

/// loreclient cuts the token out of its texts, so they may be logged.
impl From<loreclient::Error> for Stopped {
    fn from(e: loreclient::Error) -> Self {
        tracing::warn!(error = %e, "lorehub: a merge was stopped");
        match e {
            loreclient::Error::Environment(_) | loreclient::Error::Address(_) => Stopped::NotSetUp(e.to_string()),
            loreclient::Error::Refused(_) => Stopped::NotAllowed,
            loreclient::Error::NotFound(_) => Stopped::NotFound,
            loreclient::Error::Unavailable(_) => Stopped::Unreachable,
        }
    }
}

/// A person's place among the builds, free again when dropped.
struct Building<'a> {
    all: &'a Mutex<HashSet<String>>,
    person: String,
}

impl Drop for Building<'_> {
    fn drop(&mut self) {
        self.all.lock().unwrap_or_else(|e| e.into_inner()).remove(&self.person);
    }
}

impl LorehubMerges {
    pub(crate) fn building_within(build_within: Duration) -> LorehubMerges {
        LorehubMerges {
            wired: OnceLock::new(),
            building: Mutex::default(),
            build_within,
        }
    }

    /// Sets the configured bridge, `None` without one, and what tells whose a token is.
    pub(crate) fn wire(&self, bridge: Option<Arc<Bridge>>, verifier: Arc<dyn TokenVerifier>) -> anyhow::Result<()> {
        self.wired
            .set(Wired { bridge, verifier })
            .map_err(|_| anyhow::anyhow!("lorehub.init ran twice"))
    }

    /// `None` while a merge of `person` is being built.
    fn place(&self, person: &str) -> Option<Building<'_>> {
        let mut all = self.building.lock().unwrap_or_else(|e| e.into_inner());
        all.insert(person.to_owned()).then(|| Building {
            all: &self.building,
            person: person.to_owned(),
        })
    }

    /// The loreserver to dial, once accounts said that `token` is `person`'s.
    async fn admit(&self, person: &str, token: &Secret) -> Result<Server, Stopped> {
        let not_set_up = || Stopped::NotSetUp(format!("{GRPC_URL_VAR} is not set"));
        let wired = self.wired.get().ok_or_else(not_set_up)?;
        let config = &wired.bridge.as_ref().ok_or_else(not_set_up)?.config;
        let server = lore_server(config).map_err(|e| Stopped::NotSetUp(e.to_string()))?;
        let verified = wired
            .verifier
            .verify_access_token(token.expose().to_owned(), vec![config.audience.clone()])
            .await;
        match verified {
            Ok(Some(subject)) if subject.kind == SubjectKind::User && subject.id == person => {}
            Ok(_) => return Err(Stopped::TokenRefused),
            Err(e) => {
                tracing::warn!(status = ?e.status, "lorehub: accounts did not check a merge's token");
                return Err(Stopped::Unreachable);
            }
        }
        Ok(server)
    }

    async fn build_in_time(&self, asked: Asked, build: Build) -> BuildOutcome {
        let building = Box::pin(self.build(asked, build));
        match tokio::time::timeout(self.build_within, building).await {
            Ok(Ok(built)) => BuildOutcome::Built(built),
            Ok(Err(refusal)) => BuildOutcome::Refused(refusal),
            Err(_) => BuildOutcome::Refused(BuildRefusal::TooSlow),
        }
    }

    async fn build(&self, asked: Asked, build: Build) -> Result<BuiltMerge, BuildRefusal> {
        let server = self.admit(&asked.person, &asked.token).await?;
        // After the token check, so that nobody holds a place under another's name.
        let _place = self.place(&asked.person).ok_or(BuildRefusal::Busy)?;
        let repository = open(&server, &asked).await?;
        let heads = tokio::try_join!(repository.branch(build.source), repository.branch(build.target));
        let (source, target) = heads.map_err(Stopped::from)?;
        if source.head == NONE || target.head == NONE {
            return Err(BuildRefusal::NotFound);
        }
        let (found, seen) = match build.seen {
            Seen::Source(seen) => (source.head, seen),
            Seen::Target(seen) => (target.head, seen),
        };
        if found != seen {
            return Err(BuildRefusal::SourceMoved { head: to_hex(&found) });
        }
        let merge = Merge {
            source,
            target,
            person: asked.person,
            message: build.message,
            squash: build.squash,
        };
        match repository.build_merge(&merge).await {
            Ok(built) => {
                let total = built.paths.len() as u64;
                Ok(BuiltMerge {
                    revision: to_hex(&built.revision),
                    number: built.number,
                    target_head: to_hex(&built.onto),
                    squash: build.squash,
                    paths: listed(built.paths, String::len),
                    paths_total: total,
                })
            }
            Err(e) => Err(build_refusal(e)),
        }
    }

    async fn push(&self, asked: Asked, wanted: Wanted) -> PushOutcome {
        let start_by = Instant::now() + until(wanted.start_by, SystemTime::now()).min(PUSH_STARTS_WITHIN);
        let opening = Box::pin(async { open(&self.admit(&asked.person, &asked.token).await?, &asked).await });
        let repository = match tokio::time::timeout_at(start_by, opening).await {
            Ok(Ok(repository)) => repository,
            Ok(Err(stopped)) => return PushOutcome::NotSent(stopped.into()),
            Err(_) => return PushOutcome::NotSent(PushRefusal::TooLate),
        };
        let push = Push {
            source_branch: wanted.locks_of,
            target_branch: wanted.branch,
            revision: wanted.revision,
            onto: wanted.onto,
            squash_of: wanted.squash_of,
            person: asked.person,
            start_by,
            answer_within: Duration::from_secs(MERGE_PUSH_ANSWER_SECS),
        };
        let outcome = push_outcome(&push, repository.push_merge(&push).await);
        if let PushOutcome::Landed { number } | PushOutcome::LandedAs { number, .. } = &outcome {
            tracing::info!(
                repository = %to_hex(&asked.repository),
                branch = %to_hex(&push.target_branch),
                revision = %to_hex(&push.revision),
                number,
                "lorehub: merge pushed"
            );
        }
        outcome
    }
}

/// A merge or an update to build, checked.
struct Build {
    source: RepositoryId,
    target: RepositoryId,
    seen: Seen,
    message: String,
    squash: bool,
}

/// The head the person saw and the side of the build it is on: a merge's source, an update's target.
enum Seen {
    Source(Signature),
    Target(Signature),
}

/// A built revision to push, checked.
struct Wanted {
    branch: RepositoryId,
    revision: Signature,
    onto: Signature,
    squash_of: Option<Signature>,
    /// The branch whose foreign locks count beside `branch`'s.
    locks_of: Option<RepositoryId>,
    start_by: u64,
}

/// The fields every call shares, checked.
struct Asked {
    repository: RepositoryId,
    person: String,
    token: Secret,
}

impl Asked {
    fn new(repository: &str, person: String, token: String) -> Result<Asked, Error> {
        if person.is_empty() || person.len() > MAX_USER_ID_BYTES {
            return Err(Error::invalid("lorehub: malformed user id"));
        }
        if token.is_empty() || token.len() > MAX_REPOSITORY_TOKEN_BYTES {
            return Err(Error::invalid("lorehub: malformed repository token"));
        }
        Ok(Asked {
            repository: repository_id(repository)?,
            person,
            token: Secret::new(token),
        })
    }
}

async fn open(server: &Server, asked: &Asked) -> Result<Repository, Stopped> {
    let label = format!("{}@{}", asked.person, to_hex(&asked.repository));
    let credentials = Credentials::new(label, asked.token.expose())?;
    Ok(server.open(asked.repository, credentials).await?)
}

/// A revision's message, neither empty nor too long.
fn message(text: String) -> Result<String, Error> {
    if text.is_empty() || text.len() > MAX_MERGE_MESSAGE_BYTES {
        return Err(Error::invalid("lorehub: malformed merge message"));
    }
    Ok(text)
}

#[async_trait]
impl Merges for LorehubMerges {
    async fn build_merge(&self, merge: BuildMerge) -> Result<BuildOutcome, Error> {
        let asked = Asked::new(&merge.repository, merge.person, merge.token)?;
        let build = Build {
            source: branch_id(&merge.source_branch)?,
            target: branch_id(&merge.target_branch)?,
            seen: Seen::Source(revision("source_head", &merge.source_head)?),
            message: message(merge.message)?,
            squash: merge.squash,
        };
        Ok(self.build_in_time(asked, build).await)
    }

    async fn push_merge(&self, push: PushMerge) -> Result<PushOutcome, Error> {
        let asked = Asked::new(&push.repository, push.person, push.token)?;
        let squash_of = push.squash_of.as_deref();
        let wanted = Wanted {
            branch: branch_id(&push.target_branch)?,
            revision: revision("revision", &push.revision)?,
            onto: revision("target_head", &push.target_head)?,
            squash_of: squash_of.map(|head| revision("squash_of", head)).transpose()?,
            locks_of: Some(branch_id(&push.source_branch)?),
            start_by: push.start_by,
        };
        Ok(self.push(asked, wanted).await)
    }

    async fn build_update(&self, update: BuildUpdate) -> Result<BuildOutcome, Error> {
        let asked = Asked::new(&update.repository, update.person, update.token)?;
        let build = Build {
            source: branch_id(&update.from_branch)?,
            target: branch_id(&update.branch)?,
            seen: Seen::Target(revision("head", &update.head)?),
            message: message(update.message)?,
            squash: false,
        };
        Ok(self.build_in_time(asked, build).await)
    }

    async fn push_update(&self, push: PushUpdate) -> Result<PushOutcome, Error> {
        let asked = Asked::new(&push.repository, push.person, push.token)?;
        let wanted = Wanted {
            branch: branch_id(&push.branch)?,
            revision: revision("revision", &push.revision)?,
            onto: revision("head", &push.head)?,
            squash_of: None,
            locks_of: None,
            start_by: push.start_by,
        };
        Ok(self.push(asked, wanted).await)
    }
}

/// How long it is from `now` to `unix_ms`, zero when that has passed.
pub(crate) fn until(unix_ms: u64, now: SystemTime) -> Duration {
    let now = now.duration_since(UNIX_EPOCH).unwrap_or_default();
    Duration::from_millis(unix_ms).saturating_sub(now)
}

pub(crate) fn build_refusal(e: BuildError) -> BuildRefusal {
    match e {
        BuildError::NothingToMerge => BuildRefusal::NothingToMerge,
        BuildError::NoCommonHistory => BuildRefusal::NoCommonHistory,
        BuildError::Busy => BuildRefusal::Busy,
        BuildError::Clashes(clashes) => BuildRefusal::Clashes {
            total: clashes.len() as u64,
            clashes: listed(clashes, |clash| clash.path.len())
                .into_iter()
                .map(|clash| MergeClash {
                    path: clash.path,
                    kind: match clash.kind {
                        loreclient::ClashKind::Conflict => ClashKind::Conflict,
                        loreclient::ClashKind::Binary => ClashKind::Binary,
                        loreclient::ClashKind::Link => ClashKind::Link,
                    },
                })
                .collect(),
        },
        BuildError::Failed(e) => Stopped::from(e).into(),
    }
}

pub(crate) fn push_outcome(push: &Push, answer: Result<Landed, PushError>) -> PushOutcome {
    match answer {
        Ok(Landed { revision, number }) if revision == push.revision => PushOutcome::Landed { number },
        Ok(Landed { revision, number }) => PushOutcome::LandedAs {
            revision: to_hex(&revision),
            number,
        },
        Err(PushError::NotSent(refusal)) => PushOutcome::NotSent(push_refusal(refusal)),
        Err(PushError::Refused(refusal)) => PushOutcome::Refused(push_refusal(refusal)),
        Err(PushError::Unanswered(e)) => {
            tracing::warn!(error = %e, "lorehub: a merge was pushed without a clear answer");
            PushOutcome::Unanswered
        }
    }
}

fn push_refusal(refusal: loreclient::PushRefusal) -> PushRefusal {
    match refusal {
        loreclient::PushRefusal::Locked(locks) => PushRefusal::Locked {
            total: locks.len() as u64,
            locks: listed(locks, |lock| lock.path.len() + lock.owner.len())
                .into_iter()
                .map(|lock| MergeLock {
                    path: lock.path,
                    owner_id: lock.owner,
                    branch: to_hex(&lock.branch),
                })
                .collect(),
        },
        loreclient::PushRefusal::Moved => PushRefusal::TargetMoved,
        loreclient::PushRefusal::TooLate => PushRefusal::TooLate,
        loreclient::PushRefusal::NotAMerge(text) => {
            tracing::warn!(error = %text, "lorehub: a push named no merge");
            PushRefusal::NotTheMerge
        }
        loreclient::PushRefusal::NotAllowed(text) => {
            tracing::warn!(error = %text, "lorehub: loreserver refused a merge");
            PushRefusal::NotAllowed
        }
        loreclient::PushRefusal::Failed(e) => Stopped::from(e).into(),
    }
}

/// The first of `items`, as many as one answer lists.
pub(crate) fn listed<T>(mut items: Vec<T>, bytes: impl Fn(&T) -> usize) -> Vec<T> {
    let mut held = 0;
    let fits = items.iter().take(MAX_MERGE_LISTED).take_while(|item| {
        held += bytes(item);
        held <= LISTED_BYTES
    });
    items.truncate(fits.count());
    items
}

/// loreserver's address for Lore's crates: QUIC and gRPC share the port of `LORE_GRPC_URL`. Refused
/// under `LORE_GRPC_CA_FILE`: those crates cannot be held to one CA (`loreclient`'s crate doc), and
/// a person's token goes to no server the bridge itself would not trust.
pub(crate) fn lore_server(config: &BridgeConfig) -> anyhow::Result<Server> {
    let scheme = match &config.tls {
        Some(tls) if tls.own_ca => anyhow::bail!("{CA_FILE_VAR} is set, which Lore's crates cannot trust"),
        Some(_) => "lores",
        None => "lore",
    };
    let grpc = &config.url;
    let authority = grpc.authority().ok_or_else(|| anyhow::anyhow!("{grpc} has no host"))?;
    Ok(Server::new(&format!("{scheme}://{authority}"))?)
}

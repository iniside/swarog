//! The `lorehubapi::Changes` capability: a branch created and files changed on loreserver with the repository token of
//! the person who asked, over what `merges.rs` has for merges: whose the token is, one build per person, the push. An
//! agent is refused here, for review and for `lorehub.commitChange` (`commit.rs`) alike.

use std::time::Duration;

use async_trait::async_trait;
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use loreclient::{Action, ChangeError, Contents, CreateError, NewBranch, Reason, Repository};
use lorehubapi::reasons::{MALFORMED_BRANCH, MALFORMED_CHANGE};
use lorehubapi::{
    BuildChange, BuildSuggestion, BuiltChange, ChangeOutcome, ChangeRefusal, Changes, CreateBranch, CreateOutcome,
    CreateRefusal, FileAction, FileChange, FileRefusal, PushChange, PushOutcome, RefusedFile, StoredContent,
    SuggestionOutcome, BRANCH_CREATE_SECS, CHANGE_BUILD_SECS, MAX_BRANCH_NAME_BYTES, MAX_CHANGE_BYTES,
    MAX_CHANGE_FILES, MAX_CHANGE_PATH_BYTES, MAX_STORED_BYTES, MAX_STORED_FILES, MAX_STORED_FILE_BYTES,
    STORED_CHANGE_BUILD_SECS, STORED_CHECK_SECS,
};
use opsapi::Error;
use tokio::time::{timeout, timeout_at, Instant};

use crate::ancestry::{self, Budget, Signature, NONE};
use crate::client::LoreClient;
use crate::merges::{message, open, Asked, LorehubMerges, Stopped, Wanted};
use crate::revisions::{branch_id, revision};
use crate::service::{from_hex, hex_array, to_hex};
use crate::store::RepositoryId;

const _: () = assert!(loreclient::STORED_CHECK_WITHIN.as_secs() == STORED_CHECK_SECS);

/// What a change with stored content may take longer than another.
const STORED_LONGER: Duration = Duration::from_secs(STORED_CHANGE_BUILD_SECS - CHANGE_BUILD_SECS);

impl From<Stopped> for ChangeRefusal {
    fn from(stopped: Stopped) -> Self {
        match stopped {
            Stopped::NotFound => ChangeRefusal::NotFound,
            Stopped::TokenRefused => ChangeRefusal::TokenRefused,
            Stopped::NotAllowed => ChangeRefusal::NotAllowed,
            Stopped::NotSetUp(reason) => ChangeRefusal::NotSetUp { reason },
            Stopped::Unreachable => ChangeRefusal::Unreachable,
        }
    }
}

impl From<Stopped> for CreateRefusal {
    fn from(stopped: Stopped) -> Self {
        match stopped {
            Stopped::NotFound => CreateRefusal::NotFound,
            Stopped::TokenRefused => CreateRefusal::TokenRefused,
            Stopped::NotAllowed => CreateRefusal::NotAllowed,
            Stopped::NotSetUp(reason) => CreateRefusal::NotSetUp { reason },
            Stopped::Unreachable => CreateRefusal::Unreachable,
        }
    }
}

/// A change to build, every field checked but the sizes of its contents.
pub(crate) struct Checked {
    asked: Asked,
    branch: RepositoryId,
    head: Signature,
    parent: Option<RepositoryId>,
    message: String,
    files: Vec<loreclient::FileChange>,
}

impl Checked {
    pub(crate) fn new(change: BuildChange) -> Result<Checked, Error> {
        let malformed = || Error::invalid(MALFORMED_CHANGE);
        if change.files.is_empty() || change.files.len() > MAX_CHANGE_FILES {
            return Err(malformed());
        }
        Ok(Checked {
            asked: Asked::new(&change.repository, change.person, change.token)?,
            branch: branch_id(&change.branch)?,
            head: revision("head", &change.head)?,
            parent: change.parent.as_deref().map(branch_id).transpose()?,
            message: message(change.message)?,
            files: change
                .files
                .into_iter()
                .map(|file| checked_file(file).ok_or_else(malformed))
                .collect::<Result<_, _>>()?,
        })
    }

    pub(crate) fn too_large(&self) -> bool {
        let sizes = self.files.iter().map(|file| match &file.action {
            Action::Add(Contents::Bytes(bytes)) | Action::Replace(Contents::Bytes(bytes)) => bytes.len(),
            _ => 0,
        });
        sizes.sum::<usize>() > MAX_CHANGE_BYTES
    }

    /// The path and stated size of each stored content.
    fn stored(&self) -> impl Iterator<Item = (&str, u64)> {
        self.files.iter().filter_map(|file| match &file.action {
            Action::Add(Contents::Stored { size, .. }) | Action::Replace(Contents::Stored { size, .. }) => {
                Some((file.path.as_str(), *size))
            }
            _ => None,
        })
    }

    /// The stored contents that are over a limit by the size the change states; the build checks that size.
    fn over_limits(&self) -> Vec<RefusedFile> {
        let (mut files, mut bytes) = (0, 0u64);
        let over = |(path, size): (&str, u64)| {
            let reason = if size > MAX_STORED_FILE_BYTES {
                FileRefusal::TooLarge
            } else {
                files += 1;
                bytes += size;
                if files <= MAX_STORED_FILES && bytes <= MAX_STORED_BYTES {
                    return None;
                }
                FileRefusal::TooMuch
            };
            Some(RefusedFile {
                path: path.to_owned(),
                reason,
                at: None,
            })
        };
        self.stored().filter_map(over).collect()
    }
}

/// `None` for a path that is empty or too long, content the action does not take and an address that is none.
fn checked_file(file: FileChange) -> Option<loreclient::FileChange> {
    if file.path.is_empty() || file.path.len() > MAX_CHANGE_PATH_BYTES {
        return None;
    }
    let contents = match (file.content, file.stored) {
        (None, None) => None,
        (Some(text), None) => Some(Contents::Bytes(STANDARD.decode(text).ok()?)),
        (None, Some(StoredContent { hash, file, size })) => Some(Contents::Stored {
            hash: hex_array(&hash)?,
            file: from_hex(&file)?,
            size,
        }),
        (Some(_), Some(_)) => return None,
    };
    let action = match (file.action, contents) {
        (FileAction::Add, Some(contents)) => Action::Add(contents),
        (FileAction::Replace, Some(contents)) => Action::Replace(contents),
        (FileAction::Delete, None) => Action::Delete,
        _ => return None,
    };
    Some(loreclient::FileChange {
        path: file.path,
        action,
    })
}

/// Whether `revision` was a head of the branch whose head is `head`: a push moves a branch only from the first parent
/// of what it brings, so those are the revisions on its first-parent line. `None` when that was not read as far as
/// needed by `deadline`.
pub(crate) async fn was_head(
    lore: &LoreClient,
    repository: &RepositoryId,
    head: Signature,
    revision: Signature,
    deadline: Instant,
) -> Option<bool> {
    let budget = Budget {
        deadline,
        ..Budget::per_history()
    };
    match ancestry::merged(lore, repository, head, NONE, &[revision], budget).await {
        // A revision reached through a merged side is answered with the merge that brought it.
        Ok((reached, truncated)) => match reached.first().copied().flatten() {
            Some(by) => Some(by == revision),
            None if truncated => None,
            None => Some(false),
        },
        Err(e) => {
            tracing::warn!(repository = %to_hex(repository), error = %e.msg, "lorehub: a branch's history was not read");
            None
        }
    }
}

impl LorehubMerges {
    /// The repository opened as the person, once the branch may be created: it is there already, which Lore's create
    /// checks field by field, or it would start at a revision of its parent.
    async fn before_create(
        &self,
        asked: &Asked,
        new: &NewBranch,
        deadline: Instant,
    ) -> Result<Repository, CreateRefusal> {
        if self.is_agent(&asked.person).await? {
            return Err(CreateRefusal::Agent);
        }
        let repository = open(&self.admit(&asked.person, &asked.token).await?, asked).await?;
        match repository.branch(new.id).await {
            Ok(_) => return Ok(repository),
            Err(loreclient::Error::NotFound(_)) => {}
            Err(e) => return Err(Stopped::from(e).into()),
        }
        let parent = repository.branch(new.from.id).await.map_err(Stopped::from)?;
        if parent.head == NONE || new.from.head == NONE {
            return Err(CreateRefusal::Start);
        }
        match was_head(self.lore()?, &asked.repository, parent.head, new.from.head, deadline).await {
            Some(true) => Ok(repository),
            Some(false) => Err(CreateRefusal::StartNotOnParent),
            None => Err(CreateRefusal::StartUnread),
        }
    }

    pub(crate) async fn build_checked(&self, change: Checked) -> ChangeOutcome {
        if change.too_large() {
            return ChangeOutcome::Refused(ChangeRefusal::TooLarge {
                limit: MAX_CHANGE_BYTES as u64,
            });
        }
        let files = change.over_limits();
        if !files.is_empty() {
            return ChangeOutcome::Refused(ChangeRefusal::Files { files });
        }
        let stored = change.stored().next().is_some();
        let within = self.change_within + if stored { STORED_LONGER } else { Duration::ZERO };
        match timeout(within, Box::pin(self.change(change))).await {
            Ok(Ok(built)) => ChangeOutcome::Built(built),
            Ok(Err(refusal)) => ChangeOutcome::Refused(refusal),
            Err(_) => ChangeOutcome::Refused(ChangeRefusal::TooSlow),
        }
    }

    /// What the change is built on: the branch at its head, or a branch to come at its start, which its parent must have
    /// or have had as its head, as for `before_create`.
    async fn base(
        &self,
        repository: &Repository,
        change: &Checked,
        deadline: Instant,
    ) -> Result<loreclient::Branch, ChangeRefusal> {
        let parent = match (repository.branch(change.branch).await, change.parent) {
            (Ok(branch), _) if branch.head == NONE => return Err(ChangeRefusal::NotFound),
            (Ok(branch), _) if branch.head != change.head => {
                return Err(ChangeRefusal::HeadMoved {
                    head: to_hex(&branch.head),
                })
            }
            (Ok(branch), _) => return Ok(branch),
            (Err(loreclient::Error::NotFound(_)), Some(parent)) => parent,
            (Err(e), _) => return Err(Stopped::from(e).into()),
        };
        let parent = repository.branch(parent).await.map_err(Stopped::from)?;
        if parent.head == NONE || change.head == NONE {
            return Err(ChangeRefusal::StartNotOnParent);
        }
        let id = &change.asked.repository;
        match was_head(self.lore()?, id, parent.head, change.head, deadline).await {
            Some(true) => Ok(loreclient::Branch {
                id: change.branch,
                head: change.head,
            }),
            Some(false) => Err(ChangeRefusal::StartNotOnParent),
            None => Err(ChangeRefusal::StartUnread),
        }
    }

    async fn change(&self, change: Checked) -> Result<BuiltChange, ChangeRefusal> {
        let deadline = Instant::now() + self.change_within;
        let asked = &change.asked;
        if self.is_agent(&asked.person).await? {
            return Err(ChangeRefusal::Agent);
        }
        let server = self.admit(&asked.person, &asked.token).await?;
        let _place = self.place(&asked.person).ok_or(ChangeRefusal::Busy)?;
        let repository = open(&server, asked).await?;
        let branch = self.base(&repository, &change, deadline).await?;
        let change = loreclient::Change {
            branch,
            person: change.asked.person,
            message: change.message,
            files: change.files,
        };
        match repository.build_change(&change).await {
            Ok(built) => Ok(BuiltChange {
                revision: to_hex(&built.revision),
                number: built.number,
                paths: built.paths,
            }),
            Err(e) => Err(change_refusal(e)),
        }
    }
}

#[async_trait]
impl Changes for LorehubMerges {
    async fn create_branch(&self, branch: CreateBranch) -> Result<CreateOutcome, Error> {
        let asked = Asked::new(&branch.repository, branch.person, branch.token)?;
        if branch.name.is_empty() || branch.name.len() > MAX_BRANCH_NAME_BYTES || branch.name.contains('\0') {
            return Err(Error::invalid(MALFORMED_BRANCH));
        }
        let new = NewBranch {
            id: branch_id(&branch.branch)?,
            name: branch.name,
            from: loreclient::Branch {
                id: branch_id(&branch.parent)?,
                head: revision("start", &branch.start)?,
            },
            person: asked.person.clone(),
        };
        let within = Duration::from_secs(BRANCH_CREATE_SECS);
        let deadline = Instant::now() + within;
        let repository = match timeout_at(deadline, Box::pin(self.before_create(&asked, &new, deadline))).await {
            Ok(Ok(repository)) => repository,
            Ok(Err(refusal)) => return Ok(CreateOutcome::Refused(refusal)),
            Err(_) => return Ok(CreateOutcome::Refused(CreateRefusal::TooSlow)),
        };
        Ok(match timeout(within, repository.create_branch(&new)).await {
            Ok(answer) => create_outcome(answer),
            Err(_) => CreateOutcome::Unanswered,
        })
    }

    async fn build_change(&self, change: BuildChange) -> Result<ChangeOutcome, Error> {
        Ok(self.build_checked(Checked::new(change)?).await)
    }

    async fn build_suggestion(&self, suggestion: BuildSuggestion) -> Result<SuggestionOutcome, Error> {
        self.suggestion(suggestion).await
    }

    async fn push_change(&self, push: PushChange) -> Result<PushOutcome, Error> {
        let asked = Asked::new(&push.repository, push.person, push.token)?;
        let wanted = Wanted {
            branch: branch_id(&push.branch)?,
            revision: revision("revision", &push.revision)?,
            onto: revision("head", &push.head)?,
            squash_of: None,
            locks_of: None,
            change: true,
            start_by: push.start_by,
        };
        Ok(self.push(asked, wanted).await)
    }
}

pub(crate) fn create_outcome(answer: Result<loreclient::Branch, CreateError>) -> CreateOutcome {
    let refusal = match answer {
        Ok(branch) => {
            return CreateOutcome::Created {
                head: to_hex(&branch.head),
            }
        }
        Err(CreateError::Unanswered(e)) => {
            tracing::warn!(error = %e, "lorehub: a branch was asked for without a clear answer");
            return CreateOutcome::Unanswered;
        }
        Err(CreateError::Invalid(_)) => CreateRefusal::Name,
        Err(CreateError::NameTaken) => CreateRefusal::NameTaken,
        Err(CreateError::IdTaken) => CreateRefusal::IdTaken,
        Err(CreateError::Start(_)) => CreateRefusal::Start,
        Err(CreateError::NotAllowed(text)) => {
            tracing::warn!(error = %text, "lorehub: loreserver refused a new branch");
            CreateRefusal::NotAllowed
        }
        Err(CreateError::Failed(e)) => Stopped::from(e).into(),
    };
    CreateOutcome::Refused(refusal)
}

pub(crate) fn change_refusal(e: ChangeError) -> ChangeRefusal {
    match e {
        ChangeError::NothingToChange => ChangeRefusal::NothingChanged,
        ChangeError::Busy => ChangeRefusal::Busy,
        ChangeError::TooSlow => ChangeRefusal::TooSlow,
        ChangeError::Refused(refused) => ChangeRefusal::Files {
            files: refused.into_iter().map(refused_file).collect(),
        },
        ChangeError::Failed(e) => Stopped::from(e).into(),
    }
}

pub(crate) fn refused_file(refused: loreclient::Refusal) -> RefusedFile {
    let (reason, at) = match refused.reason {
        Reason::Name => (FileRefusal::Name, None),
        Reason::Windows(name) => (FileRefusal::Windows, Some(name)),
        Reason::Link => (FileRefusal::Link, None),
        Reason::Missing => (FileRefusal::Missing, None),
        Reason::Exists => (FileRefusal::Exists, None),
        Reason::OtherCase(held) => (FileRefusal::OtherCase, Some(held)),
        Reason::Folder => (FileRefusal::Folder, None),
        Reason::InsideFile(file) => (FileRefusal::InsideFile, Some(file)),
        Reason::Repeated => (FileRefusal::Repeated, None),
        Reason::Content => (FileRefusal::Content, None),
        Reason::FileId => (FileRefusal::FileId, None),
        Reason::NotStored => (FileRefusal::NotStored, None),
        Reason::Incomplete => (FileRefusal::Incomplete, None),
        Reason::OtherSize => (FileRefusal::OtherSize, None),
        Reason::Cut => (FileRefusal::Cut, None),
    };
    RefusedFile {
        path: refused.path,
        reason,
        at,
    }
}

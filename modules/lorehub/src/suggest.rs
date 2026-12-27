//! `lorehubapi::Changes::build_suggestion`: one line of a file replaced as a review comment suggests, under the rules
//! `changes.rs` has for the person and their token. The branch's own history tells whether it was applied already, so
//! a call repeated after a lost answer or a stop builds nothing twice.

use loreclient::{LineChange, LineError, Refusal};
use lorehubapi::reasons::MALFORMED_CHANGE;
use lorehubapi::{
    BuildSuggestion, BuiltChange, SuggestionOutcome, SuggestionRefusal, MAX_CHANGE_BYTES, MAX_CHANGE_PATH_BYTES,
};
use opsapi::Error;
use tokio::time::{timeout, Instant};

use crate::ancestry::{first_parent_line, Budget, Signature, NONE};
use crate::changes::refused_file;
use crate::client::LoreClient;
use crate::merges::{message, open, Asked, LorehubMerges, Stopped};
use crate::revisions::{branch_id, revision};
use crate::service::to_hex;
use crate::store::RepositoryId;

impl From<Stopped> for SuggestionRefusal {
    fn from(stopped: Stopped) -> Self {
        match stopped {
            Stopped::NotFound => SuggestionRefusal::NotFound,
            Stopped::TokenRefused => SuggestionRefusal::TokenRefused,
            Stopped::NotAllowed => SuggestionRefusal::NotAllowed,
            Stopped::NotSetUp(reason) => SuggestionRefusal::NotSetUp { reason },
            Stopped::Unreachable => SuggestionRefusal::Unreachable,
        }
    }
}

/// A suggestion to build, every field checked.
struct Checked {
    asked: Asked,
    branch: RepositoryId,
    head: Signature,
    path: String,
    seen: Signature,
    line: u32,
    lines: Vec<String>,
    message: String,
}

impl Checked {
    fn new(suggestion: BuildSuggestion) -> Result<Checked, Error> {
        let malformed_line = |line: &String| line.contains(['\n', '\r', '\0']);
        if suggestion.path.is_empty()
            || suggestion.path.len() > MAX_CHANGE_PATH_BYTES
            || suggestion.line == 0
            || suggestion.lines.iter().any(malformed_line)
            || last_line(&suggestion.message).is_empty()
        {
            return Err(Error::invalid(MALFORMED_CHANGE));
        }
        Ok(Checked {
            asked: Asked::new(&suggestion.repository, suggestion.person, suggestion.token)?,
            branch: branch_id(&suggestion.branch)?,
            head: revision("head", &suggestion.head)?,
            path: suggestion.path,
            seen: revision("seen", &suggestion.seen)?,
            line: suggestion.line,
            lines: suggestion.lines,
            message: message(suggestion.message)?,
        })
    }
}

/// The line of a message that names a suggestion.
fn last_line(message: &str) -> &str {
    message.trim_end().lines().next_back().unwrap_or_default().trim()
}

/// The revision above `seen` on the first-parent line of `head` whose message ends in `named`.
pub(crate) async fn applied(
    lore: &LoreClient,
    repository: &RepositoryId,
    head: Signature,
    seen: Signature,
    named: &str,
    deadline: Instant,
) -> Result<Option<Vec<u8>>, SuggestionRefusal> {
    let mut budget = Budget {
        deadline,
        ..Budget::per_request()
    };
    let (line, truncated) = first_parent_line(lore, repository, head, seen, usize::MAX, &mut budget).await;
    if !line.is_empty() {
        let hashes: Vec<_> = line.iter().map(|revision| revision.metadata.clone()).collect();
        let read = lore.revision_metadata(repository, &hashes).await;
        let mut unread = false;
        for (revision, meta) in line.into_iter().zip(read) {
            match meta {
                Some(meta) if meta.message.as_deref().is_some_and(|text| last_line(text) == named) => {
                    return Ok(Some(revision.signature));
                }
                Some(_) => {}
                None => unread = true,
            }
        }
        if unread {
            return Err(SuggestionRefusal::HistoryUnread);
        }
    }
    if truncated {
        return Err(SuggestionRefusal::HistoryUnread);
    }
    Ok(None)
}

impl LorehubMerges {
    pub(crate) async fn suggestion(&self, suggestion: BuildSuggestion) -> Result<SuggestionOutcome, Error> {
        let suggestion = Checked::new(suggestion)?;
        let building = Box::pin(self.build_checked_suggestion(suggestion));
        Ok(match timeout(self.build_within, building).await {
            Ok(Ok(outcome)) => outcome,
            Ok(Err(refusal)) => SuggestionOutcome::Refused(refusal),
            Err(_) => SuggestionOutcome::Refused(SuggestionRefusal::TooSlow),
        })
    }

    async fn build_checked_suggestion(&self, wanted: Checked) -> Result<SuggestionOutcome, SuggestionRefusal> {
        let deadline = Instant::now() + self.build_within;
        let asked = wanted.asked;
        if self.is_agent(&asked.person).await? {
            return Err(SuggestionRefusal::Agent);
        }
        let server = self.admit(&asked.person, &asked.token).await?;
        let _place = self.place(&asked.person).ok_or(SuggestionRefusal::Busy)?;
        let repository = open(&server, &asked).await?;
        let branch = repository.branch(wanted.branch).await.map_err(Stopped::from)?;
        if branch.head == NONE {
            return Err(SuggestionRefusal::NotFound);
        }
        // Before the head is compared: after a lost answer the caller still names the head from before the push.
        let named = last_line(&wanted.message);
        let lore = self.lore()?;
        if let Some(revision) = applied(lore, &asked.repository, branch.head, wanted.seen, named, deadline).await? {
            return Ok(SuggestionOutcome::Already {
                revision: to_hex(&revision),
                head: to_hex(&branch.head),
            });
        }
        if branch.head != wanted.head {
            return Err(SuggestionRefusal::HeadMoved {
                head: to_hex(&branch.head),
            });
        }
        let change = LineChange {
            branch,
            person: asked.person,
            message: wanted.message,
            path: wanted.path,
            seen: wanted.seen,
            line: wanted.line,
            lines: wanted.lines,
            max_bytes: MAX_CHANGE_BYTES as u64,
        };
        match repository.build_line_change(&change).await {
            Ok(built) => Ok(SuggestionOutcome::Built(BuiltChange {
                revision: to_hex(&built.revision),
                number: built.number,
                paths: built.paths,
            })),
            Err(e) => Err(line_refusal(e, change.path)),
        }
    }
}

pub(crate) fn line_refusal(e: LineError, path: String) -> SuggestionRefusal {
    match e {
        LineError::LineChanged => SuggestionRefusal::LineChanged,
        LineError::NoLine => SuggestionRefusal::NoLine,
        LineError::NotText => SuggestionRefusal::NotText,
        LineError::TooLarge => SuggestionRefusal::TooLarge {
            limit: MAX_CHANGE_BYTES as u64,
        },
        LineError::File(reason) => SuggestionRefusal::File(refused_file(Refusal { path, reason })),
        LineError::NothingToChange => SuggestionRefusal::NothingChanged,
        LineError::Busy => SuggestionRefusal::Busy,
        LineError::Failed(e) => Stopped::from(e).into(),
    }
}

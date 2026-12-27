//! Building a revision that puts other lines in the place of one line of a text file, where the line is named by its
//! number in an older revision of the branch. The line is followed to the head and replaced in the same reading of the
//! file, so what is replaced is what was found.

use std::sync::Arc;
use std::time::{Duration, Instant};

use lore_base::runtime::LORE_CONTEXT;
use lore_revision::immutable;
use lore_revision::state::State;
use similar::{Algorithm, DiffOp, DiffableStr as _};

use crate::change::{Place, Placing};
use crate::{
    compare, failure, Action, Branch, BuildError, Built, Change, ChangeError, Contents, Error, FileChange, Reason,
    Repository,
};

/// How long one comparison may take; the part it did not get to counts as changed.
const COMPARE_WITHIN: Duration = Duration::from_millis(1500);

const BOM: &str = "\u{feff}";

/// One line to replace on a branch head. The head is taken as given, not read again.
#[derive(Clone, Debug)]
pub struct LineChange {
    pub branch: Branch,
    /// The id loreserver knows the person by, recorded as author and committer.
    pub person: String,
    pub message: String,
    pub path: String,
    /// The revision in which the line has the number `line`, counted from 1; `\n`, `\r\n` and a lone `\r` end a line.
    pub seen: [u8; 32],
    pub line: u32,
    /// The new lines without their ends; none deletes the line. Each gets the end the replaced line has.
    pub lines: Vec<String>,
    /// The most bytes of the file at either revision, and after the change.
    pub max_bytes: u64,
}

#[derive(Debug, thiserror::Error)]
pub enum LineError {
    /// The head no longer holds the line as it was, or the texts are too far apart to tell.
    #[error("the line was changed")]
    LineChanged,
    /// The file never had that many lines.
    #[error("there is no such line")]
    NoLine,
    #[error("the file is not text")]
    NotText,
    #[error("the file is too large")]
    TooLarge,
    /// The path names no file that can be changed, at the head or at the older revision.
    #[error("the file cannot be changed: {0:?}")]
    File(Reason),
    /// The new lines are the old one.
    #[error("the change changes nothing")]
    NothingToChange,
    /// This process builds as many revisions, or compares as many texts, as it may at once; the same call may succeed a
    /// moment later.
    #[error("too many revisions are being built")]
    Busy,
    #[error(transparent)]
    Failed(#[from] Error),
}

impl From<BuildError> for LineError {
    fn from(e: BuildError) -> LineError {
        match e {
            BuildError::Busy => LineError::Busy,
            BuildError::Failed(e) => LineError::Failed(e),
            e => LineError::Failed(Error::Unavailable(e.to_string())),
        }
    }
}

impl From<ChangeError> for LineError {
    fn from(e: ChangeError) -> LineError {
        match e {
            ChangeError::NothingToChange => LineError::NothingToChange,
            ChangeError::Refused(mut refused) if !refused.is_empty() => LineError::File(refused.remove(0).reason),
            ChangeError::Failed(e) => LineError::Failed(e),
            e => LineError::Failed(Error::Unavailable(e.to_string())),
        }
    }
}

impl Repository {
    /// Builds and uploads a revision on `change.branch.head` with the line replaced, to push with
    /// [`Repository::push_change`]. A refused change uploads nothing.
    pub async fn build_line_change(&self, change: &LineChange) -> Result<Built, LineError> {
        let _permit = compare::permit(&compare::BUILDING).await?;
        // Boxed: Lore's futures are large, and the caller's would carry them.
        LORE_CONTEXT
            .scope(self.context.clone(), Box::pin(self.line_change(change)))
            .await
    }

    async fn line_change(&self, change: &LineChange) -> Result<Built, LineError> {
        let (seen, head) = tokio::try_join!(self.state(change.seen.into()), self.state(change.branch.head.into()))?;
        let (seen, head) = tokio::try_join!(
            self.text(&seen, &change.path, change.max_bytes),
            self.text(&head, &change.path, change.max_bytes)
        )?;
        let (line, lines, max) = (change.line, change.lines.clone(), change.max_bytes);
        let text = compare::blocking(&compare::COMPARING, move || replaced(&seen, &head, line, &lines, max)).await??;
        let change = Change {
            branch: change.branch.clone(),
            person: change.person.clone(),
            message: change.message.clone(),
            files: vec![FileChange {
                path: change.path.clone(),
                action: Action::Replace(Contents::Bytes(text.into_bytes())),
            }],
        };
        Ok(self.change(&change).await?)
    }

    async fn text(&self, tree: &Arc<State>, path: &str, max: u64) -> Result<String, LineError> {
        let names: Vec<&str> = path.split('/').collect();
        let node = match self.find(tree, &names).await {
            Ok(Place::File(_, node)) => node,
            Ok(Place::Free(..)) => return Err(LineError::File(Reason::Missing)),
            Err(Placing::Refused(reason)) => return Err(LineError::File(reason)),
            Err(Placing::Failed(e)) => return Err(e.into()),
        };
        if node.size > max {
            return Err(LineError::TooLarge);
        }
        if node.size == 0 {
            return Ok(String::new());
        }
        let options = immutable::read_options_from_repository(&self.lore).with_max_content_size(node.size);
        let content = immutable::read(self.lore.clone(), node.address, None, options)
            .await
            .map_err(|e| failure!(self, "a file's content", e))?;
        match String::from_utf8(content.to_vec()) {
            Ok(text) if !text.contains('\0') => Ok(text),
            _ => Err(LineError::NotText),
        }
    }
}

/// `head` with `lines` in the place of the line that has the number `line` in `seen`.
fn replaced(seen: &str, head: &str, line: u32, lines: &[String], max: u64) -> Result<String, LineError> {
    let (mark, body) = match head.strip_prefix(BOM) {
        Some(body) => (BOM, body),
        None => ("", head),
    };
    let old = seen.strip_prefix(BOM).unwrap_or(seen).tokenize_lines();
    let new = body.tokenize_lines();
    let at = (line as usize)
        .checked_sub(1)
        .filter(|at| *at < old.len())
        .ok_or(LineError::NoLine)?;
    let at = follow(&old, &new, at).ok_or(LineError::LineChanged)?;

    let own = end_of(new[at]);
    // Only the last line of a file has no end; the lines around it tell what the file uses.
    let between = match own {
        "" => at.checked_sub(1).map_or("\n", |before| end_of(new[before])),
        own => own,
    };
    let mut text = [mark, &new[..at].concat()].concat();
    for (index, line) in lines.iter().enumerate() {
        text.push_str(line);
        text.push_str(if index + 1 < lines.len() { between } else { own });
    }
    if lines.is_empty() && own.is_empty() {
        text.truncate(text.len() - between.len().min(text.len() - mark.len()));
    }
    text.push_str(&new[at + 1..].concat());
    if text.len() as u64 > max {
        return Err(LineError::TooLarge);
    }
    Ok(text)
}

/// Where the line `at` of `old` is in `new`; `None` when it was changed or deleted. Line ends are not compared.
fn follow(old: &[&str], new: &[&str], at: usize) -> Option<usize> {
    let [old, new] = [old, new].map(|lines| lines.iter().map(|line| words_of(line)).collect::<Vec<_>>());
    let deadline = Some(Instant::now() + COMPARE_WITHIN);
    let compared = similar::capture_diff_slices_deadline(Algorithm::Myers, &old, &new, deadline);
    compared.into_iter().find_map(|part| match part {
        DiffOp::Equal {
            old_index,
            new_index,
            len,
        } if (old_index..old_index + len).contains(&at) => Some(new_index + at - old_index),
        _ => None,
    })
}

fn words_of(line: &str) -> &str {
    line.trim_end_matches(['\r', '\n'])
}

fn end_of(line: &str) -> &str {
    &line[words_of(line).len()..]
}

#[cfg(test)]
#[path = "line_tests.rs"]
mod tests;

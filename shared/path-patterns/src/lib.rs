//! Repository path patterns: relative, `/`-separated, `*` within one folder, `**` across folders, a trailing
//! `/` for everything below. The rest of the syntax is globset's with a literal separator (`?`, `[..]`, `{a,b}`).
//!
//! [`check_syntax`] holds the textual rules of a stored pattern, [`Patterns`] compiles patterns once and
//! matches them. Patterns from users pass `check_syntax` first: with its length bound and globset's limits on
//! nesting and compiled size, compiling answers an error instead of panicking or growing without bound.
//!
//! [`Case::Insensitive`] folds ASCII letters as globset does, and lowercases every other letter of both the
//! pattern and the path one character at a time. It does not cover: folds that are no lowercasing (`ß` and
//! `SS`, final `ς` and `σ`), composed and decomposed forms of one letter, non-ASCII letters inside `[..]`.
//! In either case `?` and `[..]` match one byte, so never a whole non-ASCII character.

use std::borrow::Cow;

use globset::{GlobBuilder, GlobSet, GlobSetBuilder};

/// The longest pattern [`check_syntax`] passes.
pub const MAX_PATTERN_BYTES: usize = 256;

/// Why a text is no pattern.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SyntaxError {
    #[error("1 to {MAX_PATTERN_BYTES} bytes")]
    Length,
    #[error("a repository-relative path")]
    NotRelative,
    #[error("a backslash; paths are /-separated")]
    Backslash,
    #[error("a .. segment")]
    ParentSegment,
    #[error("a control character")]
    Control,
}

/// The textual rules. A pattern that passes can still fail [`Patterns::compile`] (an unclosed `[`).
pub fn check_syntax(pattern: &str) -> Result<(), SyntaxError> {
    if pattern.is_empty() || pattern.len() > MAX_PATTERN_BYTES {
        return Err(SyntaxError::Length);
    }
    let bytes = pattern.as_bytes();
    let drive = bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':';
    if pattern.starts_with(['/', '\\']) || drive {
        return Err(SyntaxError::NotRelative);
    }
    if pattern.contains('\\') {
        return Err(SyntaxError::Backslash);
    }
    if pattern.split('/').any(|segment| segment == "..") {
        return Err(SyntaxError::ParentSegment);
    }
    if pattern.chars().any(char::is_control) {
        return Err(SyntaxError::Control);
    }
    Ok(())
}

/// Whether matching tells upper case from lower case.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Case {
    Sensitive,
    Insensitive,
}

/// The pattern at `index` of the compiled list does not compile. `pattern` is it as compiled: a trailing
/// `/` already written out as `/**`, and lowercased outside ASCII when case is ignored.
#[derive(Debug, thiserror::Error)]
#[error("{pattern}: {source}")]
pub struct PatternError {
    pub index: usize,
    pub pattern: String,
    pub source: globset::Error,
}

/// A list of patterns compiled once, matched against any number of paths.
#[derive(Debug)]
pub struct Patterns {
    set: GlobSet,
    segments: Vec<Vec<Segment>>,
    case: Case,
}

/// One `/`-separated part of a pattern, for [`Patterns::may_match_below`].
#[derive(Debug)]
enum Segment {
    Name(GlobSet),
    /// From here on the pattern may match anything: `**`, braces or a part that is no glob by itself.
    Unsure,
}

impl Patterns {
    pub fn compile<S: AsRef<str>>(patterns: &[S], case: Case) -> Result<Self, PatternError> {
        let mut set = GlobSetBuilder::new();
        let mut segments = Vec::with_capacity(patterns.len());
        let mut last = String::new();
        for (index, pattern) in patterns.iter().enumerate() {
            let mut pattern = fold(pattern.as_ref(), case).into_owned();
            if pattern.ends_with('/') {
                pattern.push_str("**");
            }
            // A one-pattern set reports a compile error that `Glob::compile_matcher` would panic on.
            let failed = |source| PatternError {
                index,
                pattern: pattern.clone(),
                source,
            };
            single(&pattern, case).map_err(failed)?;
            set.add(glob(&pattern, case).map_err(failed)?);
            segments.push(split(&pattern, case));
            last = pattern;
        }
        // Only the size limit of the whole list is left to fail, so no one pattern is at fault.
        let set = set.build().map_err(|source| PatternError {
            index: patterns.len().saturating_sub(1),
            pattern: last,
            source,
        })?;
        Ok(Self { set, segments, case })
    }

    /// Whether any pattern matches the repository-relative `path`.
    pub fn is_match(&self, path: &str) -> bool {
        self.set.is_match(fold(path, self.case).as_ref())
    }

    /// The indices, ascending, of the patterns that match the repository-relative `path`.
    pub fn matches(&self, path: &str) -> Vec<usize> {
        self.set.matches(fold(path, self.case).as_ref())
    }

    /// The indices, ascending, of the patterns that could match some path below `folder` (`""` is the root).
    /// An index left out matches nothing below it; an index answered may still match nothing there.
    pub fn may_match_below(&self, folder: &str) -> Vec<usize> {
        let folder = fold(folder.trim_matches('/'), self.case);
        let names: Vec<&str> = folder.split('/').filter(|name| !name.is_empty()).collect();
        (0..self.segments.len())
            .filter(|&index| below(&self.segments[index], &names))
            .collect()
    }
}

fn below(segments: &[Segment], names: &[&str]) -> bool {
    for (at, name) in names.iter().enumerate() {
        match segments.get(at) {
            None => return false,
            Some(Segment::Unsure) => return true,
            Some(Segment::Name(set)) if !set.is_match(name) => return false,
            Some(Segment::Name(_)) => {}
        }
    }
    // A path below the folder has at least one more part than the folder.
    segments.len() > names.len()
}

fn split(pattern: &str, case: Case) -> Vec<Segment> {
    let mut segments = Vec::new();
    for part in pattern.split('/') {
        let unsure = part.contains("**") || part.contains(['{', '}', '\\']);
        match single(part, case) {
            Ok(set) if !unsure => segments.push(Segment::Name(set)),
            _ => {
                segments.push(Segment::Unsure);
                break;
            }
        }
    }
    segments
}

fn glob(pattern: &str, case: Case) -> Result<globset::Glob, globset::Error> {
    GlobBuilder::new(pattern)
        .literal_separator(true)
        .case_insensitive(case == Case::Insensitive)
        .build()
}

fn single(pattern: &str, case: Case) -> Result<GlobSet, globset::Error> {
    GlobSetBuilder::new().add(glob(pattern, case)?).build()
}

/// globset folds ASCII only, so the other letters are lowercased before it sees them.
fn fold(text: &str, case: Case) -> Cow<'_, str> {
    if case == Case::Sensitive || text.is_ascii() {
        return Cow::Borrowed(text);
    }
    let mut folded = String::with_capacity(text.len());
    for c in text.chars() {
        if c.is_ascii() {
            folded.push(c);
        } else {
            folded.extend(c.to_lowercase());
        }
    }
    Cow::Owned(folded)
}

#[cfg(test)]
mod tests;

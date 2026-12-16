//! The plan file format, parsed and rendered in one place (structured-plans decision 1): a title,
//! an optional `Version:` line right under it, optional `Priority:` and `Area:` lines (one value each),
//! then `## ` sections in file order. One section is titled `Steps`: its body is the intro text
//! before the first step, and its place marks where the steps go; its `### Step <id>: <title> [<tags>]`
//! headings (`### Step <id> (<KEY>-<n>): ...` once synced) are the steps, whose text runs to the next
//! `##` or `###` heading. Any other `##` section is prose, its `###` and deeper headings included.
//! Free text before the first `##` other than the title and the header lines is refused.
//!
//! [`parse`] returns the [`Plan`] plus the [`Spans`] a caller rewriting the file needs (the lines of the
//! title, the `Version:` line and each step heading, the byte range of each step's text); [`render`]
//! writes a plan back in one canonical layout. Nothing here touches a file or the network.
//!
//! The limits below copy `trackerapi`'s `documents.rs` (`MAX_DOC_BODY_BYTES`, `MAX_DOC_STEPS`).

mod parse;
mod render;

pub use parse::{parse, trim_blank};
pub use render::{format_difference, normalised, render};

pub const MAX_DOC_BODY_BYTES: usize = 524_288;
pub const MAX_DOC_STEPS: usize = 200;
/// The most bytes of the document title (the server's `MAX_TITLE_BYTES`).
pub const MAX_TITLE_BYTES: usize = 255;
/// The most bytes of one step's text.
pub const MAX_STEP_TEXT_BYTES: usize = 64 * 1024;
/// The most bytes of a step's `<id>: <title>`, the task title cap.
pub const MAX_STEP_TITLE_BYTES: usize = 255;
/// Where a repo lists the tags it allows, relative to the git root (named in the tag error).
pub const TAGS_FILE: &str = ".agents/shared/plan-tags.toml";
/// The title of the section that holds the steps.
pub const STEPS_SECTION: &str = "Steps";
/// The server's refusal of a sync to an approved plan (a 409); the tracker module answers with it and the CLI
/// tells it from a stale-version 409 by it.
pub const PLAN_APPROVED: &str = "plan approved: change it with tracker plan, then tracker doc export";

/// A plan as the file reads, without positions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub title: String,
    /// The header `Priority:` value, empty when absent.
    pub priority: String,
    /// The header `Area:` value (by name), empty when absent.
    pub area: String,
    /// The `Version:` line (the version the file was synced at); 0 when there is none.
    pub version: i64,
    /// The `##` sections in file order, the `Steps` section among them.
    pub sections: Vec<Section>,
    pub steps: Vec<Step>,
}

/// A `##` section: its title and its body without the blank lines around it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    pub title: String,
    pub body: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    pub id: String,
    /// The task key the heading names, once synced.
    pub key: Option<String>,
    pub title: String,
    pub tags: Vec<String>,
    /// The step's text without the blank lines around it.
    pub body: String,
}

/// Where a step sits in [`Parsed::text`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepSpan {
    /// The heading's 1-based line.
    pub line: usize,
    /// Byte offsets of the step's raw text (after its heading line, up to the next `##` or `###`).
    pub start: usize,
    pub end: usize,
}

/// The positions a caller rewriting the file reads; the `steps` run parallel to [`Plan::steps`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Spans {
    /// The 1-based line of the title (0 when the file has none, which is an error).
    pub title_line: usize,
    /// The 1-based lines of legacy `Status:` lines, which are ignored.
    pub status_lines: Vec<usize>,
    /// The 1-based line of `Version:`, when the file has one.
    pub version_line: Option<usize>,
    pub steps: Vec<StepSpan>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Parsed {
    pub plan: Plan,
    pub spans: Spans,
    /// The file's text with CRLF as LF: the text the spans index.
    pub text: String,
}

impl Parsed {
    /// Each step with its position.
    pub fn steps(&self) -> impl Iterator<Item = (&Step, &StepSpan)> {
        self.plan.steps.iter().zip(&self.spans.steps)
    }
}

/// One parse error, `line` 1-based.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError {
    pub line: usize,
    pub message: String,
}

#[cfg(test)]
mod tests;

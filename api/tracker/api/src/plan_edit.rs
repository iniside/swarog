//! The edit of a structured plan ([`crate::User::edit_plan`], structured-plans decision 5).

use serde::{Deserialize, Serialize};

/// The kind of a [`PlanEdit`]; each kind names the fields it reads.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanEditOp {
    /// A request that names no op; refused by name, never read from the wire.
    #[default]
    #[serde(skip_deserializing)]
    Missing,
    /// `title` and `body`: sets the body of the section `title`, a new section after the last one when the plan has
    /// none of that title; on the `Steps` section it sets the text before the first step.
    Section,
    /// `title`: removes the section `title`; the `Steps` section cannot be removed.
    RemoveSection,
    /// `id`, `title`, `body`, `tags` and optionally `after`: adds the step `id` with a new task titled `<id>: <title>`
    /// holding `body`.
    AddStep,
    /// `id`: takes the step out of the plan; its task becomes obsolete and the id is never reused.
    RemoveStep,
    /// `id` and optionally `after`: places the step after the step `after`, first when `after` is none.
    MoveStep,
    /// `id` and `tags`: replaces the tags of the step.
    Tags,
}

/// One change to a structured plan: the `op` and the fields it reads. A field the op does not read is refused, as
/// is a missing one it needs. A step is named by its id; `after` names the step it is placed after, none for the
/// first place. A section body is stored without the blank lines around it, CRLF lines as LF.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PlanEdit {
    pub op: PlanEditOp,
    pub title: Option<String>,
    pub body: Option<String>,
    pub id: Option<String>,
    pub tags: Option<Vec<String>>,
    pub after: Option<String>,
}

/// What [`crate::User::edit_plan`] answers: the plan's version after the edit.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanEdited {
    pub version: i64,
}

//! Build statuses: what a CI job reported on a revision.

use serde::{Deserialize, Serialize};

/// [`RevisionStatus::state`] of a build that has started.
pub const STATUS_PENDING: &str = "pending";
/// [`RevisionStatus::state`] of a build that passed, the one state that satisfies a required check.
pub const STATUS_SUCCESS: &str = "success";
/// [`RevisionStatus::state`] of a build that ran and failed.
pub const STATUS_FAILURE: &str = "failure";
/// [`RevisionStatus::state`] of a build that could not run to a result.
pub const STATUS_ERROR: &str = "error";

/// Upper bound on [`RevisionStatus::context`].
pub const MAX_STATUS_CONTEXT_BYTES: usize = 100;

/// Upper bound on [`RevisionStatus::description`].
pub const MAX_STATUS_DESCRIPTION_BYTES: usize = 256;

/// Upper bound on [`RevisionStatus::url`].
pub const MAX_STATUS_URL_BYTES: usize = 1_024;

/// Most contexts one revision holds.
pub const MAX_REVISION_STATUSES: usize = 50;

/// Most statuses one repository holds. At the cap a report drops the oldest one whose revision is not the
/// source head of an open merge request.
pub const MAX_REPOSITORY_STATUSES: i64 = 20_000;

/// Days a status is kept after its last report, longer while its revision is the source head of an open merge
/// request.
pub const STATUS_RETENTION_DAYS: i32 = 90;

/// The last report of one context on one revision ([`crate::User::report_status`]).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RevisionStatus {
    /// The name of the check, unique on the revision, as `build/win64`.
    pub context: String,
    /// [`STATUS_PENDING`], [`STATUS_SUCCESS`], [`STATUS_FAILURE`] or [`STATUS_ERROR`].
    pub state: String,
    /// One line from the build, may be empty; empty on a public read.
    pub description: String,
    /// An `http` or `https` address of the build, may be empty; empty on a public read.
    pub url: String,
    /// The handle, at the report, of the user whose token reported it; empty once their account is deleted and
    /// on a public read.
    pub reporter_handle: String,
    /// When it was last reported, RFC3339.
    pub updated_at: String,
}

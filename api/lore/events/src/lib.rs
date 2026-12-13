//! `loreevents` — the published event vocabulary of the "lore" domain: what happened to a
//! Lore repository's branches, locks and registration. Anyone who reacts to it imports this;
//! nobody imports the lore implementation.
//!
//! Every id is lowercase hex: a repository is 32 characters, the form of its authz resource.
//! The topics ride the **durable** plane. [`REPOSITORY_CHANGED`] is emitted INSIDE the
//! transaction that marks a `lore.repositories` row granted, renames a granted one or deletes a
//! granted one, so the event is durable iff the registration change is.
//!
//! A branch's first sighting emits [`BRANCH_CREATED`] only, its `head` being the state; a later
//! head change emits [`BRANCH_PUSHED`]. A branch created after lore first saw its repository, with
//! no pusher, has its first head change emitted with [`BranchPushed::first_push`] set. Both carry
//! the revisions the change put on the branch ([`PushedRevision`]) and whether the branch is the
//! repository's default.

use std::sync::LazyLock;

use bus::{define, EventType, HistoryPolicy};
use serde::{Deserialize, Serialize};

/// [`RepositoryChanged::change`] when a repository's registration settled: its creator grant
/// is made and the row marked granted.
pub const CHANGE_REGISTERED: &str = "registered";
/// [`RepositoryChanged::change`] when a granted repository was unregistered.
pub const CHANGE_UNREGISTERED: &str = "unregistered";
/// [`RepositoryChanged::change`] when a granted repository was renamed; `name` is the new name.
pub const CHANGE_RENAMED: &str = "renamed";

/// A known branch's head moved from `previous_head` to `head`. `pushed_by` and
/// `revision_number` come from Lore's push hint and are set only when the hint's revision is
/// `head`; `None` otherwise.
///
/// Evolve additively (constraint #6): a new field needs `#[serde(default)]` or must be
/// `Option` — a retained pre-change event has no key for it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BranchPushed {
    pub repository: String,
    pub branch: String,
    pub branch_name: String,
    pub previous_head: String,
    pub head: String,
    pub pushed_by: Option<String>,
    pub revision_number: Option<u64>,
    /// The first head change of a branch whose `lore.branch_created` had `seeded` false and no
    /// pusher; false for every later one and in an event emitted before this field existed.
    #[serde(default)]
    pub first_push: bool,
    /// The revisions the head change put on the branch, newest first: `head`'s first-parent line
    /// down to, not including, `previous_head`, at most [`MAX_PUSHED_REVISIONS`]; empty in an event
    /// emitted before this field existed.
    #[serde(default)]
    pub revisions: Vec<PushedRevision>,
    /// True when `revisions` may not be the whole line: more than [`MAX_PUSHED_REVISIONS`], the
    /// reconcile's read budget spent, a read or a message read that failed, or a line that never met
    /// its end (a rewind or a force-push); false in an event emitted before this field existed.
    #[serde(default)]
    pub revisions_truncated: bool,
    /// True when the branch is the one loreserver named the repository's default when the reconcile
    /// read it; false when it names none, could not be read, and in an event emitted before this
    /// field existed.
    #[serde(default)]
    pub on_default_branch: bool,
}

/// The most revisions one [`BranchPushed`] or [`BranchCreated`] carries.
pub const MAX_PUSHED_REVISIONS: usize = 50;

/// The most bytes of a [`PushedRevision::message`]; a longer message is cut on a char boundary.
pub const MAX_MESSAGE_BYTES: usize = 1024;

/// One revision a push put on a branch.
///
/// Evolve additively — see [`BranchPushed`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushedRevision {
    /// The revision's signature, lowercase hex.
    pub signature: String,
    /// Its commit message, at most [`MAX_MESSAGE_BYTES`]; empty when it has none or it was not read
    /// (`revisions_truncated` is set then).
    pub message: String,
}

/// A branch was seen for the first time, at `head`.
///
/// Evolve additively — see [`BranchPushed`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BranchCreated {
    pub repository: String,
    pub branch: String,
    pub branch_name: String,
    pub head: String,
    /// The user loreserver's push event names for `head` of this branch, when the stream saw one
    /// before the reconcile that first saw the branch; `None` for a branch first seen without one
    /// (a sweep, a stream that was down, a rebuilt lore schema) and in an event emitted before
    /// this field existed.
    #[serde(default)]
    pub pushed_by: Option<String>,
    /// True when lore held no branch of this repository before the reconcile that saw this one (a
    /// first sighting of the repository or a rebuilt `lore` schema), so the branch may be old; false
    /// in an event emitted before this field existed.
    #[serde(default)]
    pub seeded: bool,
    /// The revisions of the branch above the revision it forked from, newest first: `head`'s
    /// first-parent line down to, not including, the fork point (the whole line when Lore names none),
    /// at most [`MAX_PUSHED_REVISIONS`]; empty for a `seeded` branch, whose history lore never
    /// reads, and in an event emitted before this field existed.
    #[serde(default)]
    pub revisions: Vec<PushedRevision>,
    /// True when `revisions` may not be the whole line: more than [`MAX_PUSHED_REVISIONS`], the
    /// reconcile's read budget spent, a read or a message read that failed, or a line that never met
    /// its end (a rewind or a force-push); false in an event emitted before this field existed.
    #[serde(default)]
    pub revisions_truncated: bool,
    /// True when the branch is the one loreserver named the repository's default when the reconcile
    /// read it; false when it names none, could not be read, and in an event emitted before this
    /// field existed.
    #[serde(default)]
    pub on_default_branch: bool,
}

/// A known branch is gone; `last_head` is the head it was last seen at.
///
/// Evolve additively — see [`BranchPushed`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BranchDeleted {
    pub repository: String,
    pub branch: String,
    pub branch_name: String,
    pub last_head: String,
}

/// A file lock on `path` in a branch was taken (`locked`) or released by `owner`.
///
/// Evolve additively — see [`BranchPushed`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LockChanged {
    pub repository: String,
    pub branch: String,
    pub path: String,
    pub hash: String,
    pub owner: String,
    pub locked: bool,
}

/// A repository named `name` was registered, unregistered or renamed (`change` is
/// [`CHANGE_REGISTERED`]/[`CHANGE_UNREGISTERED`]/[`CHANGE_RENAMED`]; for a rename `name` is the new
/// name). `by` is the caller: a user by its id, a service client as `client:<id>`. For
/// `registered` it is the caller whose insert created the row, which is the one that settles the
/// grant. A consumer must accept a `change` it does not know: the set grows additively.
///
/// Evolve additively — see [`BranchPushed`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepositoryChanged {
    pub repository: String,
    pub name: String,
    pub change: String,
    pub by: String,
}

/// `MinRetention { days: 30 }` on every lore topic: the durable log is the DELIVERY path, not
/// the archive — the authority is the Lore server and `lore.repositories`. The history policy
/// is IMMUTABLE after the first emit.
pub static BRANCH_PUSHED: LazyLock<EventType<BranchPushed>> =
    LazyLock::new(|| define("lore.branch_pushed", 1, HistoryPolicy::MinRetention { days: 30 }));

/// Retention as [`BRANCH_PUSHED`].
pub static BRANCH_CREATED: LazyLock<EventType<BranchCreated>> =
    LazyLock::new(|| define("lore.branch_created", 1, HistoryPolicy::MinRetention { days: 30 }));

/// Retention as [`BRANCH_PUSHED`].
pub static BRANCH_DELETED: LazyLock<EventType<BranchDeleted>> =
    LazyLock::new(|| define("lore.branch_deleted", 1, HistoryPolicy::MinRetention { days: 30 }));

/// Retention as [`BRANCH_PUSHED`].
pub static LOCK_CHANGED: LazyLock<EventType<LockChanged>> =
    LazyLock::new(|| define("lore.lock_changed", 1, HistoryPolicy::MinRetention { days: 30 }));

/// Retention as [`BRANCH_PUSHED`].
pub static REPOSITORY_CHANGED: LazyLock<EventType<RepositoryChanged>> =
    LazyLock::new(|| define("lore.repository_changed", 1, HistoryPolicy::MinRetention { days: 30 }));

/// Fully-POPULATED wire sample per defined `(topic, version)`: every field set, so
/// serde's actual JSON keys land in the golden and a silent `#[serde(rename)]` or a
/// reshaped field fails the blocking stage instead of poisoning retained durable JSON.
/// [`BranchPushed`] and [`BranchCreated`] have a second sample with their `Option` fields
/// `None` and their revisions empty, pinning their `null` shape (the Option-None convention).
#[doc(hidden)]
pub fn golden_samples() -> Vec<(&'static str, u32, serde_json::Value)> {
    const REPOSITORY: &str = "0123456789abcdef0123456789abcdef";
    const BRANCH: &str = "fedcba9876543210fedcba9876543210";
    vec![
        (
            "lore.branch_pushed",
            1,
            serde_json::to_value(BranchPushed {
                repository: REPOSITORY.to_string(),
                branch: BRANCH.to_string(),
                branch_name: "main".to_string(),
                previous_head: "aa".repeat(32),
                head: "bb".repeat(32),
                pushed_by: Some("user-1".to_string()),
                revision_number: Some(7),
                first_push: true,
                revisions: vec![PushedRevision { signature: "bb".repeat(32), message: "Fix the door".to_string() }],
                revisions_truncated: true,
                on_default_branch: true,
            })
            .expect("BranchPushed serializes to json"),
        ),
        (
            "lore.branch_pushed",
            1,
            serde_json::to_value(BranchPushed {
                repository: REPOSITORY.to_string(),
                branch: BRANCH.to_string(),
                branch_name: "main".to_string(),
                previous_head: "bb".repeat(32),
                head: "cc".repeat(32),
                pushed_by: None,
                revision_number: None,
                first_push: false,
                revisions: Vec::new(),
                revisions_truncated: false,
                on_default_branch: false,
            })
            .expect("BranchPushed serializes to json"),
        ),
        (
            "lore.branch_created",
            1,
            serde_json::to_value(BranchCreated {
                repository: REPOSITORY.to_string(),
                branch: BRANCH.to_string(),
                branch_name: "main".to_string(),
                head: "aa".repeat(32),
                pushed_by: Some("user-1".to_string()),
                seeded: true,
                revisions: vec![PushedRevision { signature: "aa".repeat(32), message: "Start the level".to_string() }],
                revisions_truncated: true,
                on_default_branch: true,
            })
            .expect("BranchCreated serializes to json"),
        ),
        (
            "lore.branch_created",
            1,
            serde_json::to_value(BranchCreated {
                repository: REPOSITORY.to_string(),
                branch: BRANCH.to_string(),
                branch_name: "dev".to_string(),
                head: "bb".repeat(32),
                pushed_by: None,
                seeded: false,
                revisions: Vec::new(),
                revisions_truncated: false,
                on_default_branch: false,
            })
            .expect("BranchCreated serializes to json"),
        ),
        (
            "lore.branch_deleted",
            1,
            serde_json::to_value(BranchDeleted {
                repository: REPOSITORY.to_string(),
                branch: BRANCH.to_string(),
                branch_name: "feature".to_string(),
                last_head: "cc".repeat(32),
            })
            .expect("BranchDeleted serializes to json"),
        ),
        (
            "lore.lock_changed",
            1,
            serde_json::to_value(LockChanged {
                repository: REPOSITORY.to_string(),
                branch: BRANCH.to_string(),
                path: "Content/Maps/Level1.umap".to_string(),
                hash: "dd".repeat(32),
                owner: "user-1".to_string(),
                locked: true,
            })
            .expect("LockChanged serializes to json"),
        ),
        (
            "lore.repository_changed",
            1,
            serde_json::to_value(RepositoryChanged {
                repository: REPOSITORY.to_string(),
                name: "game".to_string(),
                change: CHANGE_REGISTERED.to_string(),
                by: "user-1".to_string(),
            })
            .expect("RepositoryChanged serializes to json"),
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn branch_created_round_trips_its_fields_and_reads_an_older_payload_as_defaults() {
        let created = BranchCreated {
            repository: "0123456789abcdef0123456789abcdef".into(),
            branch: "fedcba9876543210fedcba9876543210".into(),
            branch_name: "feature".into(),
            head: "aa".repeat(32),
            pushed_by: Some("user-1".into()),
            seeded: true,
            revisions: vec![PushedRevision { signature: "aa".repeat(32), message: "Start".into() }],
            revisions_truncated: true,
            on_default_branch: true,
        };
        let json = serde_json::to_value(&created).unwrap();
        assert_eq!(json["pushed_by"], "user-1");
        assert_eq!(serde_json::from_value::<BranchCreated>(json).unwrap(), created);

        let mut older = serde_json::to_value(&created).unwrap();
        older.as_object_mut().unwrap().remove("pushed_by");
        older.as_object_mut().unwrap().remove("seeded");
        for key in ["revisions", "revisions_truncated", "on_default_branch"] {
            older.as_object_mut().unwrap().remove(key);
        }
        let read: BranchCreated = serde_json::from_value(older).unwrap();
        let want = BranchCreated {
            pushed_by: None,
            seeded: false,
            revisions: Vec::new(),
            revisions_truncated: false,
            on_default_branch: false,
            ..created
        };
        assert_eq!(read, want, "a payload from before the fields has no pusher, no revisions and is not seeded");
    }

    #[test]
    fn branch_pushed_round_trips_its_fields_and_reads_an_older_payload_as_defaults() {
        let pushed = BranchPushed {
            repository: "0123456789abcdef0123456789abcdef".into(),
            branch: "fedcba9876543210fedcba9876543210".into(),
            branch_name: "feature".into(),
            previous_head: "aa".repeat(32),
            head: "bb".repeat(32),
            pushed_by: Some("user-1".into()),
            revision_number: Some(3),
            first_push: true,
            revisions: vec![PushedRevision { signature: "bb".repeat(32), message: "Fix".into() }],
            revisions_truncated: true,
            on_default_branch: true,
        };
        let json = serde_json::to_value(&pushed).unwrap();
        assert_eq!(json["first_push"], true);
        assert_eq!(json["revisions"][0]["message"], "Fix");
        assert_eq!(serde_json::from_value::<BranchPushed>(json).unwrap(), pushed);

        let mut older = serde_json::to_value(&pushed).unwrap();
        for key in ["first_push", "revisions", "revisions_truncated", "on_default_branch"] {
            older.as_object_mut().unwrap().remove(key);
        }
        let read: BranchPushed = serde_json::from_value(older).unwrap();
        let want = BranchPushed {
            first_push: false,
            revisions: Vec::new(),
            revisions_truncated: false,
            on_default_branch: false,
            ..pushed
        };
        assert_eq!(read, want, "a payload from before the fields is no first push and carries no revisions");
    }
}

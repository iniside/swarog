//! `lorehubevents` — the published event vocabulary of the "lorehub" domain: what happened to a
//! Lore repository's branches, locks and registration. Anyone who reacts to it imports this;
//! nobody imports the lorehub implementation.
//!
//! Every id is lowercase hex: a repository is 32 characters, the form of its authz resource.
//! The topics ride the **durable** plane. [`REPOSITORY_CHANGED`] is emitted INSIDE the
//! transaction that marks a `lorehub.repositories` row granted, renames a granted one or deletes a
//! granted one, so the event is durable iff the registration change is.
//!
//! A branch's first sighting emits [`BRANCH_CREATED`] only, its `head` being the state; a later
//! head change emits [`BRANCH_PUSHED`]. A branch created after lorehub first saw its repository, with
//! no pusher, has its first head change emitted with [`BranchPushed::first_push`] set. Both carry
//! the revisions the change put on the branch ([`PushedRevision`]) and whether the branch is the
//! repository's default.
//!
//! [`WATCH_NOTIFIED`] is addressed to users, not a fact about a repository: it names who watches one, so
//! nothing but the inbox takes it.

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
    /// The first head change of a branch whose `lorehub.branch_created` had `seeded` false and no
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

/// The most bytes of a [`PushedRevision::message`]; a longer message keeps its last paragraph when that
/// is at most half the limit, after its start cut on a char boundary and a blank line, and otherwise
/// only its start, cut on a char boundary.
pub const MAX_MESSAGE_BYTES: usize = 1024;

/// One revision a push put on a branch.
///
/// Evolve additively — see [`BranchPushed`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushedRevision {
    /// The revision's signature, lowercase hex.
    pub signature: String,
    /// Its commit message, at most [`MAX_MESSAGE_BYTES`]; empty when it has none or it was not read
    /// (`revisions_truncated` is set then). A longer message keeps its last paragraph (its
    /// trailers) when that paragraph is at most half the limit, and loses the end of the body
    /// before it; otherwise it keeps its start.
    pub message: String,
    /// When the revision was committed, in microseconds since the epoch (Lore stores milliseconds);
    /// `None` when its metadata holds no timestamp, it was not read, or the event predates the field.
    #[serde(default)]
    pub committed_at: Option<i64>,
    /// Lore's `committed-by`, as the Lore client stamped it at commit. Declared, never verified, and
    /// not necessarily a swarog user id; never use it for authorization (`pushed_by` of the event is
    /// the verified actor).
    #[serde(default)]
    pub committed_by: Option<String>,
    /// Lore's `created-by`, the origin of the work: set by the caller, or by the Lore client to the
    /// committer when unset. Declared, never verified, like `committed_by`.
    #[serde(default)]
    pub created_by: Option<String>,
    /// Whether lorehub read the revision's metadata (true too for empty metadata); `false` for a
    /// metadata blob that could not be read, whose fields are then empty, and for an event from
    /// before the field.
    #[serde(default)]
    pub metadata_read: bool,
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
    /// (a sweep, a stream that was down, a rebuilt lorehub schema) and in an event emitted before
    /// this field existed.
    #[serde(default)]
    pub pushed_by: Option<String>,
    /// True when lorehub held no branch of this repository before the reconcile that saw this one (a
    /// first sighting of the repository or a rebuilt `lorehub` schema), so the branch may be old; false
    /// in an event emitted before this field existed.
    #[serde(default)]
    pub seeded: bool,
    /// The revisions of the branch above the revision it forked from, newest first: `head`'s
    /// first-parent line down to, not including, the fork point (the whole line when Lore names none),
    /// at most [`MAX_PUSHED_REVISIONS`]; empty for a `seeded` branch, whose history lorehub never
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

/// [`WatchNotified::kind`] of a push to the repository's default branch: `subject` is the new head.
pub const WATCH_PUSHED: &str = "pushed";
/// [`WatchNotified::kind`] of a merge request opened or made ready: `subject` is its id.
pub const WATCH_MERGE_REQUEST_OPENED: &str = "merge_request_opened";

/// The most recipients one [`WatchNotified`] names; a repository with more watchers gets several.
pub const MAX_WATCH_RECIPIENTS: usize = 100;

/// Something happened in a repository that `recipient_ids` watch. lorehub asked authz for each one's
/// `read` right before it emitted this, so a consumer writes the inbox rows and calls nobody. Emitted
/// by the notice worker and never by the change itself, so it reaches no webhook and no activity feed.
/// A consumer must accept a `kind` it does not know: the set grows additively.
///
/// Evolve additively — see [`BranchPushed`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatchNotified {
    /// The notice, the same in every event it is split into and in any repeat of it: a merge request's
    /// id, or one drawn for the push. With `kind` and the recipient it is a consumer's dedup key.
    pub notice_id: String,
    /// [`WATCH_PUSHED`] or [`WATCH_MERGE_REQUEST_OPENED`].
    pub kind: String,
    pub repository: String,
    pub repository_name: String,
    /// Who did it, never a recipient; empty when unknown.
    pub actor_handle: String,
    pub subject: String,
    /// The merge request's number; 0 for a push.
    pub number: i64,
    /// The merge request's title; empty for a push.
    pub title: String,
    /// The pushed branch; empty for a merge request.
    pub branch_name: String,
    /// At most [`MAX_WATCH_RECIPIENTS`], never empty.
    pub recipient_ids: Vec<String>,
}

/// `MinRetention { days: 30 }` on every lorehub topic: the durable log is the DELIVERY path, not
/// the archive — the authority is the Lore server and `lorehub.repositories`. The history policy
/// is IMMUTABLE after the first emit.
pub static BRANCH_PUSHED: LazyLock<EventType<BranchPushed>> =
    LazyLock::new(|| define("lorehub.branch_pushed", 1, HistoryPolicy::MinRetention { days: 30 }));

/// Retention as [`BRANCH_PUSHED`].
pub static BRANCH_CREATED: LazyLock<EventType<BranchCreated>> =
    LazyLock::new(|| define("lorehub.branch_created", 1, HistoryPolicy::MinRetention { days: 30 }));

/// Retention as [`BRANCH_PUSHED`].
pub static BRANCH_DELETED: LazyLock<EventType<BranchDeleted>> =
    LazyLock::new(|| define("lorehub.branch_deleted", 1, HistoryPolicy::MinRetention { days: 30 }));

/// Retention as [`BRANCH_PUSHED`].
pub static LOCK_CHANGED: LazyLock<EventType<LockChanged>> =
    LazyLock::new(|| define("lorehub.lock_changed", 1, HistoryPolicy::MinRetention { days: 30 }));

/// Retention as [`BRANCH_PUSHED`].
pub static REPOSITORY_CHANGED: LazyLock<EventType<RepositoryChanged>> = LazyLock::new(|| {
    define(
        "lorehub.repository_changed",
        1,
        HistoryPolicy::MinRetention { days: 30 },
    )
});

/// Retention as [`BRANCH_PUSHED`].
pub static WATCH_NOTIFIED: LazyLock<EventType<WatchNotified>> =
    LazyLock::new(|| define("lorehub.watch_notified", 1, HistoryPolicy::MinRetention { days: 30 }));

/// Fully-POPULATED wire sample per defined `(topic, version)`: every field set, so
/// serde's actual JSON keys land in the golden and a silent `#[serde(rename)]` or a
/// reshaped field fails the blocking stage instead of poisoning retained durable JSON.
/// [`BranchPushed`] and [`BranchCreated`] have a second sample with their `Option` fields
/// `None`, their revisions' too, pinning their `null` shape (the Option-None convention).
#[doc(hidden)]
pub fn golden_samples() -> Vec<(&'static str, u32, serde_json::Value)> {
    const REPOSITORY: &str = "0123456789abcdef0123456789abcdef";
    const BRANCH: &str = "fedcba9876543210fedcba9876543210";
    vec![
        (
            "lorehub.branch_pushed",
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
                revisions: vec![PushedRevision {
                    signature: "bb".repeat(32),
                    message: "Fix the door\n\nTask: TRK-12".to_string(),
                    committed_at: Some(1_765_630_000_000_000),
                    committed_by: Some("user-1".to_string()),
                    created_by: Some("user-1".to_string()),
                    metadata_read: true,
                }],
                revisions_truncated: true,
                on_default_branch: true,
            })
            .expect("BranchPushed serializes to json"),
        ),
        (
            "lorehub.branch_pushed",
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
                revisions: vec![PushedRevision {
                    signature: "cc".repeat(32),
                    ..PushedRevision::default()
                }],
                revisions_truncated: false,
                on_default_branch: false,
            })
            .expect("BranchPushed serializes to json"),
        ),
        (
            "lorehub.branch_created",
            1,
            serde_json::to_value(BranchCreated {
                repository: REPOSITORY.to_string(),
                branch: BRANCH.to_string(),
                branch_name: "main".to_string(),
                head: "aa".repeat(32),
                pushed_by: Some("user-1".to_string()),
                seeded: true,
                revisions: vec![PushedRevision {
                    signature: "aa".repeat(32),
                    message: "Start the level".to_string(),
                    committed_at: Some(1_765_630_000_000_000),
                    committed_by: Some("user-1".to_string()),
                    created_by: Some("user-1".to_string()),
                    metadata_read: true,
                }],
                revisions_truncated: true,
                on_default_branch: true,
            })
            .expect("BranchCreated serializes to json"),
        ),
        (
            "lorehub.branch_created",
            1,
            serde_json::to_value(BranchCreated {
                repository: REPOSITORY.to_string(),
                branch: BRANCH.to_string(),
                branch_name: "dev".to_string(),
                head: "bb".repeat(32),
                pushed_by: None,
                seeded: false,
                revisions: vec![PushedRevision {
                    signature: "bb".repeat(32),
                    ..PushedRevision::default()
                }],
                revisions_truncated: false,
                on_default_branch: false,
            })
            .expect("BranchCreated serializes to json"),
        ),
        (
            "lorehub.branch_deleted",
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
            "lorehub.lock_changed",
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
            "lorehub.repository_changed",
            1,
            serde_json::to_value(RepositoryChanged {
                repository: REPOSITORY.to_string(),
                name: "game".to_string(),
                change: CHANGE_REGISTERED.to_string(),
                by: "user-1".to_string(),
            })
            .expect("RepositoryChanged serializes to json"),
        ),
        (
            "lorehub.watch_notified",
            1,
            serde_json::to_value(WatchNotified {
                notice_id: "0b5c1c1e-6a53-4b7e-9d0a-6f3f0f6a1c11".to_string(),
                kind: WATCH_MERGE_REQUEST_OPENED.to_string(),
                repository: REPOSITORY.to_string(),
                repository_name: "games/ashfall".to_string(),
                actor_handle: "ann#0001".to_string(),
                subject: "0b5c1c1e-6a53-4b7e-9d0a-6f3f0f6a1c11".to_string(),
                number: 12,
                title: "Fix the door".to_string(),
                branch_name: "main".to_string(),
                recipient_ids: vec!["user-1".to_string()],
            })
            .expect("WatchNotified serializes to json"),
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
            revisions: vec![PushedRevision {
                signature: "aa".repeat(32),
                message: "Start".into(),
                ..PushedRevision::default()
            }],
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
        assert_eq!(
            read, want,
            "a payload from before the fields has no pusher, no revisions and is not seeded"
        );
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
            revisions: vec![PushedRevision {
                signature: "bb".repeat(32),
                message: "Fix".into(),
                ..PushedRevision::default()
            }],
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
        assert_eq!(
            read, want,
            "a payload from before the fields is no first push and carries no revisions"
        );
    }
    #[test]
    fn a_pushed_revision_round_trips_its_metadata_and_reads_an_older_one_as_unread() {
        let revision = PushedRevision {
            signature: "cc".repeat(32),
            message: "Fix\n\nTask: TRK-3".into(),
            committed_at: Some(1_765_630_000_123_000),
            committed_by: Some("committer".into()),
            created_by: Some("creator".into()),
            metadata_read: true,
        };
        let json = serde_json::to_value(&revision).unwrap();
        assert_eq!(json["committed_at"], 1_765_630_000_123_000i64);
        assert_eq!(serde_json::from_value::<PushedRevision>(json).unwrap(), revision);

        let older = serde_json::json!({"signature": "cc".repeat(32), "message": "Fix"});
        let read: PushedRevision = serde_json::from_value(older).unwrap();
        let want = PushedRevision {
            signature: "cc".repeat(32),
            message: "Fix".into(),
            ..PushedRevision::default()
        };
        assert_eq!(
            read, want,
            "a revision from before the fields has no metadata and was not read"
        );
        assert!(!read.metadata_read);
    }
}

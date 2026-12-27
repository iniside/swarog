//! Why a change on a new branch got no merge request, as it is stored with the change and shown.

use lorehubapi::{ChangeRefusal, CreateRefusal, FileRefusal, PushRefusal};
use reviewapi::{RefusedFile, REFUSED_FILES, REFUSED_LOCKED, REFUSED_NAME_TAKEN, REFUSED_OTHER_CHANGE};

use crate::merge_refusals::{BUSY, NOT_ALLOWED, NOT_FOUND, NOT_SET_UP, TOKEN_REFUSED, TOO_LATE, TOO_SLOW, UNREACHABLE};

pub(crate) const NAME: &str = "name";
pub(crate) const ID_TAKEN: &str = "id_taken";
pub(crate) const START: &str = "start";
pub(crate) const START_UNREAD: &str = "start_unread";
pub(crate) const HEAD_MOVED: &str = "head_moved";
pub(crate) const NOTHING_CHANGED: &str = "nothing_changed";
pub(crate) const TOO_LARGE: &str = "too_large";
pub(crate) const TARGET_GONE: &str = "target_gone";
pub(crate) const NO_ANSWER: &str = "no_answer";
pub(crate) const UNSETTLED: &str = "unsettled";

/// A refusal of one step, and whether the same change can never pass it.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Refusal {
    pub(crate) reason: &'static str,
    pub(crate) lasting: bool,
    pub(crate) files: Vec<RefusedFile>,
}

impl Refusal {
    fn new(reason: &'static str, lasting: bool) -> Refusal {
        Refusal {
            reason,
            lasting,
            files: Vec::new(),
        }
    }

    pub(crate) fn lasting(reason: &'static str) -> Refusal {
        Refusal::new(reason, true)
    }
}

pub(crate) fn of_create(refusal: &CreateRefusal) -> Refusal {
    let reason = match refusal {
        CreateRefusal::Name => NAME,
        CreateRefusal::NameTaken => REFUSED_NAME_TAKEN,
        CreateRefusal::IdTaken => ID_TAKEN,
        CreateRefusal::StartNotOnParent | CreateRefusal::Start => START,
        CreateRefusal::StartUnread => START_UNREAD,
        CreateRefusal::TooSlow => TOO_SLOW,
        CreateRefusal::NotFound => NOT_FOUND,
        CreateRefusal::TokenRefused => TOKEN_REFUSED,
        CreateRefusal::Agent | CreateRefusal::NotAllowed => NOT_ALLOWED,
        CreateRefusal::NotSetUp { .. } => NOT_SET_UP,
        CreateRefusal::Unreachable => UNREACHABLE,
    };
    Refusal::new(reason, refusal.is_lasting())
}

pub(crate) fn of_build(refusal: ChangeRefusal) -> Refusal {
    match refusal {
        ChangeRefusal::HeadMoved { .. } => Refusal::lasting(HEAD_MOVED),
        ChangeRefusal::Files { files } => Refusal {
            files: files.into_iter().map(refused_file).collect(),
            ..Refusal::lasting(REFUSED_FILES)
        },
        ChangeRefusal::NothingChanged => Refusal::lasting(NOTHING_CHANGED),
        ChangeRefusal::TooLarge { .. } => Refusal::lasting(TOO_LARGE),
        ChangeRefusal::StartNotOnParent => Refusal::lasting(START),
        ChangeRefusal::StartUnread => Refusal::new(START_UNREAD, false),
        ChangeRefusal::NotFound => Refusal::lasting(NOT_FOUND),
        ChangeRefusal::Agent | ChangeRefusal::NotAllowed => Refusal::lasting(NOT_ALLOWED),
        ChangeRefusal::Busy => Refusal::new(BUSY, false),
        ChangeRefusal::TooSlow => Refusal::new(TOO_SLOW, false),
        ChangeRefusal::TokenRefused => Refusal::new(TOKEN_REFUSED, false),
        ChangeRefusal::NotSetUp { .. } => Refusal::new(NOT_SET_UP, false),
        ChangeRefusal::Unreachable => Refusal::new(UNREACHABLE, false),
    }
}

pub(crate) fn of_push(refusal: &PushRefusal) -> Refusal {
    match refusal {
        PushRefusal::TargetMoved => Refusal::lasting(HEAD_MOVED),
        PushRefusal::NotFound => Refusal::lasting(NOT_FOUND),
        PushRefusal::NotAllowed => Refusal::lasting(NOT_ALLOWED),
        PushRefusal::Locked { .. } => Refusal::new(REFUSED_LOCKED, false),
        PushRefusal::TooLate => Refusal::new(TOO_LATE, false),
        PushRefusal::TokenRefused => Refusal::new(TOKEN_REFUSED, false),
        PushRefusal::NotSetUp { .. } => Refusal::new(NOT_SET_UP, false),
        PushRefusal::NotTheMerge | PushRefusal::Unreachable => Refusal::new(UNREACHABLE, false),
    }
}

fn refused_file(file: lorehubapi::RefusedFile) -> RefusedFile {
    let reason = match file.reason {
        FileRefusal::Name => "name",
        FileRefusal::Windows => "windows",
        FileRefusal::Link => "link",
        FileRefusal::Missing => "missing",
        FileRefusal::Exists => "exists",
        FileRefusal::OtherCase => "other_case",
        FileRefusal::Folder => "folder",
        FileRefusal::InsideFile => "inside_file",
        FileRefusal::Repeated => "repeated",
        FileRefusal::Content => "content",
        // Of content stored before, which review never names.
        FileRefusal::FileId => "file_id",
        FileRefusal::NotStored => "not_stored",
        FileRefusal::Incomplete => "incomplete",
        FileRefusal::OtherSize => "other_size",
        FileRefusal::Cut => "cut",
        FileRefusal::TooLarge => "too_large",
        FileRefusal::TooMuch => "too_much",
    };
    RefusedFile {
        path: file.path,
        reason: reason.to_string(),
        at: file.at.unwrap_or_default(),
    }
}

/// What a person reads for `reason`.
pub(crate) fn text(reason: &str) -> &'static str {
    match reason {
        REFUSED_OTHER_CHANGE => {
            "another change was already sent for this new branch; start again from the page you came from"
        }
        NAME => "a branch cannot have this name; choose another one",
        REFUSED_NAME_TAKEN => "a branch of this name exists already; choose another name",
        ID_TAKEN => "this new branch exists already with other content; start again from the page you came from",
        START => "the branch you started from does not have this revision; reload the page, then try again",
        START_UNREAD => "the history of the branch you started from could not be read; try again",
        HEAD_MOVED => "somebody else pushed to the new branch first, so your change is not on it; choose another name",
        REFUSED_FILES => "some files cannot be changed as asked; correct them, then try again",
        NOTHING_CHANGED => "the files already are as you want them, so there is nothing to change",
        TOO_LARGE => "the files are too large to change here; commit them from a working copy",
        TARGET_GONE => {
            "the change is on the new branch, but the target branch was deleted; open a merge request into another one"
        }
        NO_ANSWER => "the server did not say whether the new branch was created; try again under another name",
        UNSETTLED => {
            "the change was sent, but no merge request could be opened; look at the new branch, and open one there"
        }
        REFUSED_LOCKED => "somebody else holds a lock on files you changed; ask them to release it, then try again",
        BUSY => "the server is preparing other changes; try again in a moment",
        TOO_SLOW | TOO_LATE => {
            "preparing the change took too long; try again, and commit from a working copy if it stays so"
        }
        NOT_FOUND => "the repository or a branch is not on the server; reload the page",
        TOKEN_REFUSED => "the server did not accept your sign-in for this repository; sign in again, then try again",
        NOT_ALLOWED => "you may not create a branch or push in this repository",
        NOT_SET_UP => "changing files from the portal is not set up on this server; commit from a working copy",
        _ => "the server could not be reached; try again",
    }
}

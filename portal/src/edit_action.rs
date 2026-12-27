//! What the pages that change a file say after a press: why the change was not made, or that no answer came. The states
//! and texts are those of UILayout/portal/file-edit.html, file-new.html and file-delete.html.

use axum::http::StatusCode;
use serde::Serialize;

use crate::gateway::changes::{ChangeRefusal, CommitRefusal, LockInWay, RefusedFile, REQUEST_TOO_LARGE};
use crate::limits::{MAX_CHANGE_BYTES, MAX_COMMIT_MESSAGE_BYTES};
use crate::merge_request_forms::sentence;
use crate::source_branch::{branch, mono, plain, rev, Segment};

/// What a page does to its file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Kind {
    Edit,
    New,
    Delete,
}

/// What one press came to; a press that made the change is a redirect.
pub(crate) enum Outcome {
    NothingChanged,
    /// The file would have this many bytes.
    TooLarge(usize),
    /// The message is empty.
    NoMessage,
    MessageTooLong,
    /// The typed text holds a NUL.
    Nul,
    /// The typed path is empty, or a name of it is empty, `.` or `..`.
    BadPath,
    /// No branch has the name typed as the target.
    NoTarget(String),
    /// The file has mixed line ends and too many of its lines moved to tell which stayed.
    TooMuchMoved,
    /// The branch is at another head, `head` when it was read.
    HeadMoved {
        head: Option<String>,
        file: FileThere,
    },
    /// The branch at `head` is as the change would make it.
    AlreadyThere {
        head: String,
    },
    /// lorehub answered why the change was not committed.
    Refused(CommitRefusal),
    /// review answered why the change has no merge request.
    Proposed(ChangeRefusal),
    /// The gateway, lorehub or review refused the caller or the change: its reason.
    Denied(String),
    /// The caller may not write.
    NoWrite,
    NoBranch,
    /// The file could not be read as it was when the page was opened.
    Unread,
    /// The gateway has no such op, or what it names is gone.
    Unoffered,
    /// The server answered that it did not get as far as the push, or was not asked.
    NotStarted,
    /// The repository token could not be had, or the login was refused.
    NoSignIn,
    /// The form came without a live session, and nothing was asked for it.
    SignedOut,
    /// The form came with a session whose login could not be renewed.
    SignInUnanswered,
    /// The form is of another sign-in than the one it came with.
    OtherSignIn,
    /// The form is not one this page wrote, or its text was damaged on the way.
    Damaged,
    /// No answer: the change may be on the branch or still land. The branch's head as read since.
    Unanswered {
        head: Option<String>,
    },
    /// The new branch and its request are not finished; the same form goes on with them.
    Running,
    /// No answer about the new branch and its request.
    ProposalUnanswered,
}

/// The changed file at the head a branch moved to.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum FileThere {
    /// As the person saw it; the page now names the new head.
    Untouched,
    Changed,
    Unknown,
}

/// The page a banner links.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Look {
    /// The page the form was opened from.
    Branch,
    /// The files of the branch: the page of a deleted file is gone.
    Files,
    NewBranch,
    Requests,
    SignIn,
}

/// The banner over the page.
pub(crate) struct Told {
    pub(crate) class: &'static str,
    pub(crate) text: Vec<Segment>,
    pub(crate) look: Option<Look>,
}

/// The change a press was for.
#[derive(Clone, Copy)]
pub(crate) struct Press<'a> {
    pub(crate) kind: Kind,
    pub(crate) path: &'a str,
    /// The branch the page reads.
    pub(crate) on: &'a str,
    /// The new branch it was to go to; none for `on` itself.
    pub(crate) to: Option<&'a str>,
}

type Answer = (StatusCode, Told);

impl Press<'_> {
    fn not(&self) -> &'static str {
        match self.kind {
            Kind::Edit => "Not saved",
            Kind::New => "Not created",
            Kind::Delete => "Not deleted",
        }
    }

    /// The button's label.
    fn again(&self) -> &'static str {
        match self.kind {
            Kind::Edit => "Save changes",
            Kind::New => "Create file",
            Kind::Delete => "Delete file",
        }
    }

    fn text_kept(&self) -> &'static str {
        match self.kind {
            Kind::Delete => "",
            _ => " Your text is kept.",
        }
    }

    /// The end of a refusal. A form for a new branch may have been sent before, so only what review found out about
    /// the change itself says that nothing was written.
    fn kept(&self) -> String {
        match self.to {
            Some(_) => self.text_kept().to_string(),
            None => self.nothing_written(),
        }
    }

    fn nothing_written(&self) -> String {
        format!(" Nothing was written.{}", self.text_kept())
    }

    fn refused(&self, status: StatusCode, mut why: Vec<Segment>) -> Answer {
        let mut text = vec![plain(format!("{}: ", self.not()))];
        text.append(&mut why);
        let told = Told {
            class: "err",
            text,
            look: None,
        };
        (status, told)
    }

    fn said(&self, status: StatusCode, why: &str) -> Answer {
        self.refused(status, vec![plain(format!("{why}{}", self.kept()))])
    }

    fn conflict(&self, why: &str) -> Answer {
        self.said(StatusCode::CONFLICT, why)
    }

    fn later(&self, why: &str) -> Answer {
        let text = format!("{why}{} Try again in a moment.", self.kept());
        self.refused(StatusCode::SERVICE_UNAVAILABLE, vec![plain(text)])
    }

    fn too_large(&self, bytes: usize) -> Answer {
        let limit = MAX_CHANGE_BYTES / 1024;
        let text = format!(
            "the file would be {} KiB, and up to {limit} KiB can be saved here. Your text is kept. Make the change \
             smaller, or use the Lore client.",
            bytes.div_ceil(1024)
        );
        self.refused(StatusCode::PAYLOAD_TOO_LARGE, vec![plain(text)])
    }

    fn request_too_large(&self) -> Answer {
        let text = format!(
            "the text is under {} KiB, but the request that carries it is too large. Your text is kept. Use the Lore \
             client.",
            MAX_CHANGE_BYTES / 1024
        );
        self.refused(StatusCode::PAYLOAD_TOO_LARGE, vec![plain(text)])
    }

    fn moved(&self, head: Option<&str>, file: FileThere) -> Answer {
        let mut text = vec![branch(self.on), plain(" got a new revision")];
        if let Some(head) = head {
            text.extend([plain(", "), mono(rev(head))]);
        }
        let next = match (file, self.kind) {
            (FileThere::Untouched, Kind::Edit) => {
                " This file did not change there: save again to put your change on top."
            }
            (FileThere::Untouched, Kind::New) => " The path is still free there: press Create file again.",
            (FileThere::Untouched, Kind::Delete) => " This file did not change there: press Delete file again.",
            (FileThere::Changed, Kind::Edit) => {
                " This file changed there too. Put your change on a new branch, or copy your text and open the file \
                 again."
            }
            (FileThere::Changed, Kind::New) => " The path is taken there now: choose another one.",
            (FileThere::Changed, Kind::Delete) => " This file changed there. Look at it before you delete it.",
            (FileThere::Unknown, Kind::Delete) => " Open the page again.",
            (FileThere::Unknown, _) => " Copy your text and open the page again.",
        };
        text.push(plain(format!(".{}{next}", self.nothing_written())));
        looking(self.refused(StatusCode::CONFLICT, text), Look::Branch)
    }

    /// The branch, where the file may be gone.
    fn files(&self) -> Look {
        match self.kind {
            Kind::Delete => Look::Files,
            _ => Look::Branch,
        }
    }

    fn locked(&self, locks: &[LockInWay]) -> Answer {
        let lock = locks.first();
        let who = lock.map_or("", |lock| lock.owner_handle.as_str());
        let who = if who.is_empty() { "somebody else" } else { who };
        let text = vec![
            plain(format!("{who} holds a lock on ")),
            mono(lock.map_or(self.path, |lock| lock.path.as_str())),
            plain(" on "),
            branch(self.to.unwrap_or(self.on)),
            plain(format!(".{}", self.kept())),
        ];
        self.refused(StatusCode::CONFLICT, text)
    }

    /// Why a file cannot be changed as asked. `repeated` and `content` are of changes these pages do not send.
    fn file(&self, files: &[RefusedFile]) -> Answer {
        let kept = self.nothing_written();
        let Some(file) = files.first() else {
            let why = format!("the Lore server does not take a change of this file. Use the Lore client.{kept}");
            return self.refused(StatusCode::CONFLICT, vec![plain(why)]);
        };
        let path = if file.path.is_empty() { self.path } else { &file.path };
        let at = if file.at.is_empty() { path } else { &file.at };
        let named = |name: &str, rest: &str| vec![mono(name), plain(format!("{rest}{kept}"))];
        let text = match file.reason.as_str() {
            "name" => vec![plain(format!("this name is reserved or not allowed.{kept}"))],
            "windows" => vec![
                plain("Windows cannot hold a file or folder named "),
                mono(at),
                plain(format!(". Choose another name.{kept}")),
            ],
            "link" => named(path, " is a link to another repository, or lies under one."),
            "missing" => vec![plain(format!("the file is no longer on this branch.{kept}"))],
            "exists" => named(
                path,
                " already exists. Names that differ only in case count as the same.",
            ),
            "other_case" => named(at, " already exists. Names that differ only in case count as the same."),
            "folder" => named(path, " is a folder."),
            "inside_file" => named(at, " is a file, so nothing can be inside it."),
            _ => vec![plain(format!(
                "the Lore server does not take a change of this file. Use the Lore client.{kept}"
            ))],
        };
        let answer = self.refused(StatusCode::CONFLICT, text);
        match file.reason.as_str() {
            "missing" => looking(answer, self.files()),
            _ => answer,
        }
    }

    /// Why lorehub refused, told as its reason.
    fn commit_refused(&self, refusal: &CommitRefusal) -> Answer {
        match refusal.reason.as_str() {
            "nothing_changed" => told_of(&Outcome::NothingChanged, self),
            "head_moved" => self.moved(None, FileThere::Unknown),
            "locked" => self.locked(&refusal.locks),
            "not_allowed" => {
                let text = vec![
                    plain("the Lore server refused the push to "),
                    branch(self.on),
                    plain(format!(". Choose a new branch.{}", self.kept())),
                ];
                self.refused(StatusCode::FORBIDDEN, text)
            }
            "files" => self.file(&refusal.files),
            REQUEST_TOO_LARGE => self.request_too_large(),
            "token_refused" => told_of(&Outcome::NoSignIn, self),
            "not_found" => self.conflict("the repository or the branch is gone."),
            "too_large" => self.conflict("the file is too large to be saved here. Use the Lore client."),
            "not_set_up" => self.conflict("this server cannot change files from the portal. Use the Lore client."),
            "busy" => self.later("the server is busy."),
            "too_slow" => self.later("preparing the change took too long."),
            "unreachable" => self.later("the Lore server is not reachable."),
            _ => self.conflict("the server refused the change."),
        }
    }

    /// Why review refused. A reason with no words here is told in review's own.
    fn proposal_refused(&self, refusal: &ChangeRefusal) -> Answer {
        let name = self.to.unwrap_or_default();
        match refusal.reason.as_str() {
            "nothing_changed" => told_of(&Outcome::NothingChanged, self),
            "files" => self.file(&refusal.files),
            "locked" => self.locked(&refusal.locks),
            REQUEST_TOO_LARGE => self.request_too_large(),
            "token_refused" => told_of(&Outcome::NoSignIn, self),
            "name_taken" => {
                let text = vec![
                    plain("a branch with the name "),
                    branch(name),
                    plain(format!(" exists. Choose another name.{}", self.nothing_written())),
                ];
                self.refused(StatusCode::CONFLICT, text)
            }
            "other_change" => {
                let why = "an earlier press of this form sent another change, which may be on a new branch already. Look \
                           at the merge requests. To send this one as well, choose another branch name and press again.";
                looking(self.conflict(why), Look::Requests)
            }
            // The change was pushed; only its request is missing.
            "target_gone" | "unsettled" => {
                let told = Told {
                    class: "warn",
                    text: vec![plain(sentence(&refusal.text))],
                    look: Some(Look::NewBranch),
                };
                (StatusCode::CONFLICT, told)
            }
            _ => {
                let mut why = refusal.text.clone();
                if why.is_empty() {
                    why.push_str("the server refused the change");
                }
                let status = match refusal.lasting {
                    true => StatusCode::CONFLICT,
                    false => StatusCode::SERVICE_UNAVAILABLE,
                };
                self.said(status, &format!("{why}."))
            }
        }
    }
}

fn looking(mut answer: Answer, look: Look) -> Answer {
    answer.1.look = Some(look);
    answer
}

fn told(status: StatusCode, class: &'static str, text: Vec<Segment>, look: Option<Look>) -> Answer {
    (status, Told { class, text, look })
}

/// The status and banner of `outcome` for `press`.
pub(crate) fn told_of(outcome: &Outcome, press: &Press<'_>) -> (StatusCode, Told) {
    match outcome {
        Outcome::NothingChanged => {
            let text = vec![plain("Nothing to save: the file is as it was.")];
            told(StatusCode::OK, "warn", text, None)
        }
        Outcome::TooLarge(bytes) => press.too_large(*bytes),
        Outcome::NoMessage => press.said(StatusCode::BAD_REQUEST, "the revision needs a message."),
        Outcome::MessageTooLong => {
            let why = format!("the message is over {MAX_COMMIT_MESSAGE_BYTES} bytes.");
            press.said(StatusCode::BAD_REQUEST, &why)
        }
        Outcome::Nul => press.said(StatusCode::BAD_REQUEST, "a NUL character would make the file binary."),
        Outcome::BadPath => press.said(
            StatusCode::BAD_REQUEST,
            "the path needs a file name. Put / between folders, with no empty name, no . and no .. in it.",
        ),
        Outcome::NoTarget(name) => {
            let text = vec![
                plain("there is no branch "),
                branch(name),
                plain(format!(" to be the target.{}", press.kept())),
            ];
            press.refused(StatusCode::BAD_REQUEST, text)
        }
        Outcome::TooMuchMoved => press.conflict(
            "this file has mixed line ends, and too many of its lines moved to keep the ends of the others. Make the \
             change in smaller steps, or use the Lore client.",
        ),
        Outcome::HeadMoved { head, file } => press.moved(head.as_deref(), *file),
        Outcome::AlreadyThere { head } => {
            let (is, before) = match press.kind {
                Kind::Delete => (" no longer has this file, at ", "deleted"),
                Kind::New => (" already holds this file with this text, at ", "created"),
                Kind::Edit => (" already holds this text, at ", "saved"),
            };
            let text = vec![
                branch(press.on),
                plain(is),
                mono(rev(head)),
                plain(format!(". An earlier press may have {before} it.")),
            ];
            told(StatusCode::OK, "info", text, Some(press.files()))
        }
        Outcome::Refused(why) => press.commit_refused(why),
        Outcome::Proposed(why) => press.proposal_refused(why),
        Outcome::Denied(reason) => {
            let reason = sentence(reason.strip_prefix("lorehub: ").unwrap_or(reason));
            press.said(StatusCode::FORBIDDEN, &reason)
        }
        Outcome::NoWrite => press.said(StatusCode::FORBIDDEN, "you need the right to write to this repository."),
        Outcome::NoBranch => {
            let text = vec![
                plain("there is no branch "),
                branch(press.on),
                plain(format!(" any more.{}", press.kept())),
            ];
            press.refused(StatusCode::CONFLICT, text)
        }
        Outcome::Unread => press.conflict(match press.kind {
            Kind::Delete => "the file could not be read as it was when you opened the page. Open it again.",
            _ => "the file could not be read as it was when you opened it. Copy your text and open it again.",
        }),
        Outcome::Unoffered => press.conflict("this server does not offer it, or the repository or a branch is gone."),
        Outcome::NotStarted => press.later("the server could not prepare the change."),
        Outcome::NoSignIn => press.said(StatusCode::SERVICE_UNAVAILABLE, "sign in again."),
        Outcome::SignedOut => {
            let why = format!(
                "you are not signed in any more. Sign in, which opens a new tab, then come back to this page and press {} \
                 again.",
                press.again()
            );
            looking(press.said(StatusCode::UNAUTHORIZED, &why), Look::SignIn)
        }
        Outcome::SignInUnanswered => press.later("your sign-in could not be renewed."),
        Outcome::OtherSignIn => {
            let why = format!(
                "you signed in again after this page was opened. Look at it once more and press {} again.",
                press.again()
            );
            press.said(StatusCode::FORBIDDEN, &why)
        }
        Outcome::Damaged => press.said(
            StatusCode::BAD_REQUEST,
            "the form could not be read whole. Compare what stands here with what you meant, or open the page again.",
        ),
        Outcome::Unanswered { head } => {
            let mut text = vec![plain("The change may have landed. ")];
            if let Some(head) = head {
                text.extend([branch(press.on), plain(" is now at "), mono(rev(head)), plain(". ")]);
            }
            text.push(plain("Look before you send it again."));
            told(StatusCode::SERVICE_UNAVAILABLE, "warn", text, Some(press.files()))
        }
        Outcome::Running => unfinished(press, "Not finished yet. "),
        Outcome::ProposalUnanswered => unfinished(press, "No answer from the server. "),
    }
}

fn unfinished(press: &Press<'_>, so: &str) -> Answer {
    let text = vec![
        plain(format!("{so}Your change may be on the new branch ")),
        branch(press.to.unwrap_or_default()),
        plain(format!(
            " already, and its merge request may be open or open soon. Press {} again with nothing changed: it goes on \
             where it stopped and makes nothing twice.",
            press.again()
        )),
    ];
    told(StatusCode::SERVICE_UNAVAILABLE, "warn", text, Some(Look::Requests))
}

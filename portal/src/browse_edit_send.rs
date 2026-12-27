//! One press of a page that changes a file: checks the form against the file as the person saw it, and sends the change
//! once, to the branch or to a new one with a merge request.

use std::time::Instant;

use lore_wire::lore::model::v1::Address;
use lore_wire::lore::thin_client::v1::TreeNode;
use tonic::codegen::Bytes;

use super::{
    clean, editable, locate, new_branch_id, offered, read, About, ChangeForm, Goes, Located, Opened, Pinned, Place,
};
use crate::auth::exchange::{repo_token, RepoError};
use crate::edit_action::{FileThere, Kind, Outcome};
use crate::gateway::changes::{Change, FileAction, NewBranch};
use crate::gateway::OpError;
use crate::limits::{MAX_CHANGE_BYTES, MAX_COMMIT_MESSAGE_BYTES};
use crate::lore::browse::BrowseError;
use crate::lore::{unpushed, BranchQuery, RepositoryId, Tree};
use crate::merge_request_new::branch_of;
use crate::merge_request_pages::token;
use crate::pages::{encode_path, size};
use crate::pages_history::{hex, unhex};
use crate::session::Session;
use crate::Portal;

/// What lorehub's and review's Unavailable answers say when they gave up before the push.
const NOTHING_CHANGED: &str = "nothing was changed";

/// The page a press that made the change leads to.
pub(super) enum Landed {
    MergeRequest(String),
    File(String),
    /// The folder that still holds other files; empty for the root.
    Folder(String),
}

impl Landed {
    pub(super) fn address(&self, place: &Place<'_>) -> String {
        match self {
            Landed::MergeRequest(id) => format!("/r/{}/mr/{}", place.repository, encode_path(id)),
            Landed::File(path) => place.link("blob", path),
            Landed::Folder(path) => place.link("tree", path),
        }
    }
}

/// The file at the head the person saw.
enum Before {
    Text(String),
    /// There is to be none.
    Absent,
    Node(Option<Address>),
}

/// A change that passed the portal's own checks.
struct Work {
    path: String,
    action: FileAction,
    before: Before,
}

impl Work {
    fn content(&self) -> &[u8] {
        match &self.action {
            FileAction::Add(content) | FileAction::Replace(content) => content,
            FileAction::Delete => &[],
        }
    }
}

pub(super) fn about_deleted(tree: &Tree, node: &TreeNode, path: &str) -> About {
    About {
        size: size(node.size),
        last_in_folder: path.contains('/') && !tree.listing.cut && tree.listing.entries.len() == 1,
        ..About::default()
    }
}

/// Who pressed, and on which page.
pub(super) struct Sender<'a> {
    pub(super) portal: &'a Portal,
    pub(super) session: &'a Session,
    pub(super) repository: RepositoryId,
    pub(super) kind: Kind,
}

impl Sender<'_> {
    /// Sends what `form` holds, once. `form` comes back as it is to be shown when the change was not made: with what
    /// the person left empty filled in, with the new head when the branch moved and a second press may go on from there,
    /// and with a new id for the new branch when the old one is used up.
    pub(super) async fn send(
        &self,
        opened: &mut Opened<'_>,
        path: &str,
        form: &mut ChangeForm,
        about: &mut About,
    ) -> Result<Landed, Outcome> {
        if !offered(opened, Some(self.session)) {
            return Err(Outcome::NoWrite);
        }
        let seen = unhex(&form.head)
            .filter(|head| !unpushed(head))
            .ok_or(Outcome::Unread)?;
        let seen = Bytes::from(seen);
        let work = self.checked(opened, &seen, path, form, about).await?;
        form.fill(self.kind, &work.path, opened);
        if form.message.trim().is_empty() {
            return Err(Outcome::NoMessage);
        }
        if form.message.replace("\r\n", "\n").len() > MAX_COMMIT_MESSAGE_BYTES {
            return Err(Outcome::MessageTooLong);
        }
        match form.goes {
            Goes::NewBranch => self.propose(opened, &seen, &work, form).await.map(Landed::MergeRequest),
            Goes::Here => {
                self.commit(opened, seen, &work, form).await?;
                Ok(match self.kind {
                    Kind::Delete if about.last_in_folder => Landed::Folder(String::new()),
                    Kind::Delete => {
                        let folder = work.path.rsplit_once('/').map_or("", |(folder, _)| folder);
                        Landed::Folder(folder.to_string())
                    }
                    _ => Landed::File(work.path),
                })
            }
        }
    }

    /// The change `form` asks for, laid against the file at the head `seen`.
    async fn checked(
        &self,
        opened: &mut Opened<'_>,
        seen: &Bytes,
        path: &str,
        form: &ChangeForm,
        about: &mut About,
    ) -> Result<Work, Outcome> {
        let unread = |error: BrowseError| match error {
            BrowseError::Unavailable(_) => Outcome::NotStarted,
            _ => Outcome::Unread,
        };
        if form.text.contains('\0') {
            return Err(Outcome::Nul);
        }
        match self.kind {
            Kind::New => {
                let typed = form.path.trim();
                let path = Some(typed).filter(|path| !path.ends_with('/')).and_then(clean);
                let text = form.text.replace("\r\n", "\n").replace('\r', "\n");
                if text.len() > MAX_CHANGE_BYTES {
                    return Err(Outcome::TooLarge(text.len()));
                }
                Ok(Work {
                    path: path.ok_or(Outcome::BadPath)?,
                    action: FileAction::Add(text.into_bytes()),
                    before: Before::Absent,
                })
            }
            Kind::Edit => {
                pin(opened, Some(seen));
                let text = read(opened, path).await;
                pin(opened, None);
                let text = text.map_err(unread)?.map_err(|_| Outcome::Unread)?;
                let original = editable(&text).map_err(|_| Outcome::Unread)?;
                *about = About::of(&text, &original);
                let changed = original.with(&form.text).map_err(|_| Outcome::TooMuchMoved)?;
                if changed == text {
                    return Err(Outcome::NothingChanged);
                }
                if changed.len() > MAX_CHANGE_BYTES {
                    return Err(Outcome::TooLarge(changed.len()));
                }
                Ok(Work {
                    path: path.to_string(),
                    action: FileAction::Replace(changed.into_bytes()),
                    before: Before::Text(text),
                })
            }
            Kind::Delete => {
                pin(opened, Some(seen));
                let located = locate(opened, path).await;
                pin(opened, None);
                let Located::File(tree, node) = located.map_err(unread)? else {
                    return Err(Outcome::Unread);
                };
                *about = about_deleted(&tree, &node, path);
                Ok(Work {
                    path: path.to_string(),
                    action: FileAction::Delete,
                    before: Before::Node(node.address),
                })
            }
        }
    }

    async fn repository_token(&self) -> Result<String, Outcome> {
        match repo_token(self.portal, self.session, &self.repository.hex(), Instant::now()).await {
            Ok(token) => Ok(token),
            Err(RepoError::NotFound) => Err(Outcome::NoWrite),
            Err(RepoError::Unavailable(error) | RepoError::Failed(error)) => {
                tracing::warn!("a changed file was not saved: no repository token: {error}");
                Err(Outcome::NoSignIn)
            }
        }
    }

    /// Puts the change on a new branch from the head `seen`, which the branch may have left since, and answers the id
    /// of its merge request.
    async fn propose(
        &self,
        opened: &Opened<'_>,
        seen: &Bytes,
        work: &Work,
        form: &mut ChangeForm,
    ) -> Result<String, Outcome> {
        let target = match branch_of(opened, &form.target).await {
            Ok(Some(target)) => hex(&target.id),
            Ok(None) => return Err(Outcome::NoTarget(form.target.clone())),
            Err(error) => {
                tracing::warn!("a changed file was not saved: its target branch was not read: {error}");
                return Err(Outcome::NotStarted);
            }
        };
        let repository_token = self.repository_token().await?;
        let change = Change {
            branch: &hex(&opened.branch.id),
            head: &hex(seen),
            message: &form.message,
            path: &work.path,
            action: &work.action,
        };
        let to = NewBranch {
            id: &form.id,
            name: &form.name,
            target: &target,
            title: &form.title,
            description: &form.description,
        };
        let login = token(self.session).await;
        let gateway = &self.portal.gateway;
        let sent = gateway
            .propose_change(&login, &self.repository, &change, &to, &repository_token)
            .await;
        match sent {
            Ok(answer) => match (answer.state.as_str(), answer.refusal) {
                ("opened", _) if !answer.merge_request_id.is_empty() => Ok(answer.merge_request_id),
                ("running", _) => Err(Outcome::Running),
                ("refused", Some(why)) => {
                    if why.lasting {
                        form.id = new_branch_id();
                    }
                    Err(Outcome::Proposed(why))
                }
                (state, _) => {
                    tracing::warn!("review.proposeChange answered the state {state:?} without what belongs to it");
                    Err(Outcome::ProposalUnanswered)
                }
            },
            Err(error) => {
                let lost = failed_or_lost(error)?;
                tracing::warn!("a change for a new branch got no answer: {lost}");
                Err(Outcome::ProposalUnanswered)
            }
        }
    }

    /// Commits the change to the branch of `opened`, at the head `seen`.
    async fn commit(
        &self,
        opened: &mut Opened<'_>,
        seen: Bytes,
        work: &Work,
        form: &mut ChangeForm,
    ) -> Result<(), Outcome> {
        if opened.branch.latest != seen {
            return Err(moved(opened, work, form).await);
        }
        let repository_token = self.repository_token().await?;
        let change = Change {
            branch: &hex(&opened.branch.id),
            head: &hex(&seen),
            message: &form.message,
            path: &work.path,
            action: &work.action,
        };
        let login = token(self.session).await;
        let gateway = &self.portal.gateway;
        let sent = gateway
            .commit_change(&login, &self.repository, &change, &repository_token)
            .await;
        let lost = match sent {
            Ok(answer) => match (answer.state.as_str(), answer.refusal) {
                ("committed", _) => return Ok(()),
                ("refused", Some(why)) if why.reason == "head_moved" => {
                    refresh(opened).await;
                    return Err(moved(opened, work, form).await);
                }
                ("refused", Some(why)) => return Err(Outcome::Refused(why)),
                _ => "lorehub does not know".to_string(),
            },
            Err(error) => failed_or_lost(error)?,
        };
        tracing::warn!("saving a changed file got no answer: {lost}");
        let head = refresh(opened).await;
        if opened.branch.latest != seen && there(opened, work).await == There::Saved {
            return Err(Outcome::AlreadyThere {
                head: hex(&opened.branch.latest),
            });
        }
        Err(Outcome::Unanswered { head })
    }
}

/// What `error` says of a change that was sent; the error's text when its answer was lost.
fn failed_or_lost(error: OpError) -> Result<String, Outcome> {
    match error {
        OpError::Forbidden(reason) | OpError::Invalid(reason) | OpError::Conflict(reason) => {
            Err(Outcome::Denied(reason))
        }
        OpError::Unauthorized => Err(Outcome::NoSignIn),
        OpError::NotFound => Err(Outcome::Unoffered),
        OpError::Unavailable(reason) if reason.contains(NOTHING_CHANGED) => {
            tracing::warn!("a changed file was not saved: {reason}");
            Err(Outcome::NotStarted)
        }
        error @ (OpError::Unavailable(_) | OpError::Failed(_)) => Ok(error.to_string()),
    }
}

/// Has the reads of `opened` name the revision `head`, or the branch's head again.
fn pin(opened: &mut Opened<'_>, head: Option<&Bytes>) {
    opened.pinned = head.map(|head| Pinned {
        signature: head.clone(),
        number: 0,
    });
}

/// Reads the head of the branch of `opened` again; `None`, with the old one left, when it could not be read.
async fn refresh(opened: &mut Opened<'_>) -> Option<String> {
    let query = BranchQuery::Name(opened.branch.name.clone());
    match opened.repo.branch(query).await {
        Ok(branch) => {
            opened.branch = branch;
            Some(hex(&opened.branch.latest))
        }
        Err(error) => {
            tracing::warn!("the head after a changed file was not read: {error}");
            None
        }
    }
}

/// The changed file at the head its branch is at now.
#[derive(PartialEq, Eq)]
enum There {
    /// As the change would make it.
    Saved,
    /// As it was when the page was opened.
    Untouched,
    Changed,
    Unknown,
}

async fn there(opened: &Opened<'_>, work: &Work) -> There {
    match &work.before {
        Before::Text(before) => match read(opened, &work.path).await {
            Ok(Ok(now)) if now.as_bytes() == work.content() => There::Saved,
            Ok(Ok(now)) if now == *before => There::Untouched,
            Ok(_) | Err(BrowseError::NotFound) => There::Changed,
            Err(_) => There::Unknown,
        },
        Before::Absent => match locate(opened, &work.path).await {
            Err(BrowseError::NotFound) => There::Untouched,
            Err(_) => There::Unknown,
            Ok(Located::Folder) => There::Changed,
            Ok(Located::File(..)) => match read(opened, &work.path).await {
                Ok(Ok(now)) if now.as_bytes() == work.content() => There::Saved,
                Ok(_) => There::Changed,
                Err(_) => There::Unknown,
            },
        },
        Before::Node(before) => match locate(opened, &work.path).await {
            Err(BrowseError::NotFound) => There::Saved,
            Err(_) => There::Unknown,
            Ok(Located::File(_, node)) if node.address == *before => There::Untouched,
            Ok(_) => There::Changed,
        },
    }
}

/// What to say of a branch that is not at the head `form` names any more. `form` takes the new head where a second
/// press cannot undo what somebody else did: when the file is as it was, and for a new file, which replaces nothing.
async fn moved(opened: &Opened<'_>, work: &Work, form: &mut ChangeForm) -> Outcome {
    let head = hex(&opened.branch.latest);
    // lorehub saw the move, and the head was not read again since.
    if head == form.head {
        return Outcome::HeadMoved {
            head: None,
            file: FileThere::Unknown,
        };
    }
    let file = match there(opened, work).await {
        There::Saved => return Outcome::AlreadyThere { head },
        There::Untouched => FileThere::Untouched,
        There::Changed => FileThere::Changed,
        There::Unknown => FileThere::Unknown,
    };
    let adds = matches!(work.before, Before::Absent) && file == FileThere::Changed;
    if file == FileThere::Untouched || adds {
        form.head.clone_from(&head);
    }
    Outcome::HeadMoved { head: Some(head), file }
}

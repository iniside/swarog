//! Changing a text file in the browser: `GET /r/{id}/edit/{*path}` with the file in a text area, and its `POST`, which
//! commits the change to the branch the page reads by one `lorehub.commitChange` with the person's own token of the
//! repository. A press that did not commit shows the page again with the typed text.

use std::sync::Arc;
use std::time::Instant;

use axum::extract::rejection::FormRejection;
use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::get;
use axum::{Extension, Form, Router};
use serde::{Deserialize, Serialize};
use tonic::codegen::Bytes;

use super::file_page::{locate, shown, Located};
use super::{clean, failed, open_files, page, refused, signed_in, FilesParam, Opened, Opening, Pinned};
use crate::auth::exchange::{repo_token, RepoError};
use crate::edit_action::{told_of, FileThere, Outcome, Told};
use crate::gateway::changes::Replace;
use crate::gateway::OpError;
use crate::limits::{MAX_CHANGE_BYTES, MAX_COMMIT_MESSAGE_BYTES};
use crate::line_ends::Original;
use crate::lore::browse::{not_found, BrowseError};
use crate::lore::{unpushed, BranchQuery, RepositoryId};
use crate::merge_request_forms::checked;
use crate::merge_request_pages::{query_value, token};
use crate::pages::{self, base_name, encode_path};
use crate::pages_history::{hex, unhex};
use crate::session::Session;
use crate::views::User;
use crate::Portal;

/// Bytes of a form this page takes. A form writes a byte with up to three and a line end with six, so every text that
/// may be saved fits, and one somewhat over the limit is still answered with the text kept.
const FORM_BYTES: usize = 8 << 20;

/// `lorehub.commitChange`, Unavailable: what lorehub's own answers say when they refused before the push.
const NOTHING_CHANGED: &str = "nothing was changed";

pub(crate) fn routes() -> Router<Arc<Portal>> {
    Router::new().route(
        "/r/{id}/edit/{*path}",
        get(edit).post(save).layer(DefaultBodyLimit::max(FORM_BYTES)),
    )
}

/// Why a file is not changed in the browser.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Uneditable {
    /// Over [`MAX_CHANGE_BYTES`], not text, or a kind of file the portal shows as a picture or a player.
    NotSmallText,
    LoneCarriageReturn,
}

/// `text` taken apart, when a text area gives it back unchanged and the change fits.
pub(super) fn editable(text: &str) -> Result<Original<'_>, Uneditable> {
    if text.len() > MAX_CHANGE_BYTES {
        return Err(Uneditable::NotSmallText);
    }
    Original::of(text).map_err(|_| Uneditable::LoneCarriageReturn)
}

/// Whether the page of `opened` offers its viewer a change of files at all.
pub(super) fn offered(opened: &Opened<'_>, session: Option<&Session>) -> bool {
    session.is_some() && opened.writes() && !opened.repo.opened_publicly() && opened.pinned.is_none()
}

/// Said in place of the text area.
#[derive(Serialize)]
struct Closed {
    title: &'static str,
    detail: &'static str,
}

const PINNED: Closed = Closed {
    title: "Nothing to change here",
    detail: "A revision does not move. Open the file on a branch.",
};
const NO_WRITE: Closed = Closed {
    title: "You cannot change this repository",
    detail: "You need the right to write. Agents and API keys cannot use this page.",
};
const TOO_MUCH: Closed = Closed {
    title: "Not saved: this is too much text to send",
    detail: "Up to 700 KiB can be saved here. Nothing was written. Go back in the browser to find your text.",
};
const NO_FORM: Closed = Closed {
    title: "Not saved: the form could not be read",
    detail: "Nothing was written. Go back in the browser to find your text.",
};

fn cannot(why: Uneditable) -> Closed {
    Closed {
        title: "This file cannot be edited here",
        detail: match why {
            Uneditable::NotSmallText => "It is over 700 KiB or is not UTF-8 text.",
            Uneditable::LoneCarriageReturn => {
                "Some of its lines end with a carriage return alone, which a browser would change. Use the Lore client."
            }
        },
    }
}

/// The file the page changes and what of it needs no read, so that typed text is shown again whatever fails.
struct Place<'a> {
    repository: String,
    /// The repository's name; empty until it is known.
    name: String,
    /// The branch's name; empty until it is known.
    branch: String,
    path: &'a str,
    query: String,
}

impl<'a> Place<'a> {
    fn new(repository: String, path: &'a str, params: &FilesParam) -> Place<'a> {
        let branch = params.branch.clone().unwrap_or_default();
        let query = match branch.as_str() {
            "" => String::new(),
            name => format!("?branch={}", query_value(name)),
        };
        Place {
            repository,
            name: String::new(),
            branch,
            path,
            query,
        }
    }

    fn link(&self, route: &str) -> String {
        format!(
            "/r/{}/{route}/{}{}",
            self.repository,
            encode_path(self.path),
            self.query
        )
    }

    fn known(&mut self, opened: &Opened<'_>) {
        self.name.clone_from(&opened.listed.name);
        self.branch.clone_from(&opened.branch.name);
    }
}

/// What the form holds, as read or as typed.
#[derive(Default, Deserialize)]
#[serde(default)]
struct EditForm {
    csrf: Option<String>,
    /// The head of the branch the text was read at, in hex.
    head: String,
    message: String,
    text: String,
}

#[derive(Serialize)]
struct EditPage<'a> {
    title: &'static str,
    user: Option<User>,
    repository: &'a str,
    repository_href: String,
    branch: &'a str,
    path: &'a str,
    name: &'a str,
    file: String,
    action: String,
    head: &'a str,
    head_short: String,
    message: &'a str,
    text: &'a str,
    /// The original's size and line ends; empty when it was not read.
    size: String,
    ends: &'static str,
    mixed: bool,
    limit: usize,
    told: Option<Told>,
    closed: Option<Closed>,
}

/// The size and line ends of the original, for the head of the text area.
#[derive(Default)]
struct About {
    size: String,
    ends: &'static str,
    mixed: bool,
}

impl About {
    fn of(text: &str, original: &Original<'_>) -> About {
        About {
            size: pages::size(text.len() as u64),
            ends: original.ends(),
            mixed: original.mixed(),
        }
    }
}

/// What stands under the page's title: the form with what a press came to, or why there is none.
enum Under {
    Form(About, Option<Told>),
    Closed(Closed),
}

async fn render(
    portal: &Portal,
    session: &Session,
    place: &Place<'_>,
    form: &EditForm,
    status: StatusCode,
    under: Under,
) -> Response {
    let (about, told, closed) = match under {
        Under::Form(about, told) => (about, told, None),
        Under::Closed(why) => (About::default(), None, Some(why)),
    };
    let model = EditPage {
        title: "Edit file",
        user: signed_in(portal, Some(session)).await,
        repository: &place.name,
        repository_href: format!("/r/{}{}", place.repository, place.query),
        branch: &place.branch,
        path: place.path,
        name: base_name(place.path),
        file: place.link("blob"),
        action: place.link("edit"),
        head: &form.head,
        head_short: form.head.chars().take(7).collect(),
        message: &form.message,
        text: &form.text,
        size: about.size,
        ends: about.ends,
        mixed: about.mixed,
        limit: MAX_CHANGE_BYTES / 1024,
        told,
        closed,
    };
    let mut response = page(portal, "file-edit.html", &model);
    if response.status() == StatusCode::OK {
        *response.status_mut() = status;
    }
    response
}

async fn closed(portal: &Portal, session: &Session, place: &Place<'_>, status: StatusCode, why: Closed) -> Response {
    let form = EditForm::default();
    render(portal, session, place, &form, status, Under::Closed(why)).await
}

/// The text of the file `path` in the revision the page of `opened` reads.
async fn read(opened: &Opened<'_>, path: &str) -> Result<Result<String, Uneditable>, BrowseError> {
    let Located::File(_, node) = locate(opened, path).await? else {
        return Err(not_found(format_args!("{path:?} is a folder")));
    };
    Ok(shown(opened, path, &node, &[])
        .await?
        .map_err(|_| Uneditable::NotSmallText))
}

async fn edit(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path((id, path)): Path<(String, String)>,
    Query(params): Query<FilesParam>,
) -> Response {
    let (Some(path), Some(repository)) = (clean(&path), RepositoryId::parse(&id)) else {
        let error = not_found(format_args!("no file {path:?} of {id:?} can be edited"));
        return failed(&portal, Some(&session), &error).await;
    };
    let mut place = Place::new(repository.hex(), &path, &params);
    let opened = match open_files(&portal, Some(&session), &id, &params).await {
        Ok(opened) => opened,
        Err(opening) => return refused(&portal, Some(&session), opening).await,
    };
    place.known(&opened);
    if opened.pinned.is_some() {
        return closed(&portal, &session, &place, StatusCode::BAD_REQUEST, PINNED).await;
    }
    if !offered(&opened, Some(&session)) {
        return closed(&portal, &session, &place, StatusCode::FORBIDDEN, NO_WRITE).await;
    }
    if unpushed(&opened.branch.latest) {
        let error = not_found(format_args!("nothing was pushed to branch {:?}", opened.branch.name));
        return failed(&portal, Some(&session), &error).await;
    }
    let text = match read(&opened, &path).await {
        Ok(text) => text,
        Err(error) => return failed(&portal, Some(&session), &error).await,
    };
    let original = match text.as_deref().map_err(|why| *why).and_then(editable) {
        Ok(original) => original,
        Err(why) => {
            return closed(&portal, &session, &place, StatusCode::UNPROCESSABLE_ENTITY, cannot(why)).await;
        }
    };
    let about = About::of(text.as_deref().unwrap_or_default(), &original);
    let form = EditForm {
        csrf: None,
        head: hex(&opened.branch.latest),
        message: format!("Edit {}", base_name(&path)),
        text: original.shown(),
    };
    render(
        &portal,
        &session,
        &place,
        &form,
        StatusCode::OK,
        Under::Form(about, None),
    )
    .await
}

async fn save(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path((id, path)): Path<(String, String)>,
    Query(params): Query<FilesParam>,
    form: Result<Form<EditForm>, FormRejection>,
) -> Response {
    let (Some(path), Some(repository)) = (clean(&path), RepositoryId::parse(&id)) else {
        let error = not_found(format_args!("no file {path:?} of {id:?} can be edited"));
        return failed(&portal, Some(&session), &error).await;
    };
    let mut place = Place::new(repository.hex(), &path, &params);
    let mut form = match form {
        Ok(Form(form)) => form,
        Err(rejection) => {
            let (status, why) = match rejection.status() {
                StatusCode::PAYLOAD_TOO_LARGE => (StatusCode::PAYLOAD_TOO_LARGE, TOO_MUCH),
                _ => (StatusCode::BAD_REQUEST, NO_FORM),
            };
            tracing::warn!("the form of an edited file was not read: {rejection}");
            return closed(&portal, &session, &place, status, why).await;
        }
    };
    if let Some(refused) = checked(&portal, &session, form.csrf.as_deref(), &id, "edit file").await {
        return refused;
    }
    if params.rev.as_deref().is_some_and(|rev| !rev.is_empty()) {
        return closed(&portal, &session, &place, StatusCode::BAD_REQUEST, PINNED).await;
    }
    let mut about = About::default();
    let outcome = match open_files(&portal, Some(&session), &id, &params).await {
        Ok(mut opened) => {
            place.known(&opened);
            commit(&portal, &session, repository, &mut opened, &path, &mut form, &mut about).await
        }
        Err(Opening::UnknownBranch(_)) => Err(Outcome::NoBranch),
        Err(Opening::Failed(BrowseError::NotFound)) => Err(Outcome::Unoffered),
        Err(Opening::Failed(error)) => {
            tracing::warn!("an edited file was not saved: its repository did not open: {error}");
            Err(Outcome::NotStarted)
        }
    };
    let outcome = match outcome {
        Ok(()) => return Redirect::to(&place.link("blob")).into_response(),
        Err(outcome) => outcome,
    };
    let (status, told) = told_of(&outcome, &place.branch, &path);
    render(&portal, &session, &place, &form, status, Under::Form(about, Some(told))).await
}

/// Commits what `form` holds to the branch of `opened`, at the head it names, once. When the branch moved without
/// touching the file, `form` takes the new head, which the page then shows.
async fn commit(
    portal: &Portal,
    session: &Session,
    repository: RepositoryId,
    opened: &mut Opened<'_>,
    path: &str,
    form: &mut EditForm,
    about: &mut About,
) -> Result<(), Outcome> {
    if !offered(opened, Some(session)) {
        return Err(Outcome::NoWrite);
    }
    let seen = unhex(&form.head)
        .filter(|head| !unpushed(head))
        .ok_or(Outcome::Unread)?;
    let seen = Bytes::from(seen);
    let text = read_at(opened, &seen, path).await.map_err(|error| match error {
        BrowseError::Unavailable(_) => Outcome::NotStarted,
        _ => Outcome::Unread,
    })?;
    let text = text.map_err(|_| Outcome::Unread)?;
    let original = editable(&text).map_err(|_| Outcome::Unread)?;
    *about = About::of(&text, &original);
    if form.text.contains('\0') {
        return Err(Outcome::Nul);
    }
    let changed = original.with(&form.text).map_err(|_| Outcome::TooMuchMoved)?;
    if changed == text {
        return Err(Outcome::NothingChanged);
    }
    if changed.len() > MAX_CHANGE_BYTES {
        return Err(Outcome::TooLarge(changed.len()));
    }
    if form.message.trim().is_empty() {
        return Err(Outcome::NoMessage);
    }
    if form.message.replace("\r\n", "\n").len() > MAX_COMMIT_MESSAGE_BYTES {
        return Err(Outcome::MessageTooLong);
    }
    if opened.branch.latest != seen {
        return Err(moved(opened, path, form, &text, &changed).await);
    }
    let repository_token = match repo_token(portal, session, &repository.hex(), Instant::now()).await {
        Ok(token) => token,
        Err(RepoError::NotFound) => return Err(Outcome::NoWrite),
        Err(RepoError::Unavailable(error) | RepoError::Failed(error)) => {
            tracing::warn!("an edited file was not saved: no repository token: {error}");
            return Err(Outcome::NoSignIn);
        }
    };
    let change = Replace {
        branch: &hex(&opened.branch.id),
        head: &hex(&seen),
        message: &form.message,
        path,
        content: changed.as_bytes(),
    };
    let login = token(session).await;
    let sent = portal
        .gateway
        .commit_replace(&login, &repository, &change, &repository_token)
        .await;
    let lost = match sent {
        Ok(answer) => match (answer.state.as_str(), answer.refusal) {
            ("committed", _) => return Ok(()),
            ("refused", Some(why)) if why.reason == "head_moved" => {
                refresh(opened).await;
                return Err(moved(opened, path, form, &text, &changed).await);
            }
            ("refused", Some(why)) => return Err(Outcome::Refused(why)),
            _ => "lorehub does not know".to_string(),
        },
        Err(OpError::Forbidden(reason) | OpError::Invalid(reason) | OpError::Conflict(reason)) => {
            return Err(Outcome::Denied(reason));
        }
        Err(OpError::Unauthorized) => return Err(Outcome::NoSignIn),
        Err(OpError::NotFound) => return Err(Outcome::Unoffered),
        Err(OpError::Unavailable(reason)) if reason.contains(NOTHING_CHANGED) => {
            tracing::warn!("an edited file was not saved: {reason}");
            return Err(Outcome::NotStarted);
        }
        Err(error @ (OpError::Unavailable(_) | OpError::Failed(_))) => error.to_string(),
    };
    tracing::warn!("saving an edited file got no answer: {lost}");
    let head = refresh(opened).await;
    if opened.branch.latest != seen && there(opened, path, &text, &changed).await == There::Saved {
        return Err(Outcome::AlreadyThere {
            head: hex(&opened.branch.latest),
        });
    }
    Err(Outcome::Unanswered { head })
}

/// The text of the file `path` at the revision `head`.
async fn read_at(opened: &mut Opened<'_>, head: &Bytes, path: &str) -> Result<Result<String, Uneditable>, BrowseError> {
    opened.pinned = Some(Pinned {
        signature: head.clone(),
        number: 0,
    });
    let text = read(opened, path).await;
    opened.pinned = None;
    text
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
            tracing::warn!("the head after a saved file was not read: {error}");
            None
        }
    }
}

/// The edited file at the head its branch is at now.
#[derive(PartialEq, Eq)]
enum There {
    /// What was to be saved.
    Saved,
    /// As it was when the page was opened.
    Untouched,
    Changed,
    Unknown,
}

async fn there(opened: &Opened<'_>, path: &str, text: &str, changed: &str) -> There {
    match read(opened, path).await {
        Ok(Ok(now)) if now == changed => There::Saved,
        Ok(Ok(now)) if now == text => There::Untouched,
        Ok(_) | Err(BrowseError::NotFound) => There::Changed,
        Err(_) => There::Unknown,
    }
}

/// What to say of a branch that is not at the head `form` names any more.
async fn moved(opened: &Opened<'_>, path: &str, form: &mut EditForm, text: &str, changed: &str) -> Outcome {
    let head = hex(&opened.branch.latest);
    // lorehub saw the move, and the head was not read again since.
    if head == form.head {
        return Outcome::HeadMoved {
            head: None,
            file: FileThere::Unknown,
        };
    }
    let file = match there(opened, path, text, changed).await {
        There::Saved => return Outcome::AlreadyThere { head },
        There::Untouched => {
            form.head.clone_from(&head);
            FileThere::Untouched
        }
        There::Changed => FileThere::Changed,
        There::Unknown => FileThere::Unknown,
    };
    Outcome::HeadMoved { head: Some(head), file }
}

#[cfg(test)]
#[path = "browse_edit_tests.rs"]
mod tests;

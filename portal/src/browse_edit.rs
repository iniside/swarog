//! Changing a file in the browser: the pages that edit a text file (`/r/{id}/edit/{*path}`), write a new one
//! (`/r/{id}/new/{*folder}`) and delete one (`/r/{id}/delete/{*path}`). The `GET` shows the form; its `POST` sends the
//! change once ([`send`]), to a new branch with a merge request or to the branch the form names. A press that did not
//! make the change shows the page again with everything typed.

use std::sync::Arc;
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::rejection::BytesRejection;
use axum::extract::{DefaultBodyLimit, FromRequest as _, Path, Query, Request, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, MethodRouter};
use axum::{Extension, Router};
use rand::RngCore as _;
use serde::{Deserialize, Serialize};
use tokio::sync::{Semaphore, SemaphorePermit};

use super::file_page::{locate, shown, Located};
use super::{clean, failed, open_files, page, refused, signed_in, FilesParam, Opened, Opening, Pinned};
use crate::auth::routes::FormSender;
use crate::branch_names::{branch_id, id_of, picker_names};
use crate::edit_action::{told_of, Kind, Look, Outcome, Press};
use crate::limits::MAX_CHANGE_BYTES;
use crate::line_ends::Original;
use crate::lore::browse::{not_found, BrowseError};
use crate::lore::{unpushed, RepositoryId};
use crate::manage_pages::csrf_ok;
use crate::merge_request_pages::query_value;
use crate::pages::{self, base_name, encode_path};
use crate::pages_history::hex;
use crate::session::Session;
use crate::source_branch::Segment;
use crate::views::User;
use crate::webhooks_pages::Fields;
use crate::Portal;

#[path = "browse_edit_send.rs"]
mod send;

/// Bytes of a form these pages take. A form writes a byte with up to three and a line end with six, so every text that
/// may be saved fits, and one somewhat over the limit is still answered with the text kept.
const FORM_BYTES: usize = 8 << 20;

/// The bounds on reading forms sent without a live session, over all clients: anybody can send one.
pub(crate) struct LoneForms {
    /// One is held until the form's page is made.
    pub(crate) places: Arc<Semaphore>,
    pub(crate) budget: Duration,
}

impl Default for LoneForms {
    /// Eight forms of [`FORM_BYTES`] are 64 MiB at most. The largest text that may be saved is a form of about 2 MiB
    /// when each byte is escaped, which takes 20 s at under 1 Mbit/s; a longer budget would let slow clients hold the
    /// places longer.
    fn default() -> LoneForms {
        LoneForms {
            places: Arc::new(Semaphore::new(8)),
            budget: Duration::from_secs(20),
        }
    }
}

impl LoneForms {
    /// The body of `request` with the place it holds; why not, when no place is free or the budget ran out.
    async fn read(
        &self,
        request: Request,
    ) -> Result<(Result<Bytes, BytesRejection>, SemaphorePermit<'_>), &'static str> {
        let place = self.places.try_acquire().map_err(|_| "too many are read at once")?;
        let body = tokio::time::timeout(self.budget, Bytes::from_request(request, &())).await;
        Ok((body.map_err(|_| "it took too long")?, place))
    }
}

/// `reviewapi::MAX_TITLE_BYTES`: a title made from the message is cut to it.
const MAX_TITLE_BYTES: usize = 200;

/// Characters of a suggested branch name after its `edit/`, before a number.
const MAX_SUGGESTED: usize = 40;

pub(crate) fn routes() -> Router<Arc<Portal>> {
    let of = |kind: Kind| -> MethodRouter<Arc<Portal>> {
        get(open)
            .post(save)
            .layer((DefaultBodyLimit::max(FORM_BYTES), Extension(kind)))
    };
    Router::new()
        .route("/r/{id}/edit/{*path}", of(Kind::Edit))
        .route("/r/{id}/delete/{*path}", of(Kind::Delete))
        .route("/r/{id}/new", of(Kind::New))
        .route("/r/{id}/new/{*path}", of(Kind::New))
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

/// The link to the page that writes a new file into `folder`, for a viewer who may.
pub(super) fn new_file(opened: &Opened<'_>, session: Option<&Session>, folder: &str) -> Option<String> {
    let at = Place::of(opened, Kind::New, folder);
    offered(opened, session).then(|| at.action())
}

/// The link to the page that deletes the file at `path`, for a viewer who may.
pub(super) fn delete(opened: &Opened<'_>, session: Option<&Session>, path: &str) -> Option<String> {
    let at = Place::of(opened, Kind::Delete, path);
    offered(opened, session).then(|| at.action())
}

/// Said in place of the form.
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
    title: "Not sent: this is too much text to send",
    detail: "Up to 700 KiB can be saved here. Nothing was written. Go back in the browser to find your text.",
};
const NO_FORM: Closed = Closed {
    title: "Not sent: the form did not arrive",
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

/// The page's address and what of its head needs no read, so that typed text is shown again whatever fails.
struct Place<'a> {
    kind: Kind,
    repository: String,
    /// The repository's name; empty until it is known.
    name: String,
    /// The branch's name; empty until it is known.
    branch: String,
    /// The file, or the folder a new one was started in, empty at the root.
    path: &'a str,
    query: String,
    /// The branches a request can be into, the default first, and whether there are more.
    targets: (Vec<String>, bool),
}

fn on(branch: &str) -> String {
    match branch {
        "" => String::new(),
        name => format!("?branch={}", query_value(name)),
    }
}

impl<'a> Place<'a> {
    fn new(kind: Kind, repository: String, path: &'a str, branch: &str) -> Place<'a> {
        Place {
            kind,
            repository,
            name: String::new(),
            branch: branch.to_string(),
            path,
            query: on(branch),
            targets: (Vec::new(), false),
        }
    }

    fn of(opened: &Opened<'_>, kind: Kind, path: &'a str) -> Place<'a> {
        let mut place = Place::new(kind, opened.listed.id.hex(), path, "");
        place.known(opened);
        place
    }

    fn known(&mut self, opened: &Opened<'_>) {
        self.name.clone_from(&opened.listed.name);
        self.branch.clone_from(&opened.branch.name);
        self.query = match opened.branch.id == opened.default_branch.id {
            true => String::new(),
            false => on(&self.branch),
        };
        let mut names = picker_names(&opened.default_branch, &opened.branches.entries);
        if !names.contains(&self.branch) {
            names.push(self.branch.clone());
        }
        self.targets = (names, opened.branches.cut);
    }

    fn link(&self, route: &str, path: &str) -> String {
        let path = match path {
            "" => String::new(),
            path => format!("/{route}/{}", encode_path(path)),
        };
        format!("/r/{}{path}{}", self.repository, self.query)
    }

    fn action(&self) -> String {
        match (self.kind, self.path) {
            (Kind::Edit, path) => self.link("edit", path),
            (Kind::Delete, path) => self.link("delete", path),
            (Kind::New, "") => format!("/r/{}/new{}", self.repository, self.query),
            (Kind::New, folder) => self.link("new", folder),
        }
    }

    /// The page this one was opened from.
    fn back(&self) -> String {
        match self.kind {
            Kind::New => self.link("tree", self.path),
            _ => self.link("blob", self.path),
        }
    }

    fn look(&self, look: Look, form: &ChangeForm) -> Link {
        let (text, href) = match look {
            Look::Branch => ("Show the branch", self.back()),
            Look::Files => ("Show the branch", self.link("tree", "")),
            Look::NewBranch => ("Show the branch", format!("/r/{}{}", self.repository, on(&form.name))),
            Look::Requests => ("Merge requests", format!("/r/{}/merge-requests", self.repository)),
            Look::SignIn => ("Sign in", format!("/login?next={}", query_value(&self.back()))),
        };
        Link { text, href }
    }
}

#[derive(Serialize)]
struct Link {
    text: &'static str,
    href: String,
}

/// Where a change goes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Goes {
    #[default]
    NewBranch,
    Here,
}

/// What the form holds, as shown or as typed.
#[derive(Default)]
struct ChangeForm {
    csrf: Option<String>,
    /// The name of the branch the page was opened on.
    branch: String,
    /// The head of that branch the page was opened at, in hex.
    head: String,
    message: String,
    text: String,
    /// The path of a new file.
    path: String,
    goes: Goes,
    /// The id the new branch will have, made when the form is first shown: the same change sent again under it is one
    /// change.
    id: String,
    /// The name of the new branch, and the request's target, title and description.
    name: String,
    target: String,
    title: String,
    description: String,
    /// What the page filled in at an earlier press.
    filled: Filled,
    /// The form lacks what every form of these pages has, or is not UTF-8.
    damaged: bool,
}

/// What a page filled into a new file's form for the person, and the path it was made from. It travels in the form, so
/// that it follows a changed path while what the person typed stays.
#[derive(Default, Serialize)]
struct Filled {
    path: String,
    message: String,
    name: String,
    title: String,
}

/// Whether the values of the form `body` are UTF-8.
fn utf8(body: &[u8]) -> bool {
    let mut bytes = Vec::with_capacity(body.len());
    let mut at = 0;
    while let Some(byte) = body.get(at) {
        let digit = |at: usize| body.get(at).and_then(|b| char::from(*b).to_digit(16));
        let escaped = (*byte == b'%')
            .then(|| Some(digit(at + 1)? * 16 + digit(at + 2)?))
            .flatten();
        match escaped.and_then(|escaped| u8::try_from(escaped).ok()) {
            Some(escaped) => {
                bytes.push(escaped);
                at += 3;
            }
            None => {
                bytes.push(*byte);
                at += 1;
            }
        }
    }
    std::str::from_utf8(&bytes).is_ok()
}

impl ChangeForm {
    fn parse(body: &[u8]) -> ChangeForm {
        let fields = Fields::parse(body);
        let goes = match fields.first("where") {
            Some("new") => Some(Goes::NewBranch),
            Some("here") => Some(Goes::Here),
            _ => None,
        };
        let sent = fields.text("id");
        let id = branch_id(&sent).map(|_| sent);
        let branch = fields.text("branch");
        let whole = goes.is_some() && !branch.is_empty() && (id.is_some() || goes == Some(Goes::Here));
        ChangeForm {
            csrf: fields.first("csrf").map(str::to_string),
            branch,
            head: fields.text("head"),
            message: fields.text("message"),
            text: fields.text("text"),
            path: fields.text("path"),
            goes: goes.unwrap_or_default(),
            id: id.unwrap_or_else(new_branch_id),
            name: fields.text("name"),
            target: fields.text("target"),
            title: fields.text("title"),
            description: fields.text("description"),
            filled: Filled {
                path: fields.text("filled_path"),
                message: fields.text("filled_message"),
                name: fields.text("filled_name"),
                title: fields.text("filled_title"),
            },
            damaged: !whole || !utf8(body),
        }
    }

    /// Fills what the person left empty, and again what was filled in for another path. A form sent again without what this filled in is filled the same way: the
    /// form's own new branch does not make its name taken.
    fn fill(&mut self, kind: Kind, path: &str, opened: &Opened<'_>) {
        let verb = match kind {
            Kind::Edit => "Edit",
            Kind::New => "Add",
            Kind::Delete => "Delete",
        };
        if kind == Kind::New {
            if self.filled.path != path {
                let old = std::mem::take(&mut self.filled);
                for (value, filled) in [
                    (&mut self.message, old.message),
                    (&mut self.name, old.name),
                    (&mut self.title, old.title),
                ] {
                    if *value == filled {
                        value.clear();
                    }
                }
                self.filled.path = path.to_string();
            }
            if self.message.trim().is_empty() {
                self.message = format!("{verb} {}", base_name(path));
                self.filled.message.clone_from(&self.message);
            }
        }
        if self.goes == Goes::Here {
            return;
        }
        if self.name.trim().is_empty() {
            let branches = opened
                .branches
                .entries
                .iter()
                .chain([&opened.default_branch, &opened.branch]);
            let others: Vec<&str> = branches
                .filter(|branch| id_of(branch) != self.id)
                .map(|branch| branch.name.as_str())
                .collect();
            self.name = suggested(&verb.to_lowercase(), path, &others);
            self.filled.name.clone_from(&self.name);
        }
        if self.title.trim().is_empty() {
            self.title = titled(&self.message);
            self.filled.title.clone_from(&self.title);
        }
        if self.target.is_empty() {
            self.target.clone_from(&opened.branch.name);
        }
    }
}

/// The first line of `message`, as much of it as a title holds.
fn titled(message: &str) -> String {
    let line = message.trim().lines().next().unwrap_or_default();
    let fits = |end: &usize| *end <= MAX_TITLE_BYTES;
    let end = line
        .char_indices()
        .map(|(at, c)| at + c.len_utf8())
        .take_while(fits)
        .last();
    line[..end.unwrap_or(0)].to_string()
}

/// A name for the branch that will `verb` the file at `path`, which none of `others` has.
fn suggested(verb: &str, path: &str, others: &[&str]) -> String {
    let base = base_name(path);
    let stem = match base.rsplit_once('.') {
        Some((stem, _)) if !stem.is_empty() => stem,
        _ => base,
    };
    let mut words = String::new();
    for c in stem.chars() {
        if words.len() == MAX_SUGGESTED {
            break;
        }
        if c.is_ascii_alphanumeric() {
            words.push(c.to_ascii_lowercase());
        } else if !words.is_empty() && !words.ends_with('-') {
            words.push('-');
        }
    }
    let words = match words.trim_end_matches('-') {
        "" => "file",
        words => words,
    };
    let name = format!("{verb}/{words}");
    let free = |name: &String| !others.iter().any(|other| other.eq_ignore_ascii_case(name));
    let numbered = (2..=others.len() + 1).map(|n| format!("{name}-{n}"));
    std::iter::once(name.clone()).chain(numbered).find(free).unwrap_or(name)
}

/// A random branch id, in hex as review takes it.
fn new_branch_id() -> String {
    let mut bytes = [0u8; 16];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    hex(&bytes)
}

#[derive(Serialize)]
struct ToldView {
    class: &'static str,
    text: Vec<Segment>,
    link: Option<Link>,
}

#[derive(Serialize)]
struct ChangePage<'a> {
    kind: Kind,
    title: &'static str,
    user: Option<User>,
    /// Empty when the person has to sign in first.
    csrf: &'a str,
    repository: &'a str,
    repository_href: String,
    branch: &'a str,
    path: &'a str,
    back: String,
    action: String,
    head: &'a str,
    head_short: String,
    message: &'a str,
    text: &'a str,
    typed_path: &'a str,
    new_branch: bool,
    id: &'a str,
    name: &'a str,
    target: &'a str,
    targets: &'a [String],
    targets_cut: bool,
    request_title: &'a str,
    description: &'a str,
    filled: &'a Filled,
    /// The file's size, and the line ends of a text that is edited; empty when it was not read.
    size: String,
    ends: &'static str,
    mixed: bool,
    /// The file to delete is the last one in its folder.
    last_in_folder: bool,
    limit: usize,
    told: Option<ToldView>,
    closed: Option<Closed>,
}

/// What the page says of the file as it is.
#[derive(Default)]
struct About {
    size: String,
    ends: &'static str,
    mixed: bool,
    last_in_folder: bool,
}

impl About {
    fn of(text: &str, original: &Original<'_>) -> About {
        About {
            size: pages::size(text.len() as u64),
            ends: original.ends(),
            mixed: original.mixed(),
            last_in_folder: false,
        }
    }
}

/// What stands under the page's title: the form with what a press came to, or why there is none.
enum Under<'o> {
    Form(About, Option<(&'o Outcome, &'o str)>),
    Closed(Closed),
}

async fn render(
    portal: &Portal,
    session: Option<&Session>,
    place: &Place<'_>,
    form: &ChangeForm,
    status: StatusCode,
    under: Under<'_>,
) -> Response {
    let (about, outcome, closed) = match under {
        Under::Form(about, outcome) => (about, outcome, None),
        Under::Closed(why) => (About::default(), None, Some(why)),
    };
    let answer = outcome.map(|(outcome, path)| {
        let press = Press {
            kind: place.kind,
            path,
            on: &place.branch,
            to: (form.goes == Goes::NewBranch).then_some(form.name.as_str()),
        };
        told_of(outcome, &press)
    });
    let (status, told) = match answer {
        Some((status, told)) => {
            let link = told.look.map(|look| place.look(look, form));
            let (class, text) = (told.class, told.text);
            (status, Some(ToldView { class, text, link }))
        }
        None => (status, None),
    };
    let model = ChangePage {
        kind: place.kind,
        title: match place.kind {
            Kind::Edit => "Edit file",
            Kind::New => "New file",
            Kind::Delete => "Delete file",
        },
        user: signed_in(portal, session).await,
        csrf: match session {
            Some(session) => &session.csrf,
            None => form.csrf.as_deref().unwrap_or_default(),
        },
        repository: &place.name,
        repository_href: format!("/r/{}{}", place.repository, place.query),
        branch: &place.branch,
        path: place.path,
        back: place.back(),
        action: place.action(),
        head: &form.head,
        head_short: form.head.chars().take(7).collect(),
        message: &form.message,
        text: &form.text,
        typed_path: &form.path,
        new_branch: form.goes == Goes::NewBranch,
        id: &form.id,
        name: &form.name,
        target: &form.target,
        targets: &place.targets.0,
        targets_cut: place.targets.1,
        request_title: &form.title,
        description: &form.description,
        filled: &form.filled,
        size: match place.kind {
            Kind::New => crate::pages::size(form.text.replace("\r\n", "\n").len() as u64),
            _ => about.size,
        },
        ends: about.ends,
        mixed: about.mixed,
        last_in_folder: about.last_in_folder,
        limit: MAX_CHANGE_BYTES / 1024,
        told,
        closed,
    };
    let mut response = page(portal, "file-change.html", &model);
    if response.status() == StatusCode::OK {
        *response.status_mut() = status;
    }
    response
}

async fn closed(
    portal: &Portal,
    session: Option<&Session>,
    place: &Place<'_>,
    status: StatusCode,
    why: Closed,
) -> Response {
    let form = ChangeForm::default();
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

/// What the address of a page names; a new file's names a folder, or nothing at the root.
#[derive(Deserialize)]
struct Address {
    id: String,
    #[serde(default)]
    path: String,
}

impl Address {
    /// The repository and the clean path.
    fn read(&self, kind: Kind) -> Result<(RepositoryId, String), BrowseError> {
        let path = match (kind, self.path.as_str()) {
            (Kind::New, "") => Some(String::new()),
            (_, path) => clean(path),
        };
        RepositoryId::parse(&self.id)
            .zip(path)
            .ok_or_else(|| not_found(format_args!("no file {:?} of {:?} can be changed", self.path, self.id)))
    }
}

async fn open(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Extension(kind): Extension<Kind>,
    Path(address): Path<Address>,
    Query(params): Query<FilesParam>,
) -> Response {
    let session = Some(&*session);
    let (repository, path) = match address.read(kind) {
        Ok(read) => read,
        Err(error) => return failed(&portal, session, &error).await,
    };
    let branch = params.branch.as_deref().unwrap_or_default();
    let mut place = Place::new(kind, repository.hex(), &path, branch);
    let opened = match open_files(&portal, session, &address.id, &params).await {
        Ok(opened) => opened,
        Err(opening) => return refused(&portal, session, opening).await,
    };
    place.known(&opened);
    if opened.pinned.is_some() {
        return closed(&portal, session, &place, StatusCode::BAD_REQUEST, PINNED).await;
    }
    if !offered(&opened, session) {
        return closed(&portal, session, &place, StatusCode::FORBIDDEN, NO_WRITE).await;
    }
    if unpushed(&opened.branch.latest) {
        let error = not_found(format_args!("nothing was pushed to branch {:?}", opened.branch.name));
        return failed(&portal, session, &error).await;
    }
    let mut form = ChangeForm {
        branch: opened.branch.name.clone(),
        head: hex(&opened.branch.latest),
        target: opened.branch.name.clone(),
        id: new_branch_id(),
        ..ChangeForm::default()
    };
    let about = match kind {
        Kind::New => {
            if !path.is_empty() {
                form.path = format!("{path}/");
            }
            About::default()
        }
        Kind::Edit => {
            let text = match read(&opened, &path).await {
                Ok(text) => text,
                Err(error) => return failed(&portal, session, &error).await,
            };
            let original = match text.as_deref().map_err(|why| *why).and_then(editable) {
                Ok(original) => original,
                Err(why) => {
                    return closed(&portal, session, &place, StatusCode::UNPROCESSABLE_ENTITY, cannot(why)).await;
                }
            };
            form.text = original.shown();
            About::of(text.as_deref().unwrap_or_default(), &original)
        }
        Kind::Delete => match locate(&opened, &path).await {
            Ok(Located::File(tree, node)) => send::about_deleted(&tree, &node, &path),
            Ok(Located::Folder) => {
                let error = not_found(format_args!("{path:?} is a folder"));
                return failed(&portal, session, &error).await;
            }
            Err(error) => return failed(&portal, session, &error).await,
        },
    };
    // A new file has no name to make these of yet: the press does it.
    if kind != Kind::New {
        let verb = if kind == Kind::Edit { "Edit" } else { "Delete" };
        form.message = format!("{verb} {}", base_name(&path));
        form.fill(kind, &path, &opened);
    }
    let under = Under::Form(about, None);
    render(&portal, session, &place, &form, StatusCode::OK, under).await
}

async fn save(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Option<Arc<Session>>>,
    Extension(kind): Extension<Kind>,
    Extension(sender): Extension<FormSender>,
    Path(address): Path<Address>,
    Query(params): Query<FilesParam>,
    request: Request,
) -> Response {
    let (repository, path) = match address.read(kind) {
        Ok(read) => read,
        Err(error) => return failed(&portal, session.as_deref(), &error).await,
    };
    let read = match &session {
        Some(_) => Ok((Bytes::from_request(request, &()).await, None)),
        None => portal
            .lone_forms
            .read(request)
            .await
            .map(|(body, place)| (body, Some(place))),
    };
    let (body, _place) = match read {
        Ok(read) => read,
        Err(why) => {
            tracing::warn!("the form of a changed file, sent without a live session, was not read: {why}");
            let branch = params.branch.as_deref().unwrap_or_default();
            let place = Place::new(kind, repository.hex(), &path, branch);
            return closed(&portal, None, &place, StatusCode::BAD_REQUEST, NO_FORM).await;
        }
    };
    let body = match body {
        Ok(body) => body,
        Err(rejection) => {
            let (status, why) = match rejection.status() {
                StatusCode::PAYLOAD_TOO_LARGE => (StatusCode::PAYLOAD_TOO_LARGE, TOO_MUCH),
                _ => (StatusCode::BAD_REQUEST, NO_FORM),
            };
            tracing::warn!("the form of a changed file was not read: {rejection}");
            let branch = params.branch.as_deref().unwrap_or_default();
            let place = Place::new(kind, repository.hex(), &path, branch);
            return closed(&portal, session.as_deref(), &place, status, why).await;
        }
    };
    let mut form = ChangeForm::parse(&body);
    drop(body);
    let mut place = Place::new(kind, repository.hex(), &path, &form.branch);
    let Some(session) = session else {
        tracing::info!("a form of a changed file came without a live session: its text is shown again");
        // The session that waits for the issuer is the one the next press comes with.
        form.csrf = sender.waiting.as_ref().map(|session| session.csrf.clone());
        let outcome = match sender.waiting {
            Some(_) => Outcome::SignInUnanswered,
            None => Outcome::SignedOut,
        };
        let under = Under::Form(About::default(), Some((&outcome, &path)));
        return render(&portal, None, &place, &form, StatusCode::OK, under).await;
    };
    let unusable = if !csrf_ok(&session, form.csrf.as_deref()) {
        tracing::warn!("change of a file refused: the form does not carry the session's CSRF token");
        // Another site's form is not shown: it would only wait for the person to send it.
        if !sender.own_page {
            return StatusCode::FORBIDDEN.into_response();
        }
        Some(Outcome::OtherSignIn)
    } else {
        form.damaged.then_some(Outcome::Damaged)
    };
    if params.rev.as_deref().is_some_and(|rev| !rev.is_empty()) {
        return closed(&portal, Some(&session), &place, StatusCode::BAD_REQUEST, PINNED).await;
    }
    // The branch the person had before them, whatever the default branch is by now.
    let viewed = FilesParam {
        branch: Some(form.branch.clone()),
        ..FilesParam::default()
    };
    let mut about = About::default();
    let outcome = match open_files(&portal, Some(&session), &address.id, &viewed).await {
        Ok(mut opened) => {
            place.known(&opened);
            match unusable {
                Some(unusable) => Err(unusable),
                None => {
                    let sender = send::Sender {
                        portal: &portal,
                        session: &session,
                        repository,
                        kind,
                    };
                    sender.send(&mut opened, &path, &mut form, &mut about).await
                }
            }
        }
        Err(opening) => Err(unusable.unwrap_or(match opening {
            Opening::UnknownBranch(_) => Outcome::NoBranch,
            Opening::Failed(BrowseError::NotFound) => Outcome::Unoffered,
            Opening::Failed(error) => {
                tracing::warn!("a changed file was not saved: its repository did not open: {error}");
                Outcome::NotStarted
            }
        })),
    };
    let outcome = match outcome {
        Ok(landed) => return Redirect::to(&landed.address(&place)).into_response(),
        Err(outcome) => outcome,
    };
    let changed = match kind {
        Kind::New => form.path.trim().to_string(),
        _ => path.clone(),
    };
    let under = Under::Form(about, Some((&outcome, &changed)));
    render(&portal, Some(&session), &place, &form, StatusCode::OK, under).await
}

#[cfg(test)]
#[path = "browse_change_tests.rs"]
mod change_tests;
#[cfg(test)]
#[path = "browse_edit_tests.rs"]
mod tests;

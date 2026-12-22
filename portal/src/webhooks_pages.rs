//! A repository's Webhooks settings pages under `/r/{id}/settings/webhooks`, every one behind a signed-in session: the
//! list with its Add form (`webhooks.list`, `webhooks.sources`, `webhooks.create`), a subscription's edit and delete
//! (`webhooks.update`, `webhooks.delete`), its ping and secret rotation (`webhooks.ping`, `webhooks.rotateSecret`),
//! its deliveries (`webhooks.deliveries`) and one delivery with its redeliver (`webhooks.delivery`,
//! `webhooks.redeliver`). Every call is the user's own; every rule is the op's, the page only renders its answer.
//! Each POST carries the session's CSRF token, checked before anything is read or called. A secret the create or
//! the rotate answers is drawn once on the page that answers the POST and kept nowhere.

use std::collections::BTreeSet;
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Extension, Router};
use serde::{Deserialize, Serialize};

use crate::browse_pages::{self, failed, page, signed_in};
use crate::gateway::webhooks::{
    Attempt, Change, DeliveryPage, OfferedEventType, Subscription, DELIVERY_DELIVERED, DELIVERY_PAGE, DELIVERY_PENDING,
    DISABLED_BY_MANAGER, DISABLED_CREATOR_DELETED, DISABLED_CREATOR_LOST_ACCESS, DISABLED_FAILING, DISABLED_GONE,
    KIND_LOREHUB, STATE_ACTIVE,
};
use crate::gateway::OpError;
use crate::lore::browse::BrowseError;
use crate::lore::RepositoryId;
use crate::manage_pages::csrf_ok;
use crate::pages::RepoView;
use crate::session::Session;
use crate::views::{User, UNKNOWN_USER};
use crate::Portal;

pub(crate) const TEMPLATES: [(&str, &str); 5] = [
    ("repo-webhooks.html", include_str!("templates/repo-webhooks.html")),
    ("repo-webhook.html", include_str!("templates/repo-webhook.html")),
    (
        "repo-webhook-deliveries.html",
        include_str!("templates/repo-webhook-deliveries.html"),
    ),
    (
        "repo-webhook-delivery.html",
        include_str!("templates/repo-webhook-delivery.html"),
    ),
    ("webhook-parts.html", include_str!("templates/webhook-parts.html")),
];

/// `webhooks.create`, Invalid: the create named no event type (`webhooks` module).
pub(crate) const NO_EVENT_TYPES: &str = "event_types is empty";

const UNAVAILABLE: &str = "Webhooks are unavailable right now. Try again later.";
const CHANGED: &str = "The subscription changed since you loaded this page. Reload and try again.";
const NO_SUBSCRIPTION: &str = "NotFound: this webhook does not exist (it may have been deleted), or you cannot see it.";
const NO_DELIVERY: &str = "NotFound: this delivery does not exist, was removed after 14 days, or you cannot see it.";
const NOT_REDELIVERABLE: &str =
    "Conflict: this delivery is still pending, or its subscription is disabled. Re-enable the subscription first.";

/// `GET /r/{id}/settings/webhooks`, `GET`/`POST .../new`, `GET .../{sub}`, `POST .../{sub}/update`, `.../active`,
/// `.../delete`, `.../ping` and `.../rotate`, `GET .../{sub}/deliveries`, `GET .../{sub}/deliveries/{delivery}` and
/// `POST .../{sub}/deliveries/{delivery}/redeliver`.
pub(crate) fn routes() -> Router<Arc<Portal>> {
    Router::new()
        .route("/r/{id}/settings/webhooks", get(list_page))
        .route("/r/{id}/settings/webhooks/new", get(new_page).post(create))
        .route("/r/{id}/settings/webhooks/{sub}", get(edit_page))
        .route("/r/{id}/settings/webhooks/{sub}/update", post(update))
        .route("/r/{id}/settings/webhooks/{sub}/active", post(set_active))
        .route("/r/{id}/settings/webhooks/{sub}/delete", post(delete))
        .route("/r/{id}/settings/webhooks/{sub}/ping", post(ping))
        .route("/r/{id}/settings/webhooks/{sub}/rotate", post(rotate))
        .route("/r/{id}/settings/webhooks/{sub}/deliveries", get(deliveries_page))
        .route(
            "/r/{id}/settings/webhooks/{sub}/deliveries/{delivery}",
            get(delivery_page),
        )
        .route(
            "/r/{id}/settings/webhooks/{sub}/deliveries/{delivery}/redeliver",
            post(redeliver),
        )
}

/// A banner: `tone` is its class (`err`, `info`, `warn`).
#[derive(Clone, Serialize)]
struct Note {
    tone: &'static str,
    text: String,
}

impl Note {
    fn err(text: impl Into<String>) -> Note {
        Note {
            tone: "err",
            text: text.into(),
        }
    }
}

/// The chrome every page of the tab shares.
#[derive(Serialize)]
struct Chrome {
    title: String,
    user: Option<User>,
    repo: RepoView,
    tab: &'static str,
    subtab: &'static str,
    /// The list's count on the Webhooks sub-tab; none when the list was not read.
    webhooks_count: Option<usize>,
    /// `/r/<id>/settings/webhooks`.
    base: String,
    csrf: String,
    /// The page's banner, over everything.
    banner: Option<Note>,
}

/// The repository a page of the tab is on, opened as the signed-in user.
struct Opened {
    repository: RepositoryId,
    repo: RepoView,
    token: String,
    base: String,
}

impl Opened {
    async fn chrome(self, portal: &Portal, session: &Session, title: String, count: Option<usize>) -> (Chrome, String) {
        let chrome = Chrome {
            title,
            user: signed_in(portal, Some(session)).await,
            repo: self.repo,
            tab: "settings",
            subtab: "webhooks",
            webhooks_count: count,
            base: self.base,
            csrf: session.csrf.clone(),
            banner: None,
        };
        (chrome, self.token)
    }
}

/// Opens repository `id` for a page of the tab; `Err` is the state page of its failure.
async fn open(portal: &Portal, session: &Session, id: &str) -> Result<Opened, Box<Response>> {
    let opened = match browse_pages::open(portal, Some(session), id).await {
        Ok(opened) => opened,
        Err(error) => return Err(Box::new(failed(portal, Some(session), &error).await)),
    };
    let Some(repository) = RepositoryId::parse(id) else {
        return Err(Box::new(failed(portal, Some(session), &BrowseError::NotFound).await));
    };
    let repo = opened.view(portal);
    let base = format!("{}/settings/webhooks", repo.href);
    let token = session.login.lock().await.access_token.clone();
    Ok(Opened {
        repository,
        repo,
        token,
        base,
    })
}

/// The banner and status of a read the page draws around: Forbidden with the op's reason, or unavailable; `Err` is
/// the state page of any other failure (a list NotFound: no such repository for this user).
async fn read_refused(portal: &Portal, session: &Session, error: OpError) -> Result<(StatusCode, Note), Box<Response>> {
    match error {
        OpError::Forbidden(reason) => Ok((StatusCode::FORBIDDEN, Note::err(format!("Forbidden: {reason}")))),
        OpError::Unavailable(_) => Ok((StatusCode::SERVICE_UNAVAILABLE, Note::err(UNAVAILABLE))),
        error => Err(Box::new(failed(portal, Some(session), &BrowseError::from(error)).await)),
    }
}

/// The banner and status of a refused write, `conflict` the sentence of its Conflict; none for an error that is the
/// error page.
fn write_refused(error: &OpError, conflict: &str) -> Option<(StatusCode, Note)> {
    Some(match error {
        OpError::Invalid(reason) if reason == NO_EVENT_TYPES => (
            StatusCode::BAD_REQUEST,
            Note::err("Invalid: pick at least one event type."),
        ),
        OpError::Invalid(reason) => (StatusCode::BAD_REQUEST, Note::err(format!("Invalid: {reason}"))),
        OpError::Forbidden(reason) => (StatusCode::FORBIDDEN, Note::err(format!("Forbidden: {reason}"))),
        OpError::Conflict(_) => (StatusCode::CONFLICT, Note::err(conflict)),
        OpError::NotFound => (StatusCode::NOT_FOUND, Note::err(NO_SUBSCRIPTION)),
        OpError::Unavailable(_) => (StatusCode::SERVICE_UNAVAILABLE, Note::err(UNAVAILABLE)),
        _ => return None,
    })
}

/// `page` answered with `status` once it rendered.
fn with_status(mut response: Response, status: StatusCode) -> Response {
    if response.status() == StatusCode::OK {
        *response.status_mut() = status;
    }
    response
}

/// A form body's fields in order; a field sent several times (`event_types`) is there each time.
pub(crate) struct Fields(Vec<(String, String)>);

impl Fields {
    pub(crate) fn parse(body: &[u8]) -> Fields {
        Fields(url::form_urlencoded::parse(body).into_owned().collect())
    }

    pub(crate) fn first(&self, name: &str) -> Option<&str> {
        self.0
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }

    pub(crate) fn text(&self, name: &str) -> String {
        self.first(name).unwrap_or_default().to_string()
    }

    /// Each field named `prefix` and more, as the rest of its name and its value, in the order sent.
    pub(crate) fn prefixed<'a>(&'a self, prefix: &'a str) -> impl Iterator<Item = (&'a str, &'a str)> {
        self.0
            .iter()
            .filter_map(move |(key, value)| Some((key.strip_prefix(prefix)?, value.as_str())))
    }

    pub(crate) fn all(&self, name: &str) -> Vec<String> {
        self.0
            .iter()
            .filter(|(key, _)| key == name)
            .map(|(_, value)| value.clone())
            .collect()
    }
}

/// The CSRF refusal of a POST whose form does not carry the session's token.
fn csrf_refused(session: &Session, fields: &Fields, what: &str) -> Option<Response> {
    if csrf_ok(session, fields.first("csrf")) {
        return None;
    }
    tracing::warn!("{what} refused: the form does not carry the session's CSRF token");
    Some(StatusCode::FORBIDDEN.into_response())
}

/// `2026-12-20 10:42` from an RFC 3339 UTC time, with `:07` seconds when `seconds`; any other text as it is.
fn utc(raw: &str, seconds: bool) -> String {
    let b = raw.as_bytes();
    if b.len() < 20 || b[10] != b'T' || b[b.len() - 1] != b'Z' {
        return raw.to_string();
    }
    let end = if seconds { 19 } else { 16 };
    format!("{} {}", &raw[..10], &raw[11..end])
}

/// The badge tone of a delivery state.
fn delivery_tone(state: &str) -> &'static str {
    match state {
        DELIVERY_DELIVERED => "ok",
        DELIVERY_PENDING => "warn",
        _ => "err",
    }
}

/// The fixed sentence of a disabled subscription's reason, naming the creator's handle where it matters.
fn reason_text(reason: Option<&str>, creator: &str) -> String {
    match reason {
        Some(DISABLED_FAILING) => "failing: four deliveries parked in a row".to_string(),
        Some(DISABLED_CREATOR_LOST_ACCESS) => {
            format!("creator_lost_access: the creator ({creator}) no longer holds read")
        }
        Some(DISABLED_CREATOR_DELETED) => "creator_deleted: the creator's account was deleted".to_string(),
        Some(DISABLED_BY_MANAGER) => "manager: someone turned it off".to_string(),
        Some(DISABLED_GONE) => "gone: the endpoint answered 410".to_string(),
        Some(other) => other.to_string(),
        None => String::new(),
    }
}

/// The newest delivery of a list row.
#[derive(Serialize)]
struct LastView {
    href: String,
    state: String,
    tone: &'static str,
    status: String,
    when: String,
}

/// One row of the list.
#[derive(Serialize)]
struct Row {
    href: String,
    url: String,
    description: String,
    event_types: Vec<String>,
    active: bool,
    revision: i64,
    reason: String,
    last: Option<LastView>,
    /// The creator's handle; none draws "unknown user".
    creator: Option<String>,
}

/// The creators' handles of `subscriptions`, one `lorehub.users` call; a failed call names no one.
async fn creators(
    portal: &Portal,
    token: &str,
    repository: &RepositoryId,
    subscriptions: &[&Subscription],
) -> Vec<(String, String)> {
    let ids: BTreeSet<&str> = subscriptions
        .iter()
        .filter_map(|s| s.creator_id.as_deref())
        .filter(|id| !id.is_empty())
        .collect();
    if ids.is_empty() {
        return Vec::new();
    }
    let ids: Vec<&str> = ids.into_iter().collect();
    match portal.gateway.users(token, repository, &ids).await {
        Ok(accounts) => accounts
            .into_iter()
            .filter(|account| !account.handle.is_empty())
            .map(|account| (account.id, account.handle))
            .collect(),
        Err(error) => {
            tracing::warn!(
                "the webhook creators of repository {} are not named: {error}",
                repository.hex()
            );
            Vec::new()
        }
    }
}

fn handle_of<'a>(handles: &'a [(String, String)], subscription: &Subscription) -> Option<&'a str> {
    let id = subscription.creator_id.as_deref()?;
    handles
        .iter()
        .find(|(known, _)| known == id)
        .map(|(_, handle)| handle.as_str())
}

fn row(base: &str, subscription: &Subscription, handles: &[(String, String)]) -> Row {
    let href = format!("{base}/{}", subscription.id);
    let creator = handle_of(handles, subscription).map(str::to_string);
    let active = subscription.state == STATE_ACTIVE;
    let reason = if active {
        String::new()
    } else {
        reason_text(
            subscription.disabled_reason.as_deref(),
            creator.as_deref().unwrap_or(UNKNOWN_USER),
        )
    };
    let last = subscription.last_delivery.as_ref().map(|last| LastView {
        href: format!("{href}/deliveries/{}", last.delivery_id),
        state: last.state.clone(),
        tone: delivery_tone(&last.state),
        status: last.status.map(|s| s.to_string()).unwrap_or_default(),
        when: last
            .attempted_at
            .as_deref()
            .map(|at| format!("{} UTC", utc(at, false)))
            .unwrap_or_default(),
    });
    Row {
        href,
        url: subscription.url.clone(),
        description: subscription.description.clone(),
        event_types: subscription.event_types.clone(),
        active,
        revision: subscription.revision,
        reason,
        last,
        creator,
    }
}

/// One event type checkbox of a form.
#[derive(Serialize)]
struct TypeRow {
    name: String,
    /// `v1, a branch moved to a new head`.
    detail: String,
    read_action: String,
    checked: bool,
}

/// The event types of one source.
#[derive(Serialize)]
struct Group {
    source: String,
    types: Vec<TypeRow>,
}

/// The Add or the Edit form.
#[derive(Serialize)]
struct FormView {
    action: String,
    url: String,
    description: String,
    groups: Vec<Group>,
    revision: i64,
    /// The Edit form's values as the subscription holds them, sent back so the update names only what changed.
    shown_url: String,
    shown_description: String,
    shown_types: Vec<String>,
    banner: Option<Note>,
}

/// `offered` grouped by source in their order, each checked when `selected` names it, then a last group of the
/// types in `held` (the subscription's own) that no source offers now: a type a newer declaration dropped stays on
/// the subscription, so it is drawn too and an untouched list posts back as it was.
fn groups(offered: &[OfferedEventType], selected: &[String], held: &[String]) -> Vec<Group> {
    let mut groups: Vec<Group> = Vec::new();
    for offer in offered {
        let row = TypeRow {
            name: offer.name.clone(),
            detail: format!("v{}, {}", offer.version, offer.description.trim_end_matches('.')),
            read_action: offer.read_action.clone(),
            checked: selected.contains(&offer.name),
        };
        match groups.iter_mut().find(|group| group.source == offer.source) {
            Some(group) => group.types.push(row),
            None => groups.push(Group {
                source: offer.source.clone(),
                types: vec![row],
            }),
        }
    }
    let dropped: Vec<TypeRow> = held
        .iter()
        .filter(|name| !offered.iter().any(|offer| &offer.name == *name))
        .map(|name| TypeRow {
            name: name.clone(),
            detail: NO_LONGER_OFFERED.to_string(),
            read_action: String::new(),
            checked: selected.contains(name),
        })
        .collect();
    if !dropped.is_empty() {
        groups.push(Group {
            source: "No longer offered".to_string(),
            types: dropped,
        });
    }
    groups
}

/// The line of a held type no source offers now.
const NO_LONGER_OFFERED: &str =
    "No source offers it now; it stays while checked, and saving a changed list with it checked is refused (Invalid)";

/// A secret drawn once: after a create (`url` set) or a rotate.
#[derive(Serialize)]
struct SecretView {
    created: bool,
    url: String,
    secret: String,
}

/// One attempt, of a ping or of a delivery.
#[derive(Serialize)]
struct AttemptView {
    number: u32,
    tone: &'static str,
    status: String,
    when: String,
    duration: u64,
    error: Option<String>,
    body: String,
    truncated: bool,
}

fn attempt_view(attempt: &Attempt) -> AttemptView {
    let (tone, status) = match attempt.status {
        Some(status) if (200..300).contains(&status) => ("ok", status.to_string()),
        Some(status) => ("err", status.to_string()),
        None => ("err", "no response".to_string()),
    };
    AttemptView {
        number: attempt.number,
        tone,
        status,
        when: format!("{} UTC", utc(&attempt.attempted_at, true)),
        duration: attempt.duration_ms,
        error: attempt.error.clone().filter(|error| !error.is_empty()),
        body: attempt.response_body.clone(),
        truncated: attempt.response_truncated,
    }
}

/// A ping's answer and the endpoint it went to.
#[derive(Serialize)]
struct PingView {
    url: String,
    attempt: AttemptView,
}

#[derive(Serialize)]
struct ListPage {
    #[serde(flatten)]
    chrome: Chrome,
    /// The list; none on the New page or when the list was not read.
    rows: Option<Vec<Row>>,
    secret: Option<SecretView>,
    ping: Option<PingView>,
    /// The Add form; none when the sources were not read.
    add: Option<FormView>,
}

/// What the list page draws besides the list.
#[derive(Default)]
struct Extras {
    banner: Option<Note>,
    secret: Option<SecretView>,
    ping: Option<PingView>,
    /// The Add form sent back with its banner.
    add: Option<(String, String, Vec<String>, Note)>,
    /// The New page: no list.
    new: bool,
}

/// The list page (or the New page) of repository `id` with `extras`, answered with `status`.
async fn list_answer(portal: &Portal, session: &Session, id: &str, extras: Extras, status: StatusCode) -> Response {
    let opened = match open(portal, session, id).await {
        Ok(opened) => opened,
        Err(response) => return *response,
    };
    let repository = opened.repository;
    let resource = repository.hex();
    let name = opened.repo.name.clone();
    let webhooks = portal.gateway.webhooks(&opened.token);
    let (listed, offered) = tokio::join!(webhooks.list(KIND_LOREHUB, &resource), webhooks.sources(KIND_LOREHUB));
    let mut status = status;
    let mut banner = extras.banner;
    let (rows, count, _token, base) = match listed {
        Ok(listed) => {
            let token = opened.token.clone();
            let refs: Vec<&Subscription> = listed.iter().collect();
            let handles = creators(portal, &token, &repository, &refs).await;
            let rows: Vec<Row> = listed.iter().map(|s| row(&opened.base, s, &handles)).collect();
            (Some(rows), Some(listed.len()), token, opened.base.clone())
        }
        Err(error) => match read_refused(portal, session, error).await {
            Ok((refused, note)) => {
                status = refused;
                banner = Some(note);
                (None, None, opened.token.clone(), opened.base.clone())
            }
            Err(response) => return *response,
        },
    };
    let add = match offered {
        Ok(offered) if rows.is_some() => {
            let (url, description, selected, note) = match extras.add {
                Some((url, description, selected, note)) => (url, description, selected, Some(note)),
                None => (String::new(), String::new(), Vec::new(), None),
            };
            Some(FormView {
                action: format!("{base}/new"),
                url,
                description,
                groups: groups(&offered, &selected, &[]),
                revision: 0,
                shown_url: String::new(),
                shown_description: String::new(),
                shown_types: Vec::new(),
                banner: note,
            })
        }
        Ok(_) => None,
        Err(error) => {
            tracing::warn!("the webhook sources are not read: {error}");
            if banner.is_none() {
                banner = Some(Note::err(UNAVAILABLE));
            }
            None
        }
    };
    let title = format!("{name} webhooks");
    let (mut chrome, _) = opened.chrome(portal, session, title, count).await;
    chrome.banner = banner;
    let model = ListPage {
        chrome,
        rows: if extras.new { None } else { rows },
        secret: extras.secret,
        ping: extras.ping,
        add,
    };
    with_status(page(portal, "repo-webhooks.html", &model), status)
}

async fn list_page(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path(id): Path<String>,
) -> Response {
    list_answer(&portal, &session, &id, Extras::default(), StatusCode::OK).await
}

async fn new_page(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path(id): Path<String>,
) -> Response {
    let extras = Extras {
        new: true,
        ..Extras::default()
    };
    list_answer(&portal, &session, &id, extras, StatusCode::OK).await
}

/// Subscribes the form's URL to its event types and draws the list with the new secret, once; a refusal is the
/// list again with its banner on the Add form and the values sent.
async fn create(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path(id): Path<String>,
    body: Bytes,
) -> Response {
    let fields = Fields::parse(&body);
    if let Some(refused) = csrf_refused(&session, &fields, "a webhook create") {
        return refused;
    }
    let Some(repository) = RepositoryId::parse(&id) else {
        return failed(&portal, Some(&session), &BrowseError::NotFound).await;
    };
    let (url, description, types) = (
        fields.text("url"),
        fields.text("description"),
        fields.all("event_types"),
    );
    let token = session.login.lock().await.access_token.clone();
    let created = portal
        .gateway
        .webhooks(&token)
        .create(KIND_LOREHUB, &repository.hex(), &url, &types, &description)
        .await;
    match created {
        Ok(created) => {
            let extras = Extras {
                secret: Some(SecretView {
                    created: true,
                    url: created.subscription.url,
                    secret: created.secret,
                }),
                ..Extras::default()
            };
            list_answer(&portal, &session, &id, extras, StatusCode::OK).await
        }
        Err(error) => match write_refused(&error, CHANGED) {
            Some((status, note)) => {
                let extras = Extras {
                    add: Some((url, description, types, note)),
                    ..Extras::default()
                };
                list_answer(&portal, &session, &id, extras, status).await
            }
            None => failed(&portal, Some(&session), &BrowseError::from(error)).await,
        },
    }
}

/// The subscription `sub` of the list of the repository `opened` is: `Ok(None)` when the list does not hold it;
/// `Err` is the read's refusal as a status and banner, or the state page.
async fn find(
    portal: &Portal,
    session: &Session,
    opened: &Opened,
    sub: &str,
) -> Result<Result<Option<Subscription>, (StatusCode, Note)>, Box<Response>> {
    let listed = portal
        .gateway
        .webhooks(&opened.token)
        .list(KIND_LOREHUB, &opened.repository.hex())
        .await;
    match listed {
        Ok(listed) => Ok(Ok(listed.into_iter().find(|s| s.id == sub))),
        Err(error) => read_refused(portal, session, error).await.map(Err),
    }
}

#[derive(Serialize)]
struct EditPage {
    #[serde(flatten)]
    chrome: Chrome,
    /// The subscription's URL; empty when there is none.
    url: String,
    /// `/r/<id>/settings/webhooks/<sub>`, the delete form's base.
    href: String,
    edit: Option<FormView>,
}

/// The values an Edit form was sent with, and its banner.
struct Sent {
    url: String,
    description: String,
    types: Vec<String>,
    note: Note,
}

/// The edit page of subscription `sub`, with the form `sent` back when given, answered with `status`.
async fn edit_answer(
    portal: &Portal,
    session: &Session,
    id: &str,
    sub: &str,
    sent: Option<Sent>,
    status: StatusCode,
) -> Response {
    let opened = match open(portal, session, id).await {
        Ok(opened) => opened,
        Err(response) => return *response,
    };
    let found = match find(portal, session, &opened, sub).await {
        Ok(found) => found,
        Err(response) => return *response,
    };
    let title = format!("{} webhook", opened.repo.name);
    let offered = portal.gateway.webhooks(&opened.token).sources(KIND_LOREHUB).await;
    let base = opened.base.clone();
    let (mut chrome, _) = opened.chrome(portal, session, title, None).await;
    let (status, edit, url) = match (found, offered) {
        (Ok(Some(subscription)), Ok(offered)) => {
            let (url, description, types, note) = match sent {
                Some(sent) => (sent.url, sent.description, sent.types, Some(sent.note)),
                None => (
                    subscription.url.clone(),
                    subscription.description.clone(),
                    subscription.event_types.clone(),
                    None,
                ),
            };
            let form = FormView {
                action: format!("{base}/{}/update", subscription.id),
                url,
                description,
                groups: groups(&offered, &types, &subscription.event_types),
                revision: subscription.revision,
                shown_url: subscription.url.clone(),
                shown_description: subscription.description.clone(),
                shown_types: subscription.event_types.clone(),
                banner: note,
            };
            (status, Some(form), subscription.url)
        }
        (Ok(Some(_)), Err(error)) => {
            tracing::warn!("the webhook sources are not read: {error}");
            chrome.banner = Some(Note::err(UNAVAILABLE));
            (StatusCode::SERVICE_UNAVAILABLE, None, String::new())
        }
        (Ok(None), _) => {
            chrome.banner = Some(Note::err(NO_SUBSCRIPTION));
            (StatusCode::NOT_FOUND, None, String::new())
        }
        (Err((refused, note)), _) => {
            chrome.banner = Some(note);
            (refused, None, String::new())
        }
    };
    let href = format!("{base}/{sub}");
    let model = EditPage {
        chrome,
        url,
        href,
        edit,
    };
    with_status(page(portal, "repo-webhook.html", &model), status)
}

async fn edit_page(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path((id, sub)): Path<(String, String)>,
) -> Response {
    edit_answer(&portal, &session, &id, &sub, None, StatusCode::OK).await
}

/// The revision a form names; none when it names none that parses.
fn revision(fields: &Fields) -> Option<i64> {
    fields.first("revision").and_then(|r| r.parse().ok())
}

/// Saves the Edit form at its revision and goes back to the list; a refusal is the edit page again with its
/// banner and the values sent. A field equal to what the page was drawn with is not sent.
async fn update(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path((id, sub)): Path<(String, String)>,
    body: Bytes,
) -> Response {
    let fields = Fields::parse(&body);
    if let Some(refused) = csrf_refused(&session, &fields, "a webhook update") {
        return refused;
    }
    let Some(revision) = revision(&fields) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let (url, description, types) = (
        fields.text("url"),
        fields.text("description"),
        fields.all("event_types"),
    );
    let shown = |name: &str| fields.first(name).map(str::to_string);
    let shown_types = fields.all("shown_event_types");
    let same_types = types.iter().collect::<BTreeSet<_>>() == shown_types.iter().collect::<BTreeSet<_>>();
    let change = Change {
        url: (shown("shown_url").as_deref() != Some(url.as_str())).then(|| url.clone()),
        description: (shown("shown_description").as_deref() != Some(description.as_str())).then(|| description.clone()),
        event_types: (!same_types).then(|| types.clone()),
        active: None,
    };
    let token = session.login.lock().await.access_token.clone();
    match portal.gateway.webhooks(&token).update(&sub, revision, &change).await {
        Ok(_) => Redirect::to(&format!("/r/{id}/settings/webhooks")).into_response(),
        Err(error) => match write_refused(&error, CHANGED) {
            Some((status, note)) => {
                let sent = Sent {
                    url,
                    description,
                    types,
                    note,
                };
                edit_answer(&portal, &session, &id, &sub, Some(sent), status).await
            }
            None => failed(&portal, Some(&session), &BrowseError::from(error)).await,
        },
    }
}

/// The list again with `error`'s banner, `conflict` the sentence of a Conflict; the error page for an error that
/// is one.
async fn list_refused(portal: &Portal, session: &Session, id: &str, error: OpError, conflict: &str) -> Response {
    match write_refused(&error, conflict) {
        Some((status, note)) => {
            let extras = Extras {
                banner: Some(note),
                ..Extras::default()
            };
            list_answer(portal, session, id, extras, status).await
        }
        None => failed(portal, Some(session), &BrowseError::from(error)).await,
    }
}

/// Disables (`active=false`) or re-enables (`active=true`) subscription `sub` at the form's revision.
async fn set_active(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path((id, sub)): Path<(String, String)>,
    body: Bytes,
) -> Response {
    let fields = Fields::parse(&body);
    if let Some(refused) = csrf_refused(&session, &fields, "a webhook enable or disable") {
        return refused;
    }
    let (Some(revision), Some(active)) = (revision(&fields), fields.first("active").and_then(|a| a.parse().ok()))
    else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let change = Change {
        active: Some(active),
        ..Change::default()
    };
    let token = session.login.lock().await.access_token.clone();
    match portal.gateway.webhooks(&token).update(&sub, revision, &change).await {
        Ok(_) => Redirect::to(&format!("/r/{id}/settings/webhooks")).into_response(),
        Err(error) => list_refused(&portal, &session, &id, error, CHANGED).await,
    }
}

async fn delete(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path((id, sub)): Path<(String, String)>,
    body: Bytes,
) -> Response {
    let fields = Fields::parse(&body);
    if let Some(refused) = csrf_refused(&session, &fields, "a webhook delete") {
        return refused;
    }
    let token = session.login.lock().await.access_token.clone();
    match portal.gateway.webhooks(&token).delete(&sub).await {
        Ok(()) => Redirect::to(&format!("/r/{id}/settings/webhooks")).into_response(),
        Err(error) => list_refused(&portal, &session, &id, error, CHANGED).await,
    }
}

/// Pings subscription `sub` and draws the list with the attempt.
async fn ping(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path((id, sub)): Path<(String, String)>,
    body: Bytes,
) -> Response {
    let fields = Fields::parse(&body);
    if let Some(refused) = csrf_refused(&session, &fields, "a webhook ping") {
        return refused;
    }
    let token = session.login.lock().await.access_token.clone();
    match portal.gateway.webhooks(&token).ping(&sub).await {
        Ok(attempt) => {
            let extras = Extras {
                ping: Some(PingView {
                    url: fields.text("url"),
                    attempt: attempt_view(&attempt),
                }),
                ..Extras::default()
            };
            list_answer(&portal, &session, &id, extras, StatusCode::OK).await
        }
        Err(error) => list_refused(&portal, &session, &id, error, CHANGED).await,
    }
}

/// Rotates subscription `sub`'s secret and draws the list with the new one, once.
async fn rotate(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path((id, sub)): Path<(String, String)>,
    body: Bytes,
) -> Response {
    let fields = Fields::parse(&body);
    if let Some(refused) = csrf_refused(&session, &fields, "a webhook secret rotation") {
        return refused;
    }
    let token = session.login.lock().await.access_token.clone();
    match portal.gateway.webhooks(&token).rotate_secret(&sub).await {
        Ok(rotated) => {
            let extras = Extras {
                secret: Some(SecretView {
                    created: false,
                    url: String::new(),
                    secret: rotated.secret,
                }),
                ..Extras::default()
            };
            list_answer(&portal, &session, &id, extras, StatusCode::OK).await
        }
        Err(error) => list_refused(&portal, &session, &id, error, CHANGED).await,
    }
}

#[derive(Deserialize)]
struct CursorQuery {
    #[serde(default)]
    cursor: String,
}

/// The subscription a deliveries page names in its head.
#[derive(Serialize)]
struct SubView {
    href: String,
    url: String,
    active: bool,
}

#[derive(Serialize)]
struct DeliveryRow {
    id: String,
    href: String,
    event_type: String,
    version: u32,
    state: String,
    tone: &'static str,
    attempts: u32,
    last_status: String,
    created: String,
    next: String,
}

#[derive(Serialize)]
struct DeliveriesPage {
    #[serde(flatten)]
    chrome: Chrome,
    sub: Option<SubView>,
    rows: Vec<DeliveryRow>,
    /// The Older link; empty on the last page.
    older: String,
}

/// The subscription `sub` of repository `id` for a deliveries page: `Err` is the page's answer (the state page, or
/// `Ok` with the chrome and the banner and status of a refusal or a subscription the list does not hold).
async fn sub_of(
    portal: &Portal,
    session: &Session,
    id: &str,
    sub: &str,
    title: &str,
) -> Result<(Chrome, String, Result<Subscription, StatusCode>), Box<Response>> {
    let opened = open(portal, session, id).await?;
    let found = find(portal, session, &opened, sub).await?;
    let title = format!("{} {title}", opened.repo.name);
    let (mut chrome, token) = opened.chrome(portal, session, title, None).await;
    let found = match found {
        Ok(Some(subscription)) => Ok(subscription),
        Ok(None) => {
            chrome.banner = Some(Note::err(NO_SUBSCRIPTION));
            Err(StatusCode::NOT_FOUND)
        }
        Err((status, note)) => {
            chrome.banner = Some(note);
            Err(status)
        }
    };
    Ok((chrome, token, found))
}

async fn deliveries_page(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path((id, sub)): Path<(String, String)>,
    Query(query): Query<CursorQuery>,
) -> Response {
    let (mut chrome, token, found) = match sub_of(&portal, &session, &id, &sub, "webhook deliveries").await {
        Ok(opened) => opened,
        Err(response) => return *response,
    };
    let (mut sub_view, mut rows, mut older) = (None, Vec::new(), String::new());
    let status = match found {
        Ok(subscription) => {
            let href = format!("{}/{}", chrome.base, subscription.id);
            let read: Result<DeliveryPage, OpError> = portal
                .gateway
                .webhooks(&token)
                .deliveries(&subscription.id, &query.cursor, DELIVERY_PAGE)
                .await;
            let status = match read {
                Ok(listed) => {
                    rows = listed
                        .deliveries
                        .iter()
                        .map(|d| DeliveryRow {
                            id: d.id.clone(),
                            href: format!("{href}/deliveries/{}", d.id),
                            event_type: d.event_type.clone(),
                            version: d.event_version,
                            state: d.state.clone(),
                            tone: delivery_tone(&d.state),
                            attempts: d.attempts,
                            last_status: d.last_status.map(|s| s.to_string()).unwrap_or_default(),
                            created: utc(&d.created_at, false),
                            next: d
                                .next_attempt_at
                                .as_deref()
                                .map(|at| utc(at, false))
                                .unwrap_or_default(),
                        })
                        .collect();
                    if !listed.next_cursor.is_empty() {
                        let cursor: String =
                            url::form_urlencoded::byte_serialize(listed.next_cursor.as_bytes()).collect();
                        older = format!("{href}/deliveries?cursor={cursor}");
                    }
                    StatusCode::OK
                }
                Err(error) => match read_refused(&portal, &session, error).await {
                    Ok((status, note)) => {
                        chrome.banner = Some(note);
                        status
                    }
                    Err(response) => return *response,
                },
            };
            sub_view = Some(SubView {
                href,
                url: subscription.url,
                active: subscription.state == STATE_ACTIVE,
            });
            status
        }
        Err(status) => status,
    };
    let model = DeliveriesPage {
        chrome,
        sub: sub_view,
        rows,
        older,
    };
    with_status(page(&portal, "repo-webhook-deliveries.html", &model), status)
}

/// One delivery, its request as sent.
#[derive(Serialize)]
struct DeliveryView {
    id: String,
    event_type: String,
    version: u32,
    state: String,
    tone: &'static str,
    attempts: u32,
    last_status: String,
    created: String,
    request_body: String,
    request_truncated: bool,
    /// The redeliver form's action.
    action: String,
}

#[derive(Serialize)]
struct DeliveryDetailPage {
    #[serde(flatten)]
    chrome: Chrome,
    sub: Option<SubView>,
    delivery: Option<DeliveryView>,
    /// Oldest first.
    attempts: Vec<AttemptView>,
    /// A redeliver's answer, drawn in the Redeliver panel.
    redelivered: Option<Note>,
}

/// The page of delivery `delivery` of subscription `sub`, with `redelivered` in its Redeliver panel, answered with
/// `status`. A delivery the op does not find, or one of another subscription, is NotFound.
async fn delivery_answer(
    portal: &Portal,
    session: &Session,
    (id, sub, delivery): (&str, &str, &str),
    redelivered: Option<Note>,
    status: StatusCode,
) -> Response {
    let (mut chrome, token, found) = match sub_of(portal, session, id, sub, "webhook delivery").await {
        Ok(opened) => opened,
        Err(response) => return *response,
    };
    let (mut sub_view, mut view, mut attempts, mut redelivered) = (None, None, Vec::new(), redelivered);
    let status = match found {
        Ok(subscription) => {
            let href = format!("{}/{}", chrome.base, subscription.id);
            let read = portal.gateway.webhooks(&token).delivery(delivery).await;
            let status = match read {
                Ok(read) if read.subscription_id == subscription.id => {
                    let d = &read.summary;
                    view = Some(DeliveryView {
                        id: d.id.clone(),
                        event_type: d.event_type.clone(),
                        version: d.event_version,
                        state: d.state.clone(),
                        tone: delivery_tone(&d.state),
                        attempts: d.attempts,
                        last_status: d.last_status.map(|s| s.to_string()).unwrap_or_default(),
                        created: format!("{} UTC", utc(&d.created_at, false)),
                        request_body: read.request_body.clone(),
                        request_truncated: read.request_truncated,
                        action: format!("{href}/deliveries/{}/redeliver", d.id),
                    });
                    attempts = read.attempts.iter().map(attempt_view).collect();
                    status
                }
                Ok(_) | Err(OpError::NotFound) => {
                    chrome.banner = Some(Note::err(NO_DELIVERY));
                    redelivered = None;
                    StatusCode::NOT_FOUND
                }
                Err(error) => match read_refused(portal, session, error).await {
                    Ok((status, note)) => {
                        chrome.banner = Some(note);
                        redelivered = None;
                        status
                    }
                    Err(response) => return *response,
                },
            };
            sub_view = Some(SubView {
                href,
                url: subscription.url,
                active: subscription.state == STATE_ACTIVE,
            });
            status
        }
        Err(status) => status,
    };
    let model = DeliveryDetailPage {
        chrome,
        sub: sub_view,
        delivery: view,
        attempts,
        redelivered,
    };
    with_status(page(portal, "repo-webhook-delivery.html", &model), status)
}

async fn delivery_page(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path((id, sub, delivery)): Path<(String, String, String)>,
) -> Response {
    delivery_answer(&portal, &session, (&id, &sub, &delivery), None, StatusCode::OK).await
}

/// Queues delivery `delivery` again and draws its page with the answer in the Redeliver panel; a NotFound is the
/// page's own NotFound.
async fn redeliver(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path((id, sub, delivery)): Path<(String, String, String)>,
    body: Bytes,
) -> Response {
    let fields = Fields::parse(&body);
    if let Some(refused) = csrf_refused(&session, &fields, "a webhook redeliver") {
        return refused;
    }
    let token = session.login.lock().await.access_token.clone();
    let (note, status) = match portal.gateway.webhooks(&token).redeliver(&delivery).await {
        Ok(()) => (
            Some(Note {
                tone: "info",
                text: "Queued again. A new attempt follows shortly.".to_string(),
            }),
            StatusCode::OK,
        ),
        Err(OpError::NotFound) => (None, StatusCode::OK),
        Err(error) => match write_refused(&error, NOT_REDELIVERABLE) {
            Some((status, note)) => (Some(note), status),
            None => return failed(&portal, Some(&session), &BrowseError::from(error)).await,
        },
    };
    delivery_answer(&portal, &session, (&id, &sub, &delivery), note, status).await
}

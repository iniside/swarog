//! Saved views of the item list: the views bar above the table and the forms that create, change, share and delete a
//! view, under `/t/{key}/views` and `/r/{id}/views`.

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::post;
use axum::{Extension, Form, Router};
use serde::{Deserialize, Serialize};

use crate::browse_pages::{failed, COUNT_BUDGET};
use crate::confirm_dialog::{confirm_href, ConfirmDialog, ConfirmText};
use crate::gateway::tracker::Tracker;
use crate::gateway::tracker_types::{SavedView, ViewFields};
use crate::gateway::OpError;
use crate::lore::browse::BrowseError;
use crate::manage_pages::{csrf_ok, Banner};
use crate::merge_request_pages::token;
use crate::read_budget;
use crate::session::Session;
use crate::tracker_items_pages::{list_place, render_items, PlacePath, Under, DEFAULT_QUERY};
use crate::tracker_items_query::{columns_of, filtered_href, items_href, query_tokens, Links, ListRequest};
use crate::tracker_pages::{banner_of, ProjectChrome};
use crate::Portal;

const DELETE_DIALOG: &str = "delete-view";

/// The signed-in view writes, mounted behind `require_session`.
pub(crate) fn routes() -> Router<Arc<Portal>> {
    let mut router = Router::new();
    for base in ["/t/{key}/views", "/r/{id}/views"] {
        router = router
            .route(base, post(create_view))
            .route(&format!("{base}/edit"), post(edit_view))
            .route(&format!("{base}/delete"), post(delete_view))
            .route(&format!("{base}/share"), post(share_view));
    }
    router
}

/// The saved views of `project` the caller sees; `None` when the read fails or runs late.
pub(crate) async fn read_views(tracker: &Tracker<'_>, project: &str) -> Option<Vec<SavedView>> {
    read_budget::within(COUNT_BUDGET, "the project's saved views", tracker.list_views(project))
        .await
        .map(|listed| listed.views)
}

#[derive(Serialize)]
struct ViewLink {
    label: String,
    href: String,
    on: bool,
    /// The "My views" label is drawn before it.
    heading: bool,
}

/// The open view as its bar shows it, with what the viewer may do to it.
#[derive(Serialize)]
struct OpenView {
    id: String,
    name: String,
    version: i64,
    shared: bool,
    /// The viewer may rename, save and delete it.
    manage: bool,
    /// The viewer may turn it into a shared view.
    share: bool,
    /// The list's filter or columns differ from the stored ones.
    modified: bool,
    /// The stored query and columns, which a rename sends back unchanged.
    query: String,
    cols: String,
    rename_href: String,
    delete_href: String,
    renaming: bool,
}

#[derive(Serialize)]
pub(crate) struct ViewsBar {
    /// The built-in views, the shared ones, then the viewer's own.
    links: Vec<ViewLink>,
    /// The saved views could not be read.
    stale: bool,
    open: Option<OpenView>,
    /// The Save view menu is offered, and with it whether it may share.
    can_save: bool,
    can_share: bool,
    /// The list shown, as the forms send it back.
    back: String,
    cancel_href: String,
    action: String,
    /// The list's filter and columns, which Save view and Save changes store.
    query: String,
    cols: String,
}

/// The page the bar is drawn on.
pub(crate) struct BarInputs<'a> {
    pub(crate) chrome: &'a ProjectChrome,
    pub(crate) list_href: &'a str,
    pub(crate) request: &'a ListRequest,
    /// The filter in effect.
    pub(crate) query: &'a str,
    pub(crate) signed_in: bool,
    /// The list the page shows, with its filter, columns, view and page.
    pub(crate) here: &'a str,
}

/// The first page of the list as `view` stores it.
fn view_href(list_href: &str, view: &SavedView) -> String {
    let cols = view.columns.join(",");
    let links = Links {
        base: list_href,
        cols: Some(&cols),
        view: Some(&view.id),
    };
    filtered_href(links, &view.query)
}

fn with_param(href: &str, key: &str, value: &str) -> String {
    let value: String = url::form_urlencoded::byte_serialize(value.as_bytes()).collect();
    let sep = if href.contains('?') { '&' } else { '?' };
    format!("{href}{sep}{key}={value}")
}

pub(crate) fn views_bar(inputs: &BarInputs<'_>, views: Option<&[SavedView]>) -> ViewsBar {
    let BarInputs {
        chrome,
        list_href,
        request,
        query,
        signed_in,
        here,
    } = *inputs;
    let listed = views.unwrap_or_default();
    let open = request
        .view
        .as_deref()
        .and_then(|id| listed.iter().find(|view| view.id == id));
    let tokens = query_tokens(query);
    let shown = request.shown_columns();
    let builtin = |label: &str, href: String, stored: &str| ViewLink {
        label: label.to_string(),
        href,
        on: open.is_none() && request.has_default_columns() && tokens == query_tokens(stored),
        heading: false,
    };
    let plain = Links {
        base: list_href,
        cols: None,
        view: None,
    };
    let mut links = vec![
        builtin("Default", list_href.to_string(), DEFAULT_QUERY),
        builtin("All", filtered_href(plain, ""), ""),
    ];
    let mut own = false;
    let (shared, private): (Vec<_>, Vec<_>) = listed.iter().partition(|view| view.shared);
    for view in shared.into_iter().chain(private) {
        links.push(ViewLink {
            label: view.name.clone(),
            href: view_href(list_href, view),
            on: open.is_some_and(|open| open.id == view.id),
            heading: !view.shared && !std::mem::replace(&mut own, true),
        });
    }
    let open = open.map(|view| {
        // A listed private view is the caller's own.
        let manage = signed_in && (!view.shared || chrome.can_write);
        OpenView {
            id: view.id.clone(),
            name: view.name.clone(),
            version: view.version,
            shared: view.shared,
            manage,
            share: manage && !view.shared && chrome.can_write,
            modified: tokens != query_tokens(&view.query) || shown != columns_of(&view.columns),
            query: view.query.clone(),
            cols: view.columns.join(","),
            rename_href: with_param(here, "rename", &view.id),
            delete_href: confirm_href(here, DELETE_DIALOG),
            renaming: manage && request.rename.as_deref() == Some(view.id.as_str()),
        }
    });
    ViewsBar {
        links,
        stale: views.is_none(),
        open,
        can_save: signed_in && views.is_some(),
        can_share: chrome.can_write,
        back: here
            .split_once('?')
            .map(|(_, query)| query.to_string())
            .unwrap_or_default(),
        cancel_href: here.to_string(),
        action: format!("{}/views", chrome.base),
        query: query.to_string(),
        cols: shown.join(","),
    }
}

/// The confirmation of deleting the open view, when the viewer may.
pub(crate) fn delete_dialog(bar: &ViewsBar, request: &ListRequest, csrf: &str) -> Option<ConfirmDialog> {
    let view = bar.open.as_ref().filter(|view| view.manage)?;
    let title = format!("Delete the view {}?", view.name);
    let body = if view.shared {
        "The shared view disappears for everyone in the project. Items are not changed."
    } else {
        "This is your private view: only you lose it. Items are not changed."
    };
    let action = format!("{}/delete", bar.action);
    let text = ConfirmText {
        cancel: &bar.cancel_href,
        title: &title,
        body,
        action: &action,
        csrf,
        submit_label: "Delete view",
    };
    Some(
        ConfirmDialog::new(DELETE_DIALOG, request.confirm.as_deref(), text)
            .danger()
            .field("view", &view.id)
            .field("version", &view.version.to_string())
            .field("back", &bar.back),
    )
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct ViewForm {
    csrf: Option<String>,
    view: String,
    version: String,
    name: String,
    query: String,
    /// Comma-separated; empty is no column.
    cols: String,
    shared: Option<String>,
    /// The query string of the list the form was on, shown again when the write is refused.
    back: String,
}

impl ViewForm {
    fn columns(&self) -> Vec<String> {
        self.cols
            .split(',')
            .filter(|c| !c.is_empty())
            .map(str::to_string)
            .collect()
    }

    /// An unreadable version is 0, which the module refuses.
    fn version(&self) -> i64 {
        self.version.parse().unwrap_or_default()
    }
}

#[derive(Clone, Copy)]
enum Write {
    Create,
    Edit,
    Delete,
    Share,
}

async fn create_view(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path(path): Path<PlacePath>,
    Form(form): Form<ViewForm>,
) -> Response {
    write_view(&portal, &session, path, form, Write::Create).await
}

async fn edit_view(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path(path): Path<PlacePath>,
    Form(form): Form<ViewForm>,
) -> Response {
    write_view(&portal, &session, path, form, Write::Edit).await
}

async fn delete_view(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path(path): Path<PlacePath>,
    Form(form): Form<ViewForm>,
) -> Response {
    write_view(&portal, &session, path, form, Write::Delete).await
}

async fn share_view(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path(path): Path<PlacePath>,
    Form(form): Form<ViewForm>,
) -> Response {
    write_view(&portal, &session, path, form, Write::Share).await
}

/// Makes one view write and redirects to the list as the written view shows it (the list itself after a delete); a
/// refusal shows the list the form was on under its banner.
async fn write_view(portal: &Portal, session: &Session, path: PlacePath, form: ViewForm, write: Write) -> Response {
    if !csrf_ok(session, form.csrf.as_deref()) {
        tracing::warn!("tracker view write refused: the form does not carry the session's CSRF token");
        return StatusCode::FORBIDDEN.into_response();
    }
    let (key, repo) = match list_place(portal, session, path).await {
        Ok(place) => place,
        Err(answer) => return *answer,
    };
    let bearer = token(session).await;
    let tracker = portal.gateway.tracker(Some(&bearer));
    let columns = form.columns();
    let fields = ViewFields {
        name: form.name.trim(),
        query: &form.query,
        columns: &columns,
    };
    let written = match write {
        Write::Create => tracker
            .create_view(&key, &fields, form.shared.is_some())
            .await
            .map(Some),
        Write::Edit => tracker
            .edit_view(&key, &form.view, form.version(), &fields)
            .await
            .map(Some),
        Write::Delete => tracker
            .delete_view(&key, &form.view, form.version())
            .await
            .map(|()| None),
        Write::Share => tracker.share_view(&key, &form.view, form.version()).await.map(Some),
    };
    let under = Under::of(repo);
    let error = match written {
        Ok(view) => {
            let list = under.list_href(&key);
            let to = view.map_or_else(|| list.clone(), |view| view_href(&list, &view));
            return Redirect::to(&to).into_response();
        }
        Err(error) => error,
    };
    let Some((status, banner)) = banner_of(&error, "Saved views are unavailable right now. Try again later.") else {
        return failed(portal, Some(session), &BrowseError::from(error)).await;
    };
    // A view that is gone, or another user's: the project itself is checked by the list below.
    let banner = if matches!(error, OpError::NotFound) {
        Banner::err("That view no longer exists.")
    } else {
        banner
    };
    tracing::warn!("tracker view write on {key:?} refused: {error}");
    let request = ListRequest::parse(&form.back);
    render_items(portal, Some(session), &key, under, request, Some((status, banner))).await
}

/// The list URL of `here`: the path, filter, columns, view and page the request names.
pub(crate) fn here_href(list_href: &str, request: &ListRequest, cols: Option<&str>, trail: &[String]) -> String {
    let links = Links {
        base: list_href,
        cols,
        view: request.view.as_deref(),
    };
    items_href(links, request.q.as_deref(), &request.cursor, trail)
}

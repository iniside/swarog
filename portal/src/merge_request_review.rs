//! The review and draft comment forms of a merge request's pages: `POST /r/{id}/mr/{mr}/review` (the popover's verdict,
//! with the drafts it listed), `drafts` ("Add to review"), `drafts/edit` and `drafts/delete`. A form's `from` names
//! where it sits, which picks the page drawn again when it is not answered by a redirect. An edit or delete from the
//! popover draws its page again, so the typed summary and the chosen verdict stay.

use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::post;
use axum::{Extension, Form, Router};

use crate::gateway::review::NewComment;
use crate::gateway::OpError;
use crate::lore::RepositoryId;
use crate::manage_pages::Banner;
use crate::merge_request_drafts::Typed;
use crate::merge_request_files::{self, Target};
use crate::merge_request_forms::{checked, refusal, Kept};
use crate::merge_request_pages::{query_value, render, token, Shown};
use crate::pages::encode_path;
use crate::session::Session;
use crate::Portal;

pub(crate) fn routes() -> Router<Arc<Portal>> {
    Router::new()
        .route("/r/{id}/mr/{mr}/review", post(review))
        .route("/r/{id}/mr/{mr}/drafts", post(add))
        .route("/r/{id}/mr/{mr}/drafts/edit", post(edit))
        .route("/r/{id}/mr/{mr}/drafts/delete", post(delete))
}

// `reviewapi`'s Conflict reasons the pages word themselves.
const DRAFTS_MOVED: &str = "a draft comment changed or is gone; reload your drafts";
const HEAD_MOVED: &str = "the merge request moved on; review the new head";
const NOT_OPEN: &str = "merge request is not open";

const GONE: &str = "That pending comment is gone. It may have been sent or deleted.";

/// What one of the forms sent, the fields it lacks empty.
#[derive(Default)]
struct Sent {
    csrf: Option<String>,
    cursor: String,
    from: String,
    /// The draft an edit or delete is for.
    draft: String,
    body: String,
    head: String,
    verdict: String,
    thread_root: String,
    file: String,
    line: String,
    side: String,
    revision: String,
    /// The drafts the popover listed.
    draft_ids: Vec<String>,
    /// The popover's edit boxes (`edit_<id>`), by draft id.
    edits: HashMap<String, String>,
}

impl Sent {
    fn of(pairs: Vec<(String, String)>) -> Sent {
        let mut sent = Sent::default();
        for (name, value) in pairs {
            match name.as_str() {
                "csrf" => sent.csrf = Some(value),
                "cursor" => sent.cursor = value,
                "from" => sent.from = value,
                "draft" => sent.draft = value,
                "body" => sent.body = value,
                "head" => sent.head = value,
                "verdict" => sent.verdict = value,
                "thread_root" => sent.thread_root = value,
                "file" => sent.file = value,
                "line" => sent.line = value,
                "side" => sent.side = value,
                "revision" => sent.revision = value,
                "draft_ids" => sent.draft_ids.push(value),
                other => {
                    if let Some(id) = other.strip_prefix("edit_") {
                        sent.edits.insert(id.to_string(), value);
                    }
                }
            }
        }
        sent
    }

    /// The popover the form is in, else empty.
    fn popover(&self) -> &'static str {
        match self.from.as_str() {
            "review" => "review",
            "head" => "head",
            "bar" => "bar",
            _ => "",
        }
    }

    fn on_files(&self) -> bool {
        matches!(self.from.as_str(), "files" | "head" | "bar")
    }

    /// What the popover and the edit boxes held.
    fn typed(&self) -> Typed {
        let popover = self.popover();
        Typed {
            body: if popover.is_empty() {
                String::new()
            } else {
                self.body.clone()
            },
            verdict: self.verdict.clone(),
            head: if popover.is_empty() {
                String::new()
            } else {
                self.head.clone()
            },
            open: popover,
            edits: self.edits.clone(),
            lost: None,
        }
    }
}

/// The page a form sat on, drawn again.
struct Again<'a> {
    portal: &'a Portal,
    session: &'a Session,
    id: &'a str,
    mr: &'a str,
    sent: &'a Sent,
}

impl Again<'_> {
    async fn render(&self, kept: Kept, target: Option<Target>, banner: Banner, status: StatusCode) -> Response {
        let session = Some(self.session);
        if self.sent.on_files() {
            merge_request_files::render(
                self.portal,
                session,
                self.id,
                self.mr,
                target,
                kept.typed,
                Some(banner),
                status,
            )
            .await
        } else {
            let at = Shown {
                id: self.id,
                mr: self.mr,
                cursor: &self.sent.cursor,
            };
            render(self.portal, session, &at, kept, Some(banner), status).await
        }
    }

    /// The page with the refusal `error` of a write `doing`, over `kept`.
    async fn refused(&self, error: OpError, doing: &str, kept: Kept, target: Option<Target>) -> Response {
        match refusal(self.portal, self.session, error, doing, self.mr).await {
            Ok((status, banner)) => self.render(kept, target, banner, status).await,
            Err(page) => *page,
        }
    }

    /// The 303 to the page the form sat on, naming `done` for its banner, at `anchor`.
    fn redirect(&self, done: &str, anchor: &str) -> Response {
        let repository = RepositoryId::parse(self.id).map_or_else(|| self.id.to_string(), |id| id.hex());
        let mut href = format!("/r/{repository}/mr/{}", encode_path(self.mr));
        if self.sent.on_files() {
            href.push_str("/files");
        }
        let mut query = Vec::new();
        if !done.is_empty() {
            query.push(format!("done={done}"));
        }
        if !self.sent.cursor.is_empty() {
            query.push(format!("cursor={}", query_value(&self.sent.cursor)));
        }
        if !query.is_empty() {
            href = format!("{href}?{}", query.join("&"));
        }
        if !anchor.is_empty() {
            href = format!("{href}#{}", encode_path(anchor));
        }
        Redirect::to(&href).into_response()
    }
}

/// The banner of a refused review the portal words itself; `with_drafts` when it named drafts.
fn worded(reason: &str, with_drafts: bool) -> Option<&'static str> {
    match reason {
        DRAFTS_MOVED => {
            Some("Not sent: a pending comment on the list is gone. Nothing was sent. Check the list and submit again.")
        }
        HEAD_MOVED if with_drafts => Some(
            "Not sent: the source branch has moved since this page was loaded. Your pending comments are still here.",
        ),
        NOT_OPEN if with_drafts => {
            Some("Not sent: the merge request is no longer open. Your pending comments are still here.")
        }
        _ => None,
    }
}

async fn review(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path((id, mr)): Path<(String, String)>,
    Form(pairs): Form<Vec<(String, String)>>,
) -> Response {
    let mut sent = Sent::of(pairs);
    if let Some(refusal) = checked(&portal, &session, sent.csrf.as_deref(), &id, "review").await {
        return refusal;
    }
    // The popover of a gateway without drafts names no `from`: it is the Conversation page's.
    if sent.from.is_empty() {
        sent.from = "review".to_string();
    }
    let token = token(&session).await;
    let answer = portal
        .gateway
        .review(&token)
        .review(&mr, &sent.verdict, &sent.body, &sent.head, &sent.draft_ids)
        .await;
    let again = Again {
        portal: &portal,
        session: &session,
        id: &id,
        mr: &mr,
        sent: &sent,
    };
    let error = match answer {
        // Whichever page it was sent from, a review is read on the Conversation page.
        Ok(_) => {
            let conversation = Sent {
                cursor: sent.cursor.clone(),
                ..Sent::default()
            };
            return Again {
                sent: &conversation,
                ..again
            }
            .redirect("", "");
        }
        Err(error) => error,
    };
    let mut kept = Kept {
        typed: sent.typed(),
        ..Kept::default()
    };
    if let OpError::Conflict(reason) = &error {
        if reason == NOT_OPEN && !sent.body.is_empty() {
            kept.typed.lost = Some(sent.body.clone());
        }
        // The refusal says that the branch moved, so the form drawn with it is of the new head.
        if reason == HEAD_MOVED {
            kept.typed.head.clear();
        }
        if let Some(text) = worded(reason, !sent.draft_ids.is_empty()) {
            tracing::warn!("Reviewing merge request {mr} refused: {reason}");
            return again.render(kept, None, Banner::err(text), StatusCode::CONFLICT).await;
        }
    }
    again.refused(error, "Reviewing", kept, None).await
}

async fn add(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path((id, mr)): Path<(String, String)>,
    Form(pairs): Form<Vec<(String, String)>>,
) -> Response {
    let sent = Sent::of(pairs);
    if let Some(refusal) = checked(&portal, &session, sent.csrf.as_deref(), &id, "add to review").await {
        return refusal;
    }
    let line = match sent.line.as_str() {
        "" => Ok(0),
        line => line.parse::<i64>(),
    };
    let Ok(line) = line else {
        return StatusCode::UNPROCESSABLE_ENTITY.into_response();
    };
    let new = NewComment {
        body: &sent.body,
        file: &sent.file,
        line,
        side: &sent.side,
        revision: &sent.revision,
        thread_root: &sent.thread_root,
    };
    let token = token(&session).await;
    let answer = portal.gateway.review(&token).save_draft(&mr, "", &new).await;
    let again = Again {
        portal: &portal,
        session: &session,
        id: &id,
        mr: &mr,
        sent: &sent,
    };
    let error = match answer {
        Ok(draft) => {
            let anchor = if sent.on_files() {
                format!("d-{}", draft.id)
            } else {
                String::new()
            };
            return again.redirect("added", &anchor);
        }
        Err(error) => error,
    };
    let target = sent.on_files().then(|| Target {
        file: sent.file.clone(),
        line,
        side: sent.side.clone(),
        body: sent.body.clone(),
    });
    let kept = Kept {
        reply_root: sent.thread_root.clone(),
        reply: sent.body.clone(),
        ..Kept::default()
    };
    if matches!(&error, OpError::Conflict(reason) if reason == NOT_OPEN) {
        tracing::warn!("Adding a comment to the review of merge request {mr} refused: it is not open");
        let banner = Banner::err("Not added: the merge request is no longer open.");
        return again.render(kept, target, banner, StatusCode::CONFLICT).await;
    }
    again.refused(error, "Adding the comment", kept, target).await
}

async fn edit(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path((id, mr)): Path<(String, String)>,
    Form(pairs): Form<Vec<(String, String)>>,
) -> Response {
    let mut sent = Sent::of(pairs);
    if let Some(refusal) = checked(&portal, &session, sent.csrf.as_deref(), &id, "edit a pending comment").await {
        return refusal;
    }
    // The popover names one box per draft; a card in place has one `body`.
    let text = match sent.edits.get(&sent.draft) {
        Some(text) => text.clone(),
        None => sent.body.clone(),
    };
    let new = NewComment {
        body: &text,
        ..NewComment::default()
    };
    let token = token(&session).await;
    let answer = portal.gateway.review(&token).save_draft(&mr, &sent.draft, &new).await;
    if answer.is_ok() {
        sent.edits.remove(&sent.draft);
    } else {
        sent.edits.insert(sent.draft.clone(), text.clone());
    }
    let again = Again {
        portal: &portal,
        session: &session,
        id: &id,
        mr: &mr,
        sent: &sent,
    };
    let mut kept = Kept {
        typed: sent.typed(),
        ..Kept::default()
    };
    let error = match answer {
        Ok(_) if sent.popover().is_empty() => return again.redirect("saved", &format!("d-{}", sent.draft)),
        Ok(_) => {
            let banner = Banner::info("Pending comment saved.");
            return again.render(kept, None, banner, StatusCode::OK).await;
        }
        Err(error) => error,
    };
    let worded = match &error {
        OpError::Conflict(reason) if reason == NOT_OPEN => Some("Not saved: the merge request is no longer open."),
        OpError::NotFound => Some(GONE),
        _ => None,
    };
    if let Some(banner) = worded {
        tracing::warn!("Saving a pending comment of merge request {mr} refused: {error}");
        kept.typed.lost = Some(text);
        return again
            .render(kept, None, Banner::err(banner), StatusCode::CONFLICT)
            .await;
    }
    again.refused(error, "Saving the pending comment", kept, None).await
}

async fn delete(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Path((id, mr)): Path<(String, String)>,
    Form(pairs): Form<Vec<(String, String)>>,
) -> Response {
    let mut sent = Sent::of(pairs);
    if let Some(refusal) = checked(&portal, &session, sent.csrf.as_deref(), &id, "delete a pending comment").await {
        return refusal;
    }
    let token = token(&session).await;
    let answer = portal.gateway.review(&token).delete_draft(&mr, &sent.draft).await;
    sent.edits.remove(&sent.draft);
    let again = Again {
        portal: &portal,
        session: &session,
        id: &id,
        mr: &mr,
        sent: &sent,
    };
    let kept = Kept {
        typed: sent.typed(),
        ..Kept::default()
    };
    let error = match answer {
        Ok(()) if sent.popover().is_empty() => return again.redirect("deleted", ""),
        Ok(()) => {
            let banner = Banner::info("Pending comment deleted.");
            return again.render(kept, None, banner, StatusCode::OK).await;
        }
        Err(error) => error,
    };
    if matches!(error, OpError::NotFound) {
        tracing::warn!("Deleting a pending comment of merge request {mr} refused: {error}");
        return again.render(kept, None, Banner::err(GONE), StatusCode::CONFLICT).await;
    }
    again.refused(error, "Deleting the pending comment", kept, None).await
}

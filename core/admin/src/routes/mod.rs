//! The control-plane portal routes. Each handler resolves a typed view model through the
//! engine and renders it through the templates in `crate::render`.

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::middleware;
use axum::response::Response;
use axum::routing::get;
use axum::{Form, Router};
use axum_extra::extract::CookieJar;
use controlplane::{ActionPoint, EntityRef, InvokeCall, InvokeOutcome, PrepareCall, Then};
use crate::engine::actions::{self, Chrome, Claim, Claimant, Flash, FlashTone, FormRow, Invoked, StoredSpec};
use crate::engine::forms;
use crate::engine::manifests::Snapshot;
use crate::engine::roles::{self, Operator};
use crate::engine::Engine;
use crate::render::{self, ActionResultView, FormFrame, FormInstance};
use crate::{see_other, AdminState};

mod handlers;
mod replies;
mod views;

pub(crate) use views::{action_item, panel_form_save, panel_tools, slot};

use handlers::{dashboard, entity, menu, modal_spec, page, panel, search_route};
use replies::{html, is_htmx, not_found, redirect, toast, toast_as};
use views::{action_url, in_tiles};

#[derive(Clone)]
pub(crate) struct Portal {
    pub(crate) st: Arc<AdminState>,
    pub(crate) engine: Arc<Engine>,
}

pub(crate) fn router(portal: Portal) -> Router {
    Router::new()
        .route("/admin", get(dashboard))
        .route("/admin/p/:module/:page", get(page))
        .route("/admin/e/:kind/:id", get(entity))
        .route("/admin/_panel/:module/:contribution", get(panel))
        .route("/admin/_menu/:kind/:id", get(menu))
        .route("/admin/_search", get(search_route))
        .route("/admin/_action/:module/:action", get(action_modal).post(action_submit))
        .layer(middleware::from_fn(crate::security_headers))
        .with_state(portal)
}

// ---------------------------------------------------------------------------
// Shared resolution
// ---------------------------------------------------------------------------

struct Ctx {
    csrf: String,
    operator: Operator,
}

async fn authorize(p: &Portal, jar: &CookieJar, is_post: bool) -> Result<Ctx, Box<Response>> {
    let authed = p.st.gate(jar, is_post).await?;
    let operator = roles::resolve(&p.st, &authed).await?;
    Ok(Ctx { csrf: authed.csrf, operator })
}

fn nav_key(module: &str, id: &str) -> String {
    format!("{module}/{id}")
}

fn panel_url(module: &str, contribution: &str) -> String {
    format!("/admin/_panel/{}/{}", render::encode(module), render::encode(contribution))
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

/// `GET /admin/_action/{module}/{action}?entity=kind:id&item=` (or `&items=` repeated, for a
/// `multi` action on selected rows) — the modal of a `Then::Form` or `Then::Confirm` action
/// over a freshly minted form instance that stores the item or the set; a `prepare` action's
/// spec comes from its provider for that item or set.
async fn action_modal(
    State(p): State<Portal>,
    jar: CookieJar,
    headers: HeaderMap,
    Path((module, action)): Path<(String, String)>,
    Query(query): Query<Vec<(String, String)>>,
) -> Response {
    let ctx = match authorize(&p, &jar, false).await {
        Ok(c) => c,
        Err(r) => return *r,
    };
    let snapshot = p.engine.snapshot();
    let Some(found) = actions::find(&snapshot, &module, &action) else {
        return not_found(&p, &format!("{module}/{action}"));
    };
    if let Err(refusal) = actions::admit(&ctx.operator, found.manifest, found.decl) {
        return toast(&p, StatusCode::FORBIDDEN, refusal.hint());
    }
    if let Then::Link(link) = &found.decl.then {
        return redirect(&headers, &render::link_url(link));
    }
    let declared = match &found.decl.then {
        _ if matches!(found.decl.point, ActionPoint::PanelForm(_)) => None,
        Then::Form(form) => Some(StoredSpec::Form { form: Box::new(form.clone()), chrome: Chrome::default() }),
        Then::Confirm(confirm) => Some(StoredSpec::Confirm(confirm.clone())),
        Then::Invoke | Then::Link(_) | Then::Copy => None,
    };
    let Some(declared) = declared else {
        return toast(&p, StatusCode::BAD_REQUEST, format!("{module}/{action} has no modal"));
    };
    let entity = match actions::first(&query, "entity") {
        None => None,
        Some(raw) => match actions::parse_entity(raw) {
            Some(e) => Some(e),
            None => return toast(&p, StatusCode::BAD_REQUEST, "entity must be kind:id".to_string()),
        },
    };
    let item = actions::first(&query, render::QUERY_ITEM);
    if item.is_some_and(|i| !actions::validate_item(i)) {
        return toast(&p, StatusCode::BAD_REQUEST, "item is empty, too long or has control characters".to_string());
    }
    let posted: Vec<&str> = query.iter().filter(|(k, _)| k == render::QUERY_ITEMS).map(|(_, v)| v.as_str()).collect();
    let items = if posted.is_empty() {
        Vec::new()
    } else {
        if !found.decl.multi {
            return toast(&p, StatusCode::BAD_REQUEST, format!("{module}/{action} does not run on selected rows"));
        }
        if let Some(error) = controlplane::multi_decl_error(found.decl) {
            return toast(&p, StatusCode::SERVICE_UNAVAILABLE, format!("This action cannot be opened: {error}"));
        }
        if item.is_some() {
            return toast(&p, StatusCode::BAD_REQUEST, "an item and selected rows were both given".to_string());
        }
        match actions::item_set(posted) {
            Ok(items) => items,
            Err(msg) => return toast(&p, StatusCode::BAD_REQUEST, msg),
        }
    };
    let mut spec = if found.decl.prepare {
        let req = PrepareCall {
            module: module.clone(),
            action: action.clone(),
            entity: entity.clone(),
            item: item.map(str::to_string),
            items: items.clone(),
            operator: ctx.operator.login.clone(),
        };
        let prepared = actions::prepare(found.face.as_ref(), req).await;
        match actions::prepared_spec(&found.decl.then, prepared) {
            Ok(spec) => spec,
            Err((status, msg)) => {
                tracing::warn!(module = %module, action = %action, %status, %msg, "admin: preparing a modal failed");
                return toast(&p, status, msg);
            }
        }
    } else {
        declared
    };
    if let StoredSpec::Form { form, .. } = &mut spec {
        if !form.modes.is_empty() {
            if !items.is_empty() {
                let msg = format!("This action cannot be opened: {module}/{action} prepared a form with modes for selected rows");
                return toast(&p, StatusCode::SERVICE_UNAVAILABLE, msg);
            }
            let errors = controlplane::form_mode_errors(found.manifest, &found.decl.point, form);
            if !errors.is_empty() {
                let msg = format!("This action cannot be opened: {}", errors.join("; "));
                return toast(&p, StatusCode::SERVICE_UNAVAILABLE, msg);
            }
            if let Err(refusal) = actions::admit_modes(&ctx.operator, found.manifest, form) {
                return toast(&p, StatusCode::FORBIDDEN, refusal.hint());
            }
        }
    }
    let Some(shown) = modal_spec(&spec) else {
        return toast(&p, StatusCode::BAD_REQUEST, format!("{module}/{action} has no modal"));
    };
    let mint = forms::Mint {
        login: &ctx.operator.login,
        module: &module,
        action: &action,
        contribution: None,
        entity: entity.as_ref(),
        item,
        items: &items,
        spec: &spec,
    };
    let form_id = match forms::mint(&p.st.pool, &action, &mint).await {
        Ok(id) => id,
        Err(err) => {
            tracing::error!(%err, module = %module, action = %action, "admin forms: minting a modal form failed");
            return toast(&p, StatusCode::SERVICE_UNAVAILABLE, "Form unavailable".to_string());
        }
    };
    let post_url = action_url(&module, &action);
    let view = render::modal(found.decl, shown, post_url, ctx.csrf, form_id, None, &BTreeMap::new());
    html(StatusCode::OK, render::fragment(&p.st.env, "modal.html", "modal", &view))
}

/// The answer to a click or submit that a claim already holds or completed: never an error.
const REPEATED: &str = "Already submitted — this action is being processed or has completed";

/// One POST to `/admin/_action/{module}/{action}` after CSRF and action lookup.
struct Submit<'a> {
    p: &'a Portal,
    headers: &'a HeaderMap,
    snapshot: &'a Snapshot,
    found: &'a actions::Found<'a>,
    operator: &'a Operator,
    csrf: &'a str,
    who: Claimant,
    body: &'a [(String, String)],
}

/// `POST /admin/_action/{module}/{action}`: CSRF → action lookup → a form instance
/// (`_form`) or a token-less click claim → checks → invoke → settle → `admin.action` →
/// outcome mapping (Ok and NoOp are a 303 PRG carrying the flash token).
async fn action_submit(
    State(p): State<Portal>,
    jar: CookieJar,
    headers: HeaderMap,
    Path((module, action)): Path<(String, String)>,
    Form(body): Form<Vec<(String, String)>>,
) -> Response {
    let authed = match p.st.gate(&jar, true).await {
        Ok(a) => a,
        Err(r) => return *r,
    };
    if p.st.check_csrf(&authed, &body).is_some() {
        return toast(&p, StatusCode::FORBIDDEN, "invalid csrf token".to_string());
    }
    let operator = match roles::resolve(&p.st, &authed).await {
        Ok(o) => o,
        Err(r) => return *r,
    };
    let snapshot = p.engine.snapshot();
    let Some(found) = actions::find(&snapshot, &module, &action) else {
        return not_found(&p, &format!("{module}/{action}"));
    };
    if !found.decl.then.invokes() {
        return toast(&p, StatusCode::BAD_REQUEST, format!("{module}/{action}: a link or copy action has no invoke"));
    }
    let who = Claimant { login: operator.login.clone(), module: module.clone(), action: action.clone() };
    let s = Submit {
        p: &p,
        headers: &headers,
        snapshot: &snapshot,
        found: &found,
        operator: &operator,
        csrf: &authed.csrf,
        who,
        body: &body,
    };
    match actions::first(&body, actions::FIELD_FORM) {
        Some(form_id) => submit_form(&s, form_id).await,
        None => submit_click(&s).await,
    }
}

fn store_unavailable(p: &Portal, err: anyhow::Error) -> Response {
    tracing::error!(%err, "admin forms: store unavailable");
    toast(p, StatusCode::SERVICE_UNAVAILABLE, "Form store unavailable; try again".to_string())
}

/// The repeated-click answer: the neutral toast to htmx, else a bare 303 with no flash.
fn repeated(s: &Submit<'_>, entity: Option<&EntityRef>) -> Response {
    if is_htmx(s.headers) {
        return toast_as(s.p, StatusCode::OK, REPEATED.to_string(), "info");
    }
    see_other(&actions::ok_target(None, s.body, entity))
}

/// Claims the form instance `id`; a claim that returns no row is classified once, and a
/// `Retry` claims exactly once more.
async fn take_form(s: &Submit<'_>, id: &str) -> Result<FormRow, Box<Response>> {
    let pool = &s.p.st.pool;
    match forms::claim_form(pool, id, &s.who).await {
        Ok(Some(row)) => return Ok(row),
        Ok(None) => {}
        Err(err) => return Err(Box::new(store_unavailable(s.p, err))),
    }
    let (row, now) = forms::lookup(pool, id).await.map_err(|err| Box::new(store_unavailable(s.p, err)))?;
    let entity = row.as_ref().and_then(|r| r.entity.as_ref());
    match actions::classify_form(row.as_ref(), &s.who, now) {
        Claim::Reject => {
            Err(Box::new(toast(s.p, StatusCode::BAD_REQUEST, "This form is no longer valid; reopen it".to_string())))
        }
        Claim::Repeated => Err(Box::new(repeated(s, entity))),
        Claim::Retry => match forms::claim_form(pool, id, &s.who).await {
            Ok(Some(row)) => Ok(row),
            Ok(None) => Err(Box::new(repeated(s, entity))),
            Err(err) => Err(Box::new(store_unavailable(s.p, err))),
        },
    }
}

/// Upserts and claims the click row `id`; a claim that returns no row is classified once,
/// and a `Retry` upserts and claims exactly once more.
async fn take_click(
    s: &Submit<'_>,
    id: &str,
    entity: Option<&EntityRef>,
    item: Option<&str>,
) -> Result<FormRow, Box<Response>> {
    let pool = &s.p.st.pool;
    let attempt = || async {
        forms::upsert_click(pool, id, &s.who, entity, item).await?;
        forms::claim_click(pool, id, &s.who).await
    };
    match attempt().await {
        Ok(Some(row)) => return Ok(row),
        Ok(None) => {}
        Err(err) => return Err(Box::new(store_unavailable(s.p, err))),
    }
    let (row, now) = forms::lookup(pool, id).await.map_err(|err| Box::new(store_unavailable(s.p, err)))?;
    match actions::classify_click(row.as_ref(), &s.who, now) {
        Claim::Reject => {
            Err(Box::new(toast(s.p, StatusCode::BAD_REQUEST, "This click does not match its action".to_string())))
        }
        Claim::Repeated => Err(Box::new(repeated(s, entity))),
        Claim::Retry => match attempt().await {
            Ok(Some(row)) => Ok(row),
            Ok(None) => Err(Box::new(repeated(s, entity))),
            Err(err) => Err(Box::new(store_unavailable(s.p, err))),
        },
    }
}

/// The form path: claim → allowed keys → the action (the picked mode's, for a form with
/// modes) → `admit` → decode → invoke with a call built only from the row and that action. Every pre-invoke rejection first releases the claim.
async fn submit_form(s: &Submit<'_>, form_id: &str) -> Response {
    let row = match take_form(s, form_id).await {
        Ok(row) => row,
        Err(resp) => return *resp,
    };
    let pool = &s.p.st.pool;
    if let Err(msg) = actions::check_form_keys(&row.spec, s.body) {
        forms::settle(pool, &row, false).await;
        return toast(s.p, StatusCode::BAD_REQUEST, msg);
    }
    // A form with modes runs the action of the mode its body names among the modes the row
    // holds, never an action the body names; without modes, the action the row was minted for.
    let decl = match actions::posted_mode(&row.spec, s.body) {
        Ok(None) => Ok(s.found.decl),
        Ok(Some(mode)) => actions::mode_decl(s.found.manifest, &s.found.decl.point, mode),
        Err(msg) => Err(msg),
    };
    let decl = match decl {
        Ok(decl) => decl,
        Err(msg) => {
            forms::settle(pool, &row, false).await;
            return toast(s.p, StatusCode::BAD_REQUEST, msg);
        }
    };
    if let Err(refusal) = actions::admit(s.operator, s.found.manifest, decl) {
        forms::settle(pool, &row, false).await;
        return toast(s.p, StatusCode::FORBIDDEN, refusal.hint());
    }
    if !row.items.is_empty() && (!decl.multi || controlplane::multi_decl_error(decl).is_some()) {
        forms::settle(pool, &row, false).await;
        return toast(s.p, StatusCode::BAD_REQUEST, format!("{}/{} does not run on selected rows", row.module, decl.id));
    }
    let submission = match actions::build_submission(&row.spec, s.body) {
        Ok(submission) => submission,
        Err(errors) => {
            forms::settle(pool, &row, false).await;
            return reshow(s, &row, &errors, None, StatusCode::UNPROCESSABLE_ENTITY);
        }
    };
    let req = InvokeCall {
        module: row.module.clone(),
        action: decl.id.clone(),
        entity: row.entity.clone(),
        input: submission.input,
        expected_revision: submission.expected_revision,
        reason: submission.reason,
        operator: s.operator.login.clone(),
        item: row.item.clone(),
        items: row.items.clone(),
        request_id: Some(row.id.clone()),
    };
    let invoked = actions::invoke(s.found.face.as_ref(), req.clone()).await;
    forms::settle(pool, &row, actions::consumes(&invoked)).await;
    if let Some(resp) = audit(s, &req, &invoked).await {
        return resp;
    }
    answer(s, Some(&row), &req, invoked).await
}

/// The token-less path of a plain `Then::Invoke` button: no field input, deduplicated by
/// the operator's click claim on that button.
async fn submit_click(s: &Submit<'_>) -> Response {
    if let Err(msg) = actions::check_click_keys(s.body) {
        return toast(s.p, StatusCode::BAD_REQUEST, msg);
    }
    let entity = match actions::first(s.body, actions::FIELD_ENTITY) {
        None => None,
        Some(raw) => match actions::parse_entity(raw) {
            Some(e) => Some(e),
            None => return toast(s.p, StatusCode::BAD_REQUEST, format!("{} must be kind:id", actions::FIELD_ENTITY)),
        },
    };
    let decl = s.found.decl;
    let from_form = matches!(decl.point, ActionPoint::PanelForm(_)) || s.found.manifest.is_mode_action(&decl.id);
    if !matches!(decl.then, Then::Invoke) || from_form {
        let msg = format!("{}/{} must be submitted from its form", s.who.module, decl.id);
        return toast(s.p, StatusCode::BAD_REQUEST, msg);
    }
    let item = actions::first(s.body, actions::FIELD_ITEM);
    if item.is_some_and(|i| !actions::validate_item(i)) {
        return toast(s.p, StatusCode::BAD_REQUEST, "item is empty, too long or has control characters".to_string());
    }
    let id = actions::click_row_id(&s.who, entity.as_ref(), item);
    let row = match take_click(s, &id, entity.as_ref(), item).await {
        Ok(row) => row,
        Err(resp) => return *resp,
    };
    let pool = &s.p.st.pool;
    if let Err(refusal) = actions::admit(s.operator, s.found.manifest, decl) {
        forms::settle(pool, &row, false).await;
        return toast(s.p, StatusCode::FORBIDDEN, refusal.hint());
    }
    let req = InvokeCall {
        module: s.who.module.clone(),
        action: decl.id.clone(),
        entity,
        input: BTreeMap::new(),
        expected_revision: None,
        reason: None,
        operator: s.operator.login.clone(),
        item: item.map(str::to_string),
        items: Vec::new(),
        request_id: Some(actions::click_request_id(&row)),
    };
    let invoked = actions::invoke(s.found.face.as_ref(), req.clone()).await;
    forms::settle(pool, &row, actions::consumes(&invoked)).await;
    if let Some(resp) = audit(s, &req, &invoked).await {
        return resp;
    }
    answer(s, None, &req, invoked).await
}

/// Appends the attempt's `admin.action`. Only an applied action escalates a failed append
/// to a 500: any other answer would mask the outcome the operator must act on.
async fn audit(s: &Submit<'_>, req: &InvokeCall, invoked: &Invoked) -> Option<Response> {
    let Err(e) = actions::record(&s.p.st, s.operator, req, invoked).await else {
        return None;
    };
    if matches!(invoked, Invoked::Outcome(InvokeOutcome::Ok { .. })) {
        tracing::error!(err = %e, module = %req.module, action = %req.action, "admin.action append failed");
        let msg = "action applied but audit append failed".to_string();
        return Some(toast(s.p, StatusCode::INTERNAL_SERVER_ERROR, msg));
    }
    tracing::warn!(err = %e, module = %req.module, action = %req.action, "admin.action append failed");
    None
}

async fn flash_redirect(s: &Submit<'_>, target: String, flash: Flash) -> Response {
    if flash.message.is_empty() && flash.reveal.is_none() {
        return redirect(s.headers, &target);
    }
    match actions::stash_flash(&s.p.st.pool, &flash).await {
        Ok(token) => redirect(s.headers, &actions::with_flash(&target, &token)),
        // The provider already applied the action; the show-once value is lost
        // rather than ever served twice.
        Err(err) => {
            tracing::error!(%err, "admin flash: stash failed; redirecting without it");
            redirect(s.headers, &target)
        }
    }
}

const CONFLICT_BANNER: &str = "This changed since you opened it. Reload the page and try again.";

/// Maps a settled invoke to its answer; `row` is the form instance, `None` for a click,
/// whose 422 and 409 are toasts.
async fn answer(s: &Submit<'_>, row: Option<&FormRow>, req: &InvokeCall, invoked: Invoked) -> Response {
    let status = actions::http_status(&invoked);
    let conflict = |banner: String| match row {
        Some(row) => reshow_locked(s, row, banner, status),
        None => toast(s.p, status, "This changed since you opened it — reload".to_string()),
    };
    match invoked {
        Invoked::Outcome(InvokeOutcome::Ok { message, reveal, redirect: link }) => {
            let target = actions::ok_target(link.as_ref(), s.body, req.entity.as_ref());
            flash_redirect(s, target, Flash { message, reveal: reveal.map(|r| *r), tone: FlashTone::Success }).await
        }
        Invoked::Outcome(InvokeOutcome::NoOp { message }) => {
            let target = actions::ok_target(None, s.body, req.entity.as_ref());
            flash_redirect(s, target, Flash { message, reveal: None, tone: FlashTone::Info }).await
        }
        Invoked::Outcome(InvokeOutcome::FieldErrors(errors)) => match row {
            Some(row) => reshow(s, row, &errors, None, status),
            None => {
                let joined: Vec<String> = errors.iter().map(|(k, v)| format!("{k}: {v}")).collect();
                toast(s.p, status, joined.join("; "))
            }
        },
        Invoked::Outcome(InvokeOutcome::Conflict { current_revision }) => conflict(format!(
            "This changed since you opened it (now revision {current_revision}). Reload the page and try again."
        )),
        Invoked::Failed(error) if error.status == opsapi::Status::Conflict => conflict(CONFLICT_BANNER.to_string()),
        Invoked::Failed(error) => toast(s.p, status, error.to_string()),
        Invoked::TimedOut => toast(
            s.p,
            status,
            format!("no answer within {}ms; the outcome is unknown", actions::INVOKE_DEADLINE.as_millis()),
        ),
    }
}

fn reshow_locked(s: &Submit<'_>, row: &FormRow, banner: String, status: StatusCode) -> Response {
    render_instance(s, row, &BTreeMap::new(), Some(banner), true, status)
}

fn reshow(
    s: &Submit<'_>,
    row: &FormRow,
    errors: &BTreeMap<String, String>,
    banner: Option<String>,
    status: StatusCode,
) -> Response {
    render_instance(s, row, errors, banner, false, status)
}

/// The form instance `row` shown again from its stored spec with the posted body and the
/// SAME `_form`: in its panel when it is a panel form, else in its modal.
fn render_instance(
    s: &Submit<'_>,
    row: &FormRow,
    errors: &BTreeMap<String, String>,
    banner: Option<String>,
    locked: bool,
    status: StatusCode,
) -> Response {
    let post_url = action_url(&row.module, &row.action);
    if let (Some(contribution), StoredSpec::Form { form: spec, chrome }) = (&row.contribution, &row.spec) {
        let Some((manifest, decl)) = s
            .snapshot
            .route(&row.module)
            .and_then(|(m, _)| m.contributions.iter().find(|c| &c.id == contribution).map(|c| (m, c)))
        else {
            return not_found(s.p, &format!("{}/{contribution}", row.module));
        };
        let path = panel_url(&row.module, contribution);
        let query: Vec<(String, String)> =
            row.entity.iter().map(|e| ("entity".to_string(), render::entity_param(e))).collect();
        let tools = panel_tools(s.operator, s.csrf, &row.module, manifest, contribution);
        let frame = FormFrame {
            module: &row.module,
            decl,
            mode: render::mode_of(&decl.point, in_tiles(manifest, decl)),
            path: &path,
            query: &query,
            entity: row.entity.as_ref(),
            actions: &tools,
            csrf: s.csrf,
        };
        let instance = FormInstance { post_url, form_id: row.id.clone(), posted: Some(s.body), errors, banner, locked };
        let rendered = render::panel_form_result(&frame, spec, chrome, instance);
        return html(status, render::fragment(&s.p.st.env, "primitives.html", "panel_fragment", &rendered));
    }
    let Some(shown) = modal_spec(&row.spec) else {
        return toast(s.p, status, "This action has no form to show again".to_string());
    };
    let instance = FormInstance { post_url, form_id: row.id.clone(), posted: Some(s.body), errors, banner, locked };
    render_result(s.p, status, &render::modal_rerender(s.found.decl, shown, s.csrf.to_string(), instance))
}

fn render_result(p: &Portal, status: StatusCode, view: &ActionResultView) -> Response {
    html(status, render::fragment(&p.st.env, "modal.html", "result", view))
}

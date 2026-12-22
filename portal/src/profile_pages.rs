//! The profile and devices page, `GET /profile`: identity & editable display preferences (`accounts.me`,
//! `accounts.updateProfile`), signed-in browser/CLI sessions (`accounts.listSessions`, `accounts.revokeSession`),
//! and Personal Access Tokens (`accounts.listPats`, `accounts.createPat`, `accounts.revokePat`).

use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Extension, Form, Router};
use serde::{Deserialize, Serialize};

use crate::browse_pages::{failed, now_ms, page, signed_in};
use crate::gateway::accounts::{CreatedPat, MeView, PatSummary, SessionSummary};
use crate::gateway::OpError;
use crate::history_pages::READS_TIME;
use crate::lore::browse::BrowseError;
use crate::manage_pages::{csrf_ok, Banner};
use crate::merge_request_pages::token;
use crate::pages::{ago, rfc3339_ms};
use crate::pages_history::{date, DAY_MS};
use crate::read_budget;
use crate::session::{ProfileCache, Session};
use crate::views::{initials, User};
use crate::Portal;

const KEY_POLICY_FORBIDS: &str = "api key policy forbids this operation";
const RESOURCE_PREFIX: &str = "urc-";
const DEFAULT_PAT_DAYS: u32 = 90;

pub(crate) fn routes() -> Router<Arc<Portal>> {
    Router::new()
        .route("/profile", get(profile_page).post(update_profile))
        .route("/profile/sessions/revoke", post(revoke_session))
        .route("/profile/pats", post(create_pat))
        .route("/profile/pats/revoke", post(revoke_pat))
}

#[derive(Serialize)]
struct ProfilePage {
    title: &'static str,
    user: Option<User>,
    nav: &'static str,
    account_url: Option<String>,
    initials: String,
    display_label: String,
    handle: String,
    user_id: String,
    me_stale: bool,
    banners: Vec<Banner>,
    profile_form: ProfileFormState,
    sessions: Option<Vec<SessionRow>>,
    pats: Option<Vec<PatRow>>,
    repo_options: Vec<RepoOption>,
    pat_form: PatFormState,
    create_open: bool,
    created_pat: Option<CreatedPatView>,
}

#[derive(Default, Serialize)]
struct ProfileFormState {
    profile_name: String,
    show_profile_name: bool,
}

#[derive(Serialize)]
struct PatFormState {
    name: String,
    resource: String,
    access: String,
    expires_in_days: u32,
    report: bool,
    /// "Report build statuses" was chosen without one repository: nothing was created.
    report_refused: bool,
}

impl Default for PatFormState {
    fn default() -> Self {
        Self {
            name: String::new(),
            resource: "all".to_string(),
            access: "read".to_string(),
            expires_in_days: DEFAULT_PAT_DAYS,
            report: false,
            report_refused: false,
        }
    }
}

#[derive(Serialize)]
struct RepoOption {
    id: String,
    name: String,
}

#[derive(Serialize)]
struct SessionRow {
    id: String,
    device: String,
    detail: String,
    kind: String,
    last_used: String,
    this_browser: bool,
}

#[derive(Serialize)]
struct PatRow {
    id: String,
    name: String,
    prefix: String,
    access: String,
    scope_repo: Option<String>,
    report: bool,
    expires: String,
    expiring_soon: bool,
    last_used: String,
}

#[derive(Serialize)]
struct CreatedPatView {
    name: String,
    token: String,
    prefix: String,
    access: String,
    scope_repo: Option<String>,
    report: bool,
    expires: String,
}

#[derive(Default)]
struct RenderOpts {
    banner: Option<Banner>,
    status: Option<StatusCode>,
    profile_form: Option<ProfileFormState>,
    pat_form: Option<PatFormState>,
    create_open: bool,
    created_pat: Option<CreatedPat>,
}

fn session_kind_label(grant_kind: &str) -> String {
    match grant_kind {
        "authorization_code" => "Portal".to_string(),
        "device_code" => "CLI".to_string(),
        "password" => "Password".to_string(),
        "federated" => "Federated".to_string(),
        "guest" => "Guest".to_string(),
        "agent" => "Agent".to_string(),
        other => other.to_string(),
    }
}

fn session_row(s: SessionSummary, current_sid: Option<&str>, now: u64) -> SessionRow {
    let device = s
        .user_agent
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| {
            if s.client_name.is_empty() {
                s.client_id.clone()
            } else {
                s.client_name.clone()
            }
        });
    let created = rfc3339_ms(&s.created_at)
        .map(|ms| ago(ms, now))
        .unwrap_or_else(|| s.created_at.clone());
    let mut parts = Vec::new();
    if !s.client_name.is_empty() && s.client_name != device {
        parts.push(s.client_name);
    }
    if let Some(ip) = s.ip.as_deref().map(str::trim).filter(|v| !v.is_empty()) {
        parts.push(ip.to_string());
    }
    parts.push(format!("signed in {created}"));
    let last_used = rfc3339_ms(&s.last_used_at)
        .map(|ms| ago(ms, now))
        .unwrap_or_else(|| s.last_used_at);
    let this_browser = current_sid.is_some_and(|sid| sid == s.id);
    SessionRow {
        id: s.id,
        device,
        detail: parts.join(" · "),
        kind: session_kind_label(&s.grant_kind),
        last_used,
        this_browser,
    }
}

fn scope_repo_label(resource: Option<&str>, repo_names: &HashMap<String, String>) -> Option<String> {
    let raw = resource?.trim();
    if raw.is_empty() {
        return None;
    }
    let id = raw.strip_prefix(RESOURCE_PREFIX).unwrap_or(raw);
    Some(repo_names.get(id).cloned().unwrap_or_else(|| raw.to_string()))
}

fn format_expiry(expires_at: &str, now: u64, with_date: bool) -> (String, bool) {
    let Some(exp_ms) = rfc3339_ms(expires_at) else {
        return (expires_at.to_string(), false);
    };
    if exp_ms <= now {
        return ("expired".to_string(), true);
    }
    let days = (exp_ms - now) / DAY_MS;
    let rel = if days == 0 {
        "today".to_string()
    } else {
        format!("in {days} d")
    };
    let text = if with_date {
        format!("{} · {rel}", date(exp_ms))
    } else {
        rel
    };
    (text, days <= 7)
}

fn pat_row(p: PatSummary, repo_names: &HashMap<String, String>, now: u64) -> PatRow {
    let scope_repo = scope_repo_label(p.resource.as_deref(), repo_names);
    let (expires, expiring_soon) = format_expiry(&p.expires_at, now, false);
    let last_used = p
        .last_used_at
        .as_deref()
        .map(|ts| rfc3339_ms(ts).map(|ms| ago(ms, now)).unwrap_or_else(|| ts.to_string()))
        .unwrap_or_else(|| "Never".to_string());
    PatRow {
        id: p.id,
        name: p.name,
        prefix: p.prefix,
        access: p.access,
        scope_repo,
        report: p.report,
        expires,
        expiring_soon,
        last_used,
    }
}

fn created_pat_view(created: CreatedPat, repo_names: &HashMap<String, String>, now: u64) -> CreatedPatView {
    let s = created.summary;
    let scope_repo = scope_repo_label(s.resource.as_deref(), repo_names);
    let (expires, _) = format_expiry(&s.expires_at, now, true);
    CreatedPatView {
        name: s.name,
        token: created.token,
        prefix: s.prefix,
        access: s.access,
        scope_repo,
        report: s.report,
        expires,
    }
}

fn account_url(portal: &Portal) -> Option<String> {
    let raw = portal.config.issuer.as_str().trim_end_matches('/');
    (!raw.is_empty()).then(|| raw.to_string())
}

fn refusal(error: &OpError, doing: &str) -> Option<(StatusCode, Banner)> {
    Some(match error {
        OpError::Forbidden(reason) => {
            let msg = if reason == KEY_POLICY_FORBIDS {
                "Refused by the API-key policy: the key this portal uses lacks permission. Rerun the installer to refresh it, then try again."
                    .to_string()
            } else {
                format!("{doing} was refused: {reason}")
            };
            (StatusCode::FORBIDDEN, Banner::err(msg))
        }
        OpError::Invalid(reason) => (
            StatusCode::BAD_REQUEST,
            Banner::err(format!("{doing} was refused: {reason}")),
        ),
        OpError::Conflict(reason) => (
            StatusCode::CONFLICT,
            Banner::err(format!("{doing} was refused: {reason}")),
        ),
        OpError::NotFound => (StatusCode::NOT_FOUND, Banner::err(format!("{doing}: not found."))),
        OpError::Unavailable(_) => (
            StatusCode::SERVICE_UNAVAILABLE,
            Banner::err(format!("{doing} is unavailable right now. Try again later.")),
        ),
        OpError::Unauthorized | OpError::Failed(_) => return None,
    })
}

async fn render(portal: &Portal, session: &Session, opts: RenderOpts) -> Response {
    let bearer = token(session).await;
    let client = portal.gateway.profile(&bearer);
    let deadline = tokio::time::Instant::now() + READS_TIME;
    let (me, sessions, pats, repos, mut user) = tokio::join!(
        read_budget::by(deadline, "your profile", client.me()),
        read_budget::by(deadline, "your signed-in sessions", client.list_sessions()),
        read_budget::by(deadline, "your personal access tokens", client.list_pats()),
        read_budget::by(deadline, "your repositories", portal.gateway.repositories(&bearer)),
        signed_in(portal, Some(session)),
    );

    let me_stale = me.is_none();
    let (handle, user_id, cache) = match me {
        Some(MeView {
            user_id,
            handle,
            profile_name,
            show_profile_name,
            ..
        }) => {
            let cache = ProfileCache {
                profile_name,
                show_profile_name,
            };
            session.set_profile_cache(Some(cache.clone()));
            user = user.map(|u| u.with_profile_name(session.profile_name()));
            (handle, user_id, Some(cache))
        }
        None => (session.handle.clone(), session.user_id.clone(), session.profile_cache()),
    };

    let cached_name = cache
        .as_ref()
        .and_then(|c| c.profile_name.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let display_label = cached_name.clone().unwrap_or_else(|| handle.clone());
    let profile_form = opts.profile_form.unwrap_or_else(|| ProfileFormState {
        profile_name: cached_name.unwrap_or_default(),
        show_profile_name: cache.as_ref().is_some_and(|c| c.show_profile_name),
    });

    let mut repo_names = HashMap::new();
    let mut repo_options = Vec::new();
    if let Some(listing) = repos {
        for r in listing.entries {
            let hex = r.id.hex();
            repo_names.insert(hex.clone(), r.name.clone());
            repo_options.push(RepoOption { id: hex, name: r.name });
        }
    }

    let now = now_ms();
    let current_sid = session.sid.as_deref();
    let sessions = sessions.map(|rows| rows.into_iter().map(|s| session_row(s, current_sid, now)).collect());
    let pats = pats.map(|rows| rows.into_iter().map(|p| pat_row(p, &repo_names, now)).collect());
    let created_pat = opts.created_pat.map(|c| created_pat_view(c, &repo_names, now));

    let model = ProfilePage {
        title: "Profile and devices",
        user,
        nav: "profile",
        account_url: account_url(portal),
        initials: initials(&handle),
        display_label,
        handle,
        user_id,
        me_stale,
        banners: opts.banner.into_iter().collect(),
        profile_form,
        sessions,
        pats,
        repo_options,
        pat_form: opts.pat_form.unwrap_or_default(),
        create_open: opts.create_open,
        created_pat,
    };

    let mut response = page(portal, "profile.html", &model);
    if let Some(status) = opts.status.filter(|_| response.status() == StatusCode::OK) {
        *response.status_mut() = status;
    }
    response
}

async fn profile_page(State(portal): State<Arc<Portal>>, Extension(session): Extension<Arc<Session>>) -> Response {
    render(&portal, &session, RenderOpts::default()).await
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct UpdateProfileForm {
    csrf: Option<String>,
    profile_name: String,
    show_as: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct RevokeSessionForm {
    csrf: Option<String>,
    family_id: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct CreatePatForm {
    csrf: Option<String>,
    name: String,
    resource: String,
    access: String,
    expires_in_days: Option<u32>,
    /// The checkbox, present when checked.
    report: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct RevokePatForm {
    csrf: Option<String>,
    pat_id: String,
}

fn csrf_refused(session: &Session, csrf: Option<&str>, doing: &str) -> Option<Response> {
    if csrf_ok(session, csrf) {
        return None;
    }
    tracing::warn!("{doing} refused: the form does not carry the session's CSRF token");
    Some(StatusCode::FORBIDDEN.into_response())
}

async fn update_profile(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Form(form): Form<UpdateProfileForm>,
) -> Response {
    if let Some(refused) = csrf_refused(&session, form.csrf.as_deref(), "updating your profile") {
        return refused;
    }
    let trimmed = form.profile_name.trim();
    let profile_name = (!trimmed.is_empty()).then_some(trimmed);
    let show_profile_name = matches!(form.show_as.as_deref(), Some("profile" | "display_name" | "true"));
    let bearer = token(&session).await;
    match portal
        .gateway
        .profile(&bearer)
        .update_profile(profile_name, show_profile_name)
        .await
    {
        Ok(me) => {
            session.set_profile_cache(Some(ProfileCache {
                profile_name: me.profile_name,
                show_profile_name: me.show_profile_name,
            }));
            Redirect::to("/profile").into_response()
        }
        Err(error) => {
            let doing = "Updating your profile";
            let Some((status, banner)) = refusal(&error, doing) else {
                return failed(&portal, Some(&session), &BrowseError::from(error)).await;
            };
            tracing::warn!("{doing} for {} refused: {error}", session.user_id);
            render(
                &portal,
                &session,
                RenderOpts {
                    banner: Some(banner),
                    status: Some(status),
                    profile_form: Some(ProfileFormState {
                        profile_name: form.profile_name,
                        show_profile_name,
                    }),
                    ..RenderOpts::default()
                },
            )
            .await
        }
    }
}

async fn revoke_session(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Form(form): Form<RevokeSessionForm>,
) -> Response {
    if let Some(refused) = csrf_refused(&session, form.csrf.as_deref(), "revoking the session") {
        return refused;
    }
    let bearer = token(&session).await;
    match portal
        .gateway
        .profile(&bearer)
        .revoke_session(form.family_id.trim())
        .await
    {
        Ok(res) => {
            let _ = res.revoked;
            Redirect::to("/profile").into_response()
        }
        Err(error) => {
            let doing = "Revoking the session";
            let Some((status, banner)) = refusal(&error, doing) else {
                return failed(&portal, Some(&session), &BrowseError::from(error)).await;
            };
            tracing::warn!("{doing} for {} refused: {error}", session.user_id);
            render(
                &portal,
                &session,
                RenderOpts {
                    banner: Some(banner),
                    status: Some(status),
                    ..RenderOpts::default()
                },
            )
            .await
        }
    }
}

async fn create_pat(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Form(form): Form<CreatePatForm>,
) -> Response {
    if let Some(refused) = csrf_refused(&session, form.csrf.as_deref(), "creating a personal access token") {
        return refused;
    }
    let raw_resource = form.resource.trim();
    let resource = if raw_resource.is_empty() || raw_resource == "all" {
        None
    } else if raw_resource.starts_with(RESOURCE_PREFIX) {
        Some(raw_resource.to_string())
    } else {
        Some(format!("{RESOURCE_PREFIX}{raw_resource}"))
    };
    let access = if form.access.trim() == "write" { "write" } else { "read" };
    let expires_in_days = form.expires_in_days.unwrap_or(DEFAULT_PAT_DAYS);
    let report = form.report.is_some();
    if report && resource.is_none() {
        tracing::warn!(
            "creating a personal access token for {} refused: reporting needs one repository",
            session.user_id
        );
        let kept = PatFormState {
            name: form.name,
            resource: form.resource,
            access: access.to_string(),
            expires_in_days,
            report,
            report_refused: true,
        };
        let opts = RenderOpts {
            status: Some(StatusCode::BAD_REQUEST),
            pat_form: Some(kept),
            create_open: true,
            ..RenderOpts::default()
        };
        return render(&portal, &session, opts).await;
    }
    let bearer = token(&session).await;
    match portal
        .gateway
        .profile(&bearer)
        .create_pat(form.name.trim(), access, resource.as_deref(), expires_in_days, report)
        .await
    {
        Ok(created) => {
            render(
                &portal,
                &session,
                RenderOpts {
                    status: Some(StatusCode::OK),
                    created_pat: Some(created),
                    ..RenderOpts::default()
                },
            )
            .await
        }
        Err(error) => {
            let doing = "Creating a personal access token";
            let Some((status, banner)) = refusal(&error, doing) else {
                return failed(&portal, Some(&session), &BrowseError::from(error)).await;
            };
            tracing::warn!("{doing} for {} refused: {error}", session.user_id);
            render(
                &portal,
                &session,
                RenderOpts {
                    banner: Some(banner),
                    status: Some(status),
                    pat_form: Some(PatFormState {
                        name: form.name,
                        resource: form.resource,
                        access: access.to_string(),
                        expires_in_days,
                        report,
                        report_refused: false,
                    }),
                    create_open: true,
                    ..RenderOpts::default()
                },
            )
            .await
        }
    }
}

async fn revoke_pat(
    State(portal): State<Arc<Portal>>,
    Extension(session): Extension<Arc<Session>>,
    Form(form): Form<RevokePatForm>,
) -> Response {
    if let Some(refused) = csrf_refused(&session, form.csrf.as_deref(), "revoking the personal access token") {
        return refused;
    }
    let bearer = token(&session).await;
    match portal.gateway.profile(&bearer).revoke_pat(form.pat_id.trim()).await {
        Ok(res) => {
            let _ = res.revoked;
            Redirect::to("/profile").into_response()
        }
        Err(error) => {
            let doing = "Revoking the personal access token";
            let Some((status, banner)) = refusal(&error, doing) else {
                return failed(&portal, Some(&session), &BrowseError::from(error)).await;
            };
            tracing::warn!("{doing} for {} refused: {error}", session.user_id);
            render(
                &portal,
                &session,
                RenderOpts {
                    banner: Some(banner),
                    status: Some(status),
                    ..RenderOpts::default()
                },
            )
            .await
        }
    }
}

#[cfg(test)]
#[path = "profile_pages_tests.rs"]
mod tests;

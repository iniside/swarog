//! The control-plane portal routes. Each handler resolves a typed view model through the
//! engine and renders it through the templates in `crate::render`.

use std::sync::Arc;

use axum::middleware;
use axum::response::Response;
use axum::routing::get;
use axum::Router;
use axum_extra::extract::CookieJar;

use crate::engine::roles::{self, Operator};
use crate::engine::Engine;
use crate::render;
use crate::AdminState;

mod actions;
mod handlers;
mod replies;
mod views;

pub(crate) use views::{action_item, panel_form_save, panel_tools, slot};

use actions::{action_modal, action_submit};
use handlers::{dashboard, entity, menu, page, panel, search_route};

#[derive(Clone)]
pub(crate) struct Portal {
    pub(crate) st: Arc<AdminState>,
    pub(crate) engine: Arc<Engine>,
}

pub(crate) fn router(portal: Portal) -> Router {
    Router::new()
        .route("/admin", get(dashboard))
        .route("/admin/p/{module}/{page}", get(page))
        .route("/admin/e/{kind}/{id}", get(entity))
        .route("/admin/_panel/{module}/{contribution}", get(panel))
        .route("/admin/_menu/{kind}/{id}", get(menu))
        .route("/admin/_search", get(search_route))
        .route(
            "/admin/_action/{module}/{action}",
            get(action_modal).post(action_submit),
        )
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
    Ok(Ctx {
        csrf: authed.csrf,
        operator,
    })
}

fn nav_key(module: &str, id: &str) -> String {
    format!("{module}/{id}")
}

fn panel_url(module: &str, contribution: &str) -> String {
    format!(
        "/admin/_panel/{}/{}",
        render::encode(module),
        render::encode(contribution)
    )
}

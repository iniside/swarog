//! `shop` — a UI-ONLY demo module that serves the built storefront app. When the composition
//! root names a build directory, the module serves it at `/kovan/`, same origin as the gateway
//! ops the app calls, with its browser API key at `/kovan/config.json`; otherwise it mounts
//! nothing. The module itself holds no state, no `Requires`, no schema, no events.
//! Monolith-only like `webui`: registered in `cmd/server`'s own `main`, no `cmd/shop-svc`.

use std::path::PathBuf;

use axum::http::{header, HeaderValue};
use axum::middleware::map_response;
use axum::response::{Redirect, Response};
use axum::routing::get;
use axum::{Json, Router};
use lifecycle::{Context, Module};
use tower_http::services::ServeDir;

#[cfg(test)]
mod tests;

#[derive(Default)]
pub struct Shop {
    app_dir: Option<PathBuf>,
    app_api_key: Option<String>,
}

impl Shop {
    /// `app_dir` is the built storefront app (`SHOP_APP_DIR`): without it `/kovan` does not
    /// exist and `app_api_key` is ignored. With it, `init` fails unless it is a directory and
    /// `app_api_key` (`SHOP_APP_API_KEY`, visible to the browser) is non-empty.
    pub fn new(app_dir: Option<PathBuf>, app_api_key: Option<String>) -> Self {
        Shop { app_dir, app_api_key }
    }
}

#[async_trait::async_trait]
impl Module for Shop {
    fn name(&self) -> &str {
        "shop"
    }

    fn init(&self, ctx: &Context) -> anyhow::Result<()> {
        if let Some(dir) = &self.app_dir {
            anyhow::ensure!(dir.is_dir(), "SHOP_APP_DIR {} is not a directory", dir.display());
            let Some(api_key) = self.app_api_key.as_deref().filter(|key| !key.is_empty()) else {
                anyhow::bail!("SHOP_APP_DIR is set, so SHOP_APP_API_KEY must be set too");
            };
            ctx.mount(app_router(dir.clone(), api_key.to_string()));
        }
        Ok(())
    }
}

/// The app holds a signed-in customer: it may not be framed, sniffed or named in a referrer.
/// `frame-ancestors` is the whole policy; a script policy would have to cover the 3D view.
async fn protect(mut response: Response) -> Response {
    let headers = response.headers_mut();
    for (name, value) in [
        (header::X_FRAME_OPTIONS, "DENY"),
        (header::CONTENT_SECURITY_POLICY, "frame-ancestors 'none'"),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (header::REFERRER_POLICY, "no-referrer"),
    ] {
        headers.insert(name, HeaderValue::from_static(value));
    }
    response
}

fn app_router(dir: PathBuf, api_key: String) -> Router {
    let config = serde_json::json!({ "api_key": api_key });
    Router::new()
        .route("/kovan", get(|| async { Redirect::temporary("/kovan/") }))
        .route("/kovan/config.json", get(move || async move { Json(config) }))
        // `ServeDir` sees the path below `/kovan/`, so its own directory redirect needs the prefix.
        .nest_service("/kovan/", ServeDir::new(dir).redirect_path_prefix("/kovan"))
        .layer(map_response(protect))
}

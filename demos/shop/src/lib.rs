//! `shop` — a UI-ONLY dev demo module: the buyer's storefront (catalog, product, cart,
//! checkout with a delivery address, my orders) as one embedded page at the EXACT path
//! `GET /shop`, next to `webui` at `/`. The page calls only gateway ops of `store` and
//! `shipping` plus the payment provider's hosted page. When the composition root names a
//! built storefront app, the module also serves it at `/kovan/`, same origin as those ops,
//! with its browser API key at `/kovan/config.json`. The module itself holds no state,
//! no `Requires`, no schema, no events. Monolith-only like `webui`: registered in
//! `cmd/server`'s own `main`, no `cmd/shop-svc`.

use std::path::PathBuf;

use axum::http::{header, HeaderValue};
use axum::middleware::map_response;
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::get;
use axum::{Json, Router};
use lifecycle::{Context, Module};
use tower_http::services::ServeDir;

#[cfg(test)]
mod tests;

const INDEX_HTML: &str = include_str!("index.html");

async fn index() -> impl IntoResponse {
    ([(header::CONTENT_TYPE, "text/html; charset=utf-8")], INDEX_HTML)
}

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
        let mut routes = router();
        if let Some(dir) = &self.app_dir {
            anyhow::ensure!(dir.is_dir(), "SHOP_APP_DIR {} is not a directory", dir.display());
            let Some(api_key) = self.app_api_key.as_deref().filter(|key| !key.is_empty()) else {
                anyhow::bail!("SHOP_APP_DIR is set, so SHOP_APP_API_KEY must be set too");
            };
            routes = routes.merge(app_router(dir.clone(), api_key.to_string()));
        }
        ctx.mount(routes);
        Ok(())
    }
}

/// The page holds a signed-in customer: it may not be framed, sniffed or named in a referrer.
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

fn router() -> Router {
    Router::new().route("/shop", get(index)).layer(map_response(protect))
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

#[cfg(test)]
pub(crate) fn test_router() -> Router {
    router()
}

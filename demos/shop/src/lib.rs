//! `shop` — a UI-ONLY dev demo module: the buyer's storefront (catalog, product, cart,
//! checkout with a delivery address, my orders) as one embedded page at the EXACT path
//! `GET /shop`, next to `webui` at `/`. The page calls only gateway ops of `store` and
//! `shipping` plus the payment provider's hosted page; the module itself holds no state,
//! no `Requires`, no schema, no events. Monolith-only like `webui`: registered in
//! `cmd/server`'s own `main`, no `cmd/shop-svc`.

use axum::http::header;
use axum::response::IntoResponse;
use axum::routing::get;
use axum::Router;
use lifecycle::{Context, Module};

#[cfg(test)]
mod tests;

const INDEX_HTML: &str = include_str!("index.html");

async fn index() -> impl IntoResponse {
    ([(header::CONTENT_TYPE, "text/html; charset=utf-8")], INDEX_HTML)
}

#[derive(Default)]
pub struct Shop;

impl Shop {
    pub fn new() -> Self {
        Shop
    }
}

#[async_trait::async_trait]
impl Module for Shop {
    fn name(&self) -> &str {
        "shop"
    }

    fn init(&self, ctx: &Context) -> anyhow::Result<()> {
        ctx.mount(router());
        Ok(())
    }
}

fn router() -> Router {
    Router::new().route("/shop", get(index))
}

#[cfg(test)]
pub(crate) fn test_router() -> Router {
    router()
}

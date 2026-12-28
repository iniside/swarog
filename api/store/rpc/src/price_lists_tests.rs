//! A price run through the client `remote_factories()` provides, over a live edge.

use std::sync::Arc;

use lifecycle::Context;
use opsapi::{Caller, Error, Status};
use storeapi::*;

/// Accepts what `sent()` says of run 7; everything else is closed.
struct Lists;

fn sent() -> Vec<PriceListDecl> {
    vec![PriceListDecl {
        reference: "x".into(),
        name: "Restaurants".into(),
        currency: "PLN".into(),
        rows: vec![PriceRowDecl {
            external_ref: "a".into(),
            least_quantity: 10,
            price: 90,
        }],
    }]
}

fn answer(accepted: bool) -> Result<PriceRunAnswer, Error> {
    Ok(match accepted {
        true => PriceRunAnswer::Accepted,
        false => PriceRunAnswer::Closed,
    })
}

#[async_trait::async_trait]
impl PriceLists for Lists {
    async fn put_price_lists(
        &self,
        source: String,
        run: i64,
        lists: Vec<PriceListDecl>,
    ) -> Result<PriceRunAnswer, Error> {
        answer(source == "erp" && run == 7 && lists == sent())
    }

    async fn finish_price_run(&self, source: String, run: i64) -> Result<PriceRunAnswer, Error> {
        answer(source == "erp" && run == 7)
    }
}

/// The client of a peer that serves price lists, or of an older one that does not know them.
async fn over_edge(knows_them: bool) -> (Arc<dyn PriceLists>, edge::RunningServer) {
    let ca = edge::DevCA::generate().unwrap();
    let mut server = edge::Server::new();
    if knows_them {
        crate::price_lists_rpc::register_server(&mut server, Arc::new(Lists));
    }
    let running = server.listen("127.0.0.1:0".parse().unwrap(), &ca).unwrap();
    let caller: Arc<dyn Caller> = Arc::new(edge::Client::dial(running.local_addr(), &ca).await.unwrap());
    let ctx = Context::new();
    for factory in crate::remote_factories() {
        factory(&ctx, caller.clone());
    }
    let client = ctx
        .registry()
        .try_require::<dyn PriceLists>(storeapi::price_lists_rpc::REGISTRY_KEY)
        .expect("remote_factories provides store.price_lists");
    (client, running)
}

#[tokio::test]
async fn a_run_reaches_the_store_and_its_answers_come_back() {
    let (client, running) = over_edge(true).await;
    for (run, expected) in [(7, PriceRunAnswer::Accepted), (6, PriceRunAnswer::Closed)] {
        let put = client.put_price_lists("erp".into(), run, sent()).await;
        assert_eq!(put.unwrap(), expected);
        assert_eq!(client.finish_price_run("erp".into(), run).await.unwrap(), expected);
    }
    running.close();
}

#[tokio::test]
async fn an_older_store_answers_a_run_with_not_found() {
    let (client, running) = over_edge(false).await;
    let put = client.put_price_lists("erp".into(), 7, sent()).await;
    assert_eq!(put.unwrap_err().status, Status::NotFound);
    let finish = client.finish_price_run("erp".into(), 7).await;
    assert_eq!(finish.unwrap_err().status, Status::NotFound);
    running.close();
}

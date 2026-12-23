//! The partial refund calls through the clients `remote_factories()` provides, over a live edge.

use std::sync::Arc;

use lifecycle::Context;
use opsapi::{Caller, Error, Status};
use storeapi::*;

struct Refunds;

#[async_trait::async_trait]
impl PartialRefunds for Refunds {
    async fn ask_partial_refund(
        &self,
        order_id: String,
        key: String,
        lines: Vec<RefundPieces>,
        lines_amount: i64,
        delivery_amount: i64,
    ) -> Result<PartialRefundAnswer, Error> {
        match order_id.as_str() {
            "paid" => {
                assert_eq!((key.as_str(), lines_amount, delivery_amount), ("k", 500, 20));
                assert_eq!(lines, [RefundPieces { index: 1, quantity: 2 }]);
                Ok(PartialRefundAnswer::Accepted {
                    refund_id: "r".into(),
                    state: PartialRefundState::Asked,
                })
            }
            "charged back" => Ok(PartialRefundAnswer::Refused(RefundRefusal::ChargedBack)),
            _ => Ok(PartialRefundAnswer::UnknownOrder),
        }
    }

    async fn find_partial_refund(&self, _: String) -> Result<Option<PartialRefund>, Error> {
        Ok(None)
    }

    async fn find_partial_refund_by_key(&self, key: String) -> Result<Option<PartialRefundByKey>, Error> {
        Ok(match key.as_str() {
            "k" => Some(PartialRefundByKey::Accepted(refund(key))),
            "refused" => Some(PartialRefundByKey::Refused(RefundRefusal::Amount)),
            _ => None,
        })
    }
}

fn refund(key: String) -> PartialRefund {
    PartialRefund {
        id: "r".into(),
        key,
        order_id: "paid".into(),
        state: PartialRefundState::Failed,
        lines_amount: 500,
        delivery_amount: 20,
        currency: "PLN".into(),
    }
}

/// The client of a peer that serves the partial refunds, or of an older one that does not know them.
async fn over_edge(knows_them: bool) -> (Arc<dyn PartialRefunds>, edge::RunningServer) {
    let ca = edge::DevCA::generate().unwrap();
    let mut server = edge::Server::new();
    if knows_them {
        crate::partial_refunds_rpc::register_server(&mut server, Arc::new(Refunds));
    }
    let running = server.listen("127.0.0.1:0".parse().unwrap(), &ca).unwrap();
    let caller: Arc<dyn Caller> = Arc::new(edge::Client::dial(running.local_addr(), &ca).await.unwrap());
    let ctx = Context::new();
    for factory in crate::remote_factories() {
        factory(&ctx, caller.clone());
    }
    let client = ctx
        .registry()
        .try_require::<dyn PartialRefunds>(storeapi::partial_refunds_rpc::REGISTRY_KEY)
        .expect("remote_factories provides store.partial_refunds");
    (client, running)
}

async fn ask(client: &Arc<dyn PartialRefunds>, order_id: &str) -> Result<PartialRefundAnswer, Error> {
    let lines = vec![RefundPieces { index: 1, quantity: 2 }];
    client
        .ask_partial_refund(order_id.into(), "k".into(), lines, 500, 20)
        .await
}

#[tokio::test]
async fn every_definite_answer_comes_back_as_an_ok() {
    let (client, running) = over_edge(true).await;
    assert_eq!(
        ask(&client, "paid").await.unwrap(),
        PartialRefundAnswer::Accepted {
            refund_id: "r".into(),
            state: PartialRefundState::Asked
        }
    );
    assert_eq!(
        ask(&client, "charged back").await.unwrap(),
        PartialRefundAnswer::Refused(RefundRefusal::ChargedBack)
    );
    assert_eq!(ask(&client, "none").await.unwrap(), PartialRefundAnswer::UnknownOrder);
    assert_eq!(client.find_partial_refund("r".into()).await.unwrap(), None);
    for (key, kept) in [
        ("k", Some(PartialRefundByKey::Accepted(refund("k".into())))),
        ("refused", Some(PartialRefundByKey::Refused(RefundRefusal::Amount))),
        ("none", None),
    ] {
        assert_eq!(client.find_partial_refund_by_key(key.into()).await.unwrap(), kept);
    }
    running.close();
}

#[tokio::test]
async fn an_older_store_answers_no_call_and_never_a_refusal() {
    let (client, running) = over_edge(false).await;
    assert_eq!(ask(&client, "paid").await.unwrap_err().status, Status::NotFound);
    let by_id = client.find_partial_refund("r".into()).await;
    assert_eq!(by_id.unwrap_err().status, Status::NotFound);
    let by_key = client.find_partial_refund_by_key("k".into()).await;
    assert_eq!(by_key.unwrap_err().status, Status::NotFound);
    running.close();
}

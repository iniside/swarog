//! The customer's choice through the client `remote_factories()` provides, over a live edge.

use std::sync::Arc;

use lifecycle::Context;
use opsapi::{Caller, Error, Status};
use serde_json::json;
use storeapi::*;

struct Problems;

fn short_order() -> Order {
    serde_json::from_value(json!({
        "id": "short", "user_id": "u", "source": "erp", "state": "paid", "currency": "PLN", "total": 100, "lines": [],
        "attention": [], "created_at": "2026-12-20T00:00:00Z",
        "stock_choice": {"decision": "wait", "chosen_at": "2026-12-20T00:01:00Z", "revision": 1},
        "mismatched_payments": [{"amount": 90, "currency": "EUR", "state": "returned"}],
    }))
    .unwrap()
}

#[async_trait::async_trait]
impl OrderProblems for Problems {
    async fn choose_on_problem(
        &self,
        user_id: String,
        order_id: String,
        choice: ProblemChoice,
    ) -> Result<ProblemAnswer, Error> {
        Ok(match (user_id.as_str(), order_id.as_str(), choice) {
            ("u", "short", ProblemChoice::Wait) => ProblemAnswer::Accepted(Box::new(short_order())),
            ("u", "short", _) => ProblemAnswer::Refused(ProblemRefusal::RefundBegun),
            _ => ProblemAnswer::UnknownOrder,
        })
    }
}

/// The client of a peer that serves the choice, or of an older one that does not know it.
async fn over_edge(knows_it: bool) -> (Arc<dyn OrderProblems>, edge::RunningServer) {
    let ca = edge::DevCA::generate().unwrap();
    let mut server = edge::Server::new();
    if knows_it {
        crate::order_problems_rpc::register_server(&mut server, Arc::new(Problems));
    }
    let running = server.listen("127.0.0.1:0".parse().unwrap(), &ca).unwrap();
    let caller: Arc<dyn Caller> = Arc::new(edge::Client::dial(running.local_addr(), &ca).await.unwrap());
    let ctx = Context::new();
    for factory in crate::remote_factories() {
        factory(&ctx, caller.clone());
    }
    let client = ctx
        .registry()
        .try_require::<dyn OrderProblems>(storeapi::order_problems_rpc::REGISTRY_KEY)
        .expect("remote_factories provides store.order_problems");
    (client, running)
}

#[tokio::test]
async fn every_definite_answer_to_a_choice_comes_back_as_an_ok() {
    let (client, running) = over_edge(true).await;
    let choose = |user: &str, choice| client.choose_on_problem(user.into(), "short".into(), choice);
    assert_eq!(
        choose("u", ProblemChoice::Wait).await.unwrap(),
        ProblemAnswer::Accepted(Box::new(short_order()))
    );
    for choice in [ProblemChoice::Refund, ProblemChoice::ReturnMismatched] {
        assert_eq!(
            choose("u", choice).await.unwrap(),
            ProblemAnswer::Refused(ProblemRefusal::RefundBegun)
        );
    }
    assert_eq!(
        choose("other", ProblemChoice::Wait).await.unwrap(),
        ProblemAnswer::UnknownOrder
    );
    running.close();
}

#[tokio::test]
async fn an_older_store_answers_a_choice_with_not_found() {
    let (client, running) = over_edge(false).await;
    let said = client
        .choose_on_problem("u".into(), "short".into(), ProblemChoice::Wait)
        .await;
    assert_eq!(said.unwrap_err().status, Status::NotFound);
    running.close();
}

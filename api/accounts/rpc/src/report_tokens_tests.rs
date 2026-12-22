//! `ReportTokens::check_report_token` through the client `remote_factories()` provides, over a live
//! edge to the generated server adapter: the token and resource arrive as sent, and the owner or the
//! refusal comes back as the peer gave it.

use std::sync::{Arc, Mutex};

use accountsapi::{ReportTokens, REPORT_TOKEN_REFUSED};
use async_trait::async_trait;
use lifecycle::Context;
use opsapi::{Caller, Error, Status};

/// A `ReportTokens` that keeps each request it is asked and answers `answer`.
struct Served {
    seen: Mutex<Vec<(String, String)>>,
    answer: Result<String, Error>,
}

#[async_trait]
impl ReportTokens for Served {
    async fn check_report_token(&self, token: String, resource_id: String) -> Result<String, Error> {
        self.seen.lock().unwrap().push((token, resource_id));
        self.answer.clone()
    }
}

async fn asked_over_edge(answer: Result<String, Error>) -> Result<String, Error> {
    let served = Arc::new(Served {
        seen: Mutex::new(Vec::new()),
        answer,
    });
    let ca = edge::DevCA::generate().unwrap();
    let mut server = edge::Server::new();
    crate::report_tokens_rpc::register_server(&mut server, served.clone());
    let running = server.listen("127.0.0.1:0".parse().unwrap(), &ca).unwrap();
    let caller: Arc<dyn Caller> = Arc::new(edge::Client::dial(running.local_addr(), &ca).await.unwrap());
    let ctx = Context::new();
    for factory in crate::remote_factories() {
        factory(&ctx, caller.clone());
    }
    let client = ctx
        .registry()
        .try_require::<dyn ReportTokens>(accountsapi::report_tokens_rpc::REGISTRY_KEY)
        .expect("remote_factories provides accounts.report_tokens");
    let got = client.check_report_token("lore_pat_x".into(), "urc-0123".into()).await;
    assert_eq!(
        *served.seen.lock().unwrap(),
        [("lore_pat_x".to_string(), "urc-0123".to_string())],
        "the peer receives the request as sent"
    );
    running.close();
    got
}

#[tokio::test]
async fn check_report_token_round_trips_over_the_edge() {
    assert_eq!(asked_over_edge(Ok("owner".into())).await.unwrap(), "owner");
    for (status, msg) in [
        (Status::Unauthorized, REPORT_TOKEN_REFUSED),
        (Status::Unavailable, "report token check unavailable"),
    ] {
        let err = asked_over_edge(Err(Error {
            status,
            msg: msg.into(),
        }))
        .await
        .unwrap_err();
        assert_eq!((err.status, err.msg.as_str()), (status, msg));
    }
}

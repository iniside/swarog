//! `ServiceTokens::mint_service_token` through the client `remote_factories()` provides, over a
//! live edge to the generated server adapter: the credentials and audience arrive as sent and the
//! token or the error status comes back as the peer gave it.

use std::sync::{Arc, Mutex};

use accountsapi::{ServiceToken, ServiceTokens};
use async_trait::async_trait;
use lifecycle::Context;
use opsapi::{Caller, Error, Status};

/// A `ServiceTokens` that keeps each request it is asked and answers `answer`.
struct Served {
    seen: Mutex<Vec<(String, String, String)>>,
    answer: Result<ServiceToken, Error>,
}

#[async_trait]
impl ServiceTokens for Served {
    async fn mint_service_token(
        &self,
        client_id: String,
        client_secret: String,
        audience: String,
    ) -> Result<ServiceToken, Error> {
        self.seen.lock().unwrap().push((client_id, client_secret, audience));
        self.answer.clone()
    }
}

fn served(answer: Result<ServiceToken, Error>) -> Arc<Served> {
    Arc::new(Served {
        seen: Mutex::new(Vec::new()),
        answer,
    })
}

/// The client `remote_factories()` provides under `accounts.service_tokens`, dialed to `served`
/// through the generated adapter, with the running server to close.
async fn over_edge(served: Arc<Served>) -> (Arc<dyn ServiceTokens>, edge::RunningServer) {
    let ca = edge::DevCA::generate().unwrap();
    let mut server = edge::Server::new();
    crate::service_tokens_rpc::register_server(&mut server, served);
    let running = server.listen("127.0.0.1:0".parse().unwrap(), &ca).unwrap();
    let caller: Arc<dyn Caller> = Arc::new(edge::Client::dial(running.local_addr(), &ca).await.unwrap());
    let ctx = Context::new();
    for factory in crate::remote_factories() {
        factory(&ctx, caller.clone());
    }
    let client = ctx
        .registry()
        .try_require::<dyn ServiceTokens>(accountsapi::service_tokens_rpc::REGISTRY_KEY)
        .expect("remote_factories provides accounts.service_tokens");
    (client, running)
}

#[tokio::test]
async fn mint_service_token_round_trips_over_the_edge() {
    let token = ServiceToken {
        token: "tok".into(),
        expires_in_secs: 900,
    };
    let peer = served(Ok(token.clone()));
    let (tokens, running) = over_edge(peer.clone()).await;

    let got = tokens
        .mint_service_token("c_svc".into(), "cs_secret".into(), "https://lore.example".into())
        .await;
    assert_eq!(got.unwrap(), token);
    let sent = (
        "c_svc".to_string(),
        "cs_secret".to_string(),
        "https://lore.example".to_string(),
    );
    assert_eq!(
        *peer.seen.lock().unwrap(),
        vec![sent],
        "the peer receives the request as sent"
    );
    running.close();
}

#[tokio::test]
async fn mint_service_token_error_comes_back_with_its_status() {
    for status in [
        Status::Unauthorized,
        Status::Forbidden,
        Status::Invalid,
        Status::Unavailable,
    ] {
        let error = Error {
            status,
            msg: "refused".into(),
        };
        let (tokens, running) = over_edge(served(Err(error))).await;

        let err = tokens
            .mint_service_token("c".into(), "s".into(), "a".into())
            .await
            .unwrap_err();
        assert_eq!(err.status, status);
        assert_eq!(err.msg, "refused");
        running.close();
    }
}

//! `TokenVerifier::verify_access_token` through the client `remote_factories()` provides, over a
//! live edge to the generated server adapter: the token and audiences arrive as sent and every
//! answer, each subject kind and error status included, comes back as the peer gave it.

use std::sync::{Arc, Mutex};

use accountsapi::{SubjectKind, TokenVerifier, VerifiedSubject};
use async_trait::async_trait;
use lifecycle::Context;
use opsapi::{Caller, Error, Status};

/// A `TokenVerifier` that keeps each request it is asked and answers `answer`.
struct Served {
    seen: Mutex<Vec<(String, Vec<String>)>>,
    answer: Result<Option<VerifiedSubject>, Error>,
}

#[async_trait]
impl TokenVerifier for Served {
    async fn verify_access_token(
        &self,
        token: String,
        audiences: Vec<String>,
    ) -> Result<Option<VerifiedSubject>, Error> {
        self.seen.lock().unwrap().push((token, audiences));
        self.answer.clone()
    }
}

fn served(answer: Result<Option<VerifiedSubject>, Error>) -> Arc<Served> {
    Arc::new(Served {
        seen: Mutex::new(Vec::new()),
        answer,
    })
}

/// The client `remote_factories()` provides under `accounts.token_verifier`, dialed to `served`
/// through the generated adapter, with the running server to close.
async fn over_edge(served: Arc<Served>) -> (Arc<dyn TokenVerifier>, edge::RunningServer) {
    let ca = edge::DevCA::generate().unwrap();
    let mut server = edge::Server::new();
    crate::token_verifier_rpc::register_server(&mut server, served);
    let running = server.listen("127.0.0.1:0".parse().unwrap(), &ca).unwrap();
    let caller: Arc<dyn Caller> = Arc::new(edge::Client::dial(running.local_addr(), &ca).await.unwrap());
    let ctx = Context::new();
    for factory in crate::remote_factories() {
        factory(&ctx, caller.clone());
    }
    let client = ctx
        .registry()
        .try_require::<dyn TokenVerifier>(accountsapi::token_verifier_rpc::REGISTRY_KEY)
        .expect("remote_factories provides accounts.token_verifier");
    (client, running)
}

#[tokio::test]
async fn verify_access_token_round_trips_every_answer_over_the_edge() {
    let user = VerifiedSubject {
        kind: SubjectKind::User,
        id: "p-1".into(),
    };
    let client = VerifiedSubject {
        kind: SubjectKind::Client,
        id: "c_svc".into(),
    };
    for answer in [Some(user), Some(client), None] {
        let peer = served(Ok(answer.clone()));
        let (verifier, running) = over_edge(peer.clone()).await;

        let got = verifier
            .verify_access_token("tok".into(), vec!["lore".into(), "other".into()])
            .await;
        assert_eq!(got.unwrap(), answer);
        let sent = ("tok".to_string(), vec!["lore".to_string(), "other".to_string()]);
        assert_eq!(
            *peer.seen.lock().unwrap(),
            vec![sent],
            "the peer receives the request as sent"
        );
        running.close();
    }
}

#[tokio::test]
async fn verify_access_token_error_comes_back_with_its_status() {
    for status in [Status::Invalid, Status::Unavailable] {
        let error = Error {
            status,
            msg: "refused".into(),
        };
        let (verifier, running) = over_edge(served(Err(error))).await;

        let err = verifier
            .verify_access_token("tok".into(), vec!["lore".into()])
            .await
            .unwrap_err();
        assert_eq!(err.status, status);
        assert_eq!(err.msg, "refused");
        running.close();
    }
}

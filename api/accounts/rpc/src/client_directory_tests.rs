//! `ClientDirectory::find_client` through the client `remote_factories()` provides, over a
//! live edge to the generated server adapter: the id arrives as sent and every answer, error
//! status included, comes back as the peer gave it.

use std::sync::{Arc, Mutex};

use accountsapi::{ClientDirectory, ClientSummary};
use async_trait::async_trait;
use lifecycle::Context;
use opsapi::{Caller, Error, Status};

/// A `ClientDirectory` that keeps each id it is asked for and answers `answer`.
struct Served {
    seen: Mutex<Vec<String>>,
    answer: Result<Option<ClientSummary>, Error>,
}

#[async_trait]
impl ClientDirectory for Served {
    async fn find_client(&self, client_id: String) -> Result<Option<ClientSummary>, Error> {
        self.seen.lock().unwrap().push(client_id);
        self.answer.clone()
    }
}

fn served(answer: Result<Option<ClientSummary>, Error>) -> Arc<Served> {
    Arc::new(Served {
        seen: Mutex::new(Vec::new()),
        answer,
    })
}

/// The client `remote_factories()` provides under `accounts.client_directory`, dialed to
/// `served` through the generated adapter, with the running server to close.
async fn over_edge(served: Arc<Served>) -> (Arc<dyn ClientDirectory>, edge::RunningServer) {
    let ca = edge::DevCA::generate().unwrap();
    let mut server = edge::Server::new();
    crate::client_directory_rpc::register_server(&mut server, served);
    let running = server.listen("127.0.0.1:0".parse().unwrap(), &ca).unwrap();
    let caller: Arc<dyn Caller> = Arc::new(edge::Client::dial(running.local_addr(), &ca).await.unwrap());
    let ctx = Context::new();
    for factory in crate::remote_factories() {
        factory(&ctx, caller.clone());
    }
    let client = ctx
        .registry()
        .try_require::<dyn ClientDirectory>(accountsapi::client_directory_rpc::REGISTRY_KEY)
        .expect("remote_factories provides accounts.client_directory");
    (client, running)
}

#[tokio::test]
async fn find_client_round_trips_every_answer_over_the_edge() {
    let summary = ClientSummary {
        client_id: "c_svc".into(),
        display_name: "Build farm".into(),
        confidential: true,
    };
    for answer in [Some(summary), None] {
        let peer = served(Ok(answer.clone()));
        let (client, running) = over_edge(peer.clone()).await;

        assert_eq!(client.find_client("c_svc".into()).await.unwrap(), answer);
        assert_eq!(
            *peer.seen.lock().unwrap(),
            vec!["c_svc".to_string()],
            "the peer receives the id as sent"
        );
        running.close();
    }
}

#[tokio::test]
async fn find_client_error_comes_back_with_its_status() {
    let (client, running) = over_edge(served(Err(Error::invalid("client id too long")))).await;

    let err = client.find_client("c".into()).await.unwrap_err();
    assert_eq!(err.status, Status::Invalid);
    assert_eq!(err.msg, "client id too long");
    running.close();
}

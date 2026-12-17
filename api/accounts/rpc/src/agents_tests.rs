//! `Agents::parents_of` through the client `remote_factories()` provides, over a live edge to the
//! generated server adapter: the ids arrive as sent and every answer, error status included, comes
//! back as the peer gave it.

use std::sync::{Arc, Mutex};

use accountsapi::{AgentParent, Agents};
use async_trait::async_trait;
use lifecycle::Context;
use opsapi::{Caller, Error, Status};

/// An `Agents` that keeps each id list it is asked for and answers `answer`.
struct Served {
    seen: Mutex<Vec<Vec<String>>>,
    answer: Result<Vec<AgentParent>, Error>,
}

#[async_trait]
impl Agents for Served {
    async fn parents_of(&self, user_ids: Vec<String>) -> Result<Vec<AgentParent>, Error> {
        self.seen.lock().unwrap().push(user_ids);
        self.answer.clone()
    }
}

fn served(answer: Result<Vec<AgentParent>, Error>) -> Arc<Served> {
    Arc::new(Served {
        seen: Mutex::new(Vec::new()),
        answer,
    })
}

/// The client `remote_factories()` provides under `accounts.agents`, dialed to `served` through the
/// generated adapter, with the running server to close.
async fn over_edge(served: Arc<Served>) -> (Arc<dyn Agents>, edge::RunningServer) {
    let ca = edge::DevCA::generate().unwrap();
    let mut server = edge::Server::new();
    crate::agents_rpc::register_server(&mut server, served);
    let running = server.listen("127.0.0.1:0".parse().unwrap(), &ca).unwrap();
    let caller: Arc<dyn Caller> = Arc::new(edge::Client::dial(running.local_addr(), &ca).await.unwrap());
    let ctx = Context::new();
    for factory in crate::remote_factories() {
        factory(&ctx, caller.clone());
    }
    let client = ctx
        .registry()
        .try_require::<dyn Agents>(accountsapi::agents_rpc::REGISTRY_KEY)
        .expect("remote_factories provides accounts.agents");
    (client, running)
}

#[tokio::test]
async fn parents_of_round_trips_every_answer_over_the_edge() {
    let pair = AgentParent {
        agent_id: "a".into(),
        parent_id: "p".into(),
    };
    for answer in [vec![pair], vec![]] {
        let peer = served(Ok(answer.clone()));
        let (client, running) = over_edge(peer.clone()).await;

        assert_eq!(client.parents_of(vec!["a".into(), "b".into()]).await.unwrap(), answer);
        assert_eq!(
            *peer.seen.lock().unwrap(),
            vec![vec!["a".to_string(), "b".to_string()]],
            "the peer receives the ids as sent"
        );
        running.close();
    }
}

#[tokio::test]
async fn parents_of_error_comes_back_with_its_status() {
    let (client, running) = over_edge(served(Err(Error::invalid("too many ids")))).await;

    let err = client.parents_of(vec!["a".into()]).await.unwrap_err();
    assert_eq!(err.status, Status::Invalid);
    assert_eq!(err.msg, "too many ids");
    running.close();
}

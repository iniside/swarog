//! `Contacts::contact_of` through the client `remote_factories()` provides, over a live edge: both
//! answers and a refusal arrive as the peer gave them, and a peer without the call is an error, never
//! an answer.

use std::sync::Arc;

use accountsapi::{Contacts, UserContact};
use async_trait::async_trait;
use lifecycle::Context;
use opsapi::{Caller, Error, Status};

struct Served(Result<UserContact, Error>);

#[async_trait]
impl Contacts for Served {
    async fn contact_of(&self, user_id: String) -> Result<UserContact, Error> {
        assert_eq!(user_id, "u1");
        self.0.clone()
    }
}

async fn asked_of(peer: edge::Server) -> Result<UserContact, Error> {
    let ca = edge::DevCA::generate().unwrap();
    let running = peer.listen("127.0.0.1:0".parse().unwrap(), &ca).unwrap();
    let caller: Arc<dyn Caller> = Arc::new(edge::Client::dial(running.local_addr(), &ca).await.unwrap());
    let ctx = Context::new();
    for factory in crate::remote_factories() {
        factory(&ctx, caller.clone());
    }
    let client = ctx
        .registry()
        .try_require::<dyn Contacts>(accountsapi::contacts_rpc::REGISTRY_KEY)
        .expect("remote_factories provides accounts.contacts");
    let got = client.contact_of("u1".into()).await;
    running.close();
    got
}

#[tokio::test]
async fn contact_of_round_trips_over_the_edge() {
    let address = UserContact::Address {
        email: "a@x.io".into(),
        verified: true,
        language: "pl".into(),
        guest: Some(true),
    };
    for answer in [
        Ok(UserContact::NoAddress),
        Ok(address),
        Err(Error::unavailable("the store is away")),
    ] {
        let mut peer = edge::Server::new();
        crate::contacts_rpc::register_server(&mut peer, Arc::new(Served(answer.clone())));
        let got = asked_of(peer).await;
        assert!(
            got.as_ref().map_err(|e| e.status) == answer.as_ref().map_err(|e| e.status),
            "{got:?}, not {answer:?}"
        );
    }
}

/// An accounts process of a release before the call. `NotFound` is what the caller must not take for
/// a user without an address.
#[tokio::test]
async fn an_older_peer_is_an_error_and_never_a_user_without_an_address() {
    let error = asked_of(edge::Server::new()).await.unwrap_err();
    assert_eq!(error.status, Status::NotFound, "{error:?}");
}

/// The answer of an accounts process from before the question who is a guest, and what such a process reads.
#[test]
fn an_older_answer_does_not_say_who_is_a_guest() {
    let older = r#"{"address":{"email":"a@x.io","verified":true,"language":"pl"}}"#;
    let read: UserContact = serde_json::from_str(older).unwrap();
    let UserContact::Address { guest: None, .. } = &read else {
        panic!("{read:?}")
    };
    assert_eq!(serde_json::to_string(&read).unwrap(), older);
}

#[test]
fn an_address_is_not_in_the_debug_form() {
    let shown = format!(
        "{:?}",
        UserContact::Address {
            email: "a@x.io".into(),
            verified: false,
            language: "en".into(),
            guest: None,
        }
    );
    assert!(!shown.contains("a@x.io") && shown.contains("redacted"), "{shown}");
}

//! The `accounts` wishes-svc dials: each user but `ann` has a verified address.

use std::sync::Arc;

use accountsapi::{Contacts, UserContact};
use async_trait::async_trait;
use opsapi::Error;

struct Addresses;

pub fn listen(ca: &edge::DevCA) -> edge::RunningServer {
    let mut server = edge::Server::new();
    accountsrpc::contacts_rpc::register_server(&mut server, Arc::new(Addresses));
    server
        .listen("127.0.0.1:0".parse().unwrap(), ca)
        .expect("listen as accounts")
}

#[async_trait]
impl Contacts for Addresses {
    async fn contact_of(&self, user_id: String) -> Result<UserContact, Error> {
        if user_id == "ann" {
            return Ok(UserContact::NoAddress);
        }
        Ok(UserContact::Address {
            email: format!("{user_id}@mail.example"),
            verified: true,
            language: "pl".into(),
            guest: Some(false),
        })
    }
}

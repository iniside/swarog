use lifecycle::{Module, ProcessWiring};

pub fn modules(wiring: &ProcessWiring) -> Vec<Box<dyn Module>> {
    vec![
        Box::new(metrics::Metrics::new()),
        Box::new(giftcards::GiftcardsModule::new()),
        // Optional: only adding a card by its code asks this peer, so the process is ready without it.
        Box::new(remote::Stub::optional(
            "accounts",
            wiring.peer_or("accounts", "127.0.0.1:9003"),
            accountsrpc::remote_factories(),
        )),
    ]
}

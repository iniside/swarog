use lifecycle::{Module, ProcessWiring};

pub fn modules(wiring: &ProcessWiring) -> Vec<Box<dyn Module>> {
    vec![
        Box::new(metrics::Metrics::new()),
        Box::new(store::StoreModule::new()),
        // Optional: only a request for a company asks this peer, so the store stays ready without it.
        Box::new(remote::Stub::optional(
            "companies",
            wiring.peer_or("companies", "127.0.0.1:9028"),
            companiesrpc::remote_factories(),
        )),
        // Optional: only charging the order of a subscription asks this peer.
        Box::new(remote::Stub::optional(
            "payments",
            wiring.peer_or("payments", "127.0.0.1:9029"),
            paymentsrpc::remote_factories(),
        )),
        // Optional: the store sells without gift cards.
        Box::new(remote::Stub::optional(
            "giftcards",
            wiring.peer_or("giftcards", "127.0.0.1:9032"),
            giftcardsrpc::remote_factories(),
        )),
    ]
}

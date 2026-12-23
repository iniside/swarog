use lifecycle::{Module, ProcessWiring};

pub fn modules(wiring: &ProcessWiring) -> Vec<Box<dyn Module>> {
    vec![
        Box::new(metrics::Metrics::new()),
        Box::new(wishes::WishesModule::new()),
        Box::new(remote::Stub::new(
            "store",
            wiring.peer_or("store", "127.0.0.1:9022"),
            storerpc::remote_factories(),
        )),
        Box::new(remote::Stub::new(
            "accounts",
            wiring.peer_or("accounts", "127.0.0.1:9003"),
            accountsrpc::remote_factories(),
        )),
    ]
}

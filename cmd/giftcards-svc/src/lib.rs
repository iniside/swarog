use lifecycle::{Module, ProcessWiring};

pub fn modules(_wiring: &ProcessWiring) -> Vec<Box<dyn Module>> {
    vec![
        Box::new(metrics::Metrics::new()),
        Box::new(giftcards::GiftcardsModule::new()),
    ]
}

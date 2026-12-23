use lifecycle::{Module, ProcessWiring};

/// wishes-svc dials no peer: the parameter is the signature `tools/checkmodules` calls every svc with.
pub fn modules(_wiring: &ProcessWiring) -> Vec<Box<dyn Module>> {
    vec![Box::new(metrics::Metrics::new()), Box::new(wishes::WishesModule::new())]
}

use opsapi::{AuthReq, RetryMode};

use crate::*;

#[test]
fn the_status_of_the_provider_is_a_replayed_read_anybody_may_make() {
    let ops = providers_rpc::describe().ops;
    let shown: Vec<_> = ops
        .iter()
        .map(|op| (op.method.as_str(), op.verb.as_str(), op.path.as_str(), op.auth))
        .collect();
    let path = "/payments/provider";
    assert_eq!(shown, [("payments.providerStatus", "GET", path, AuthReq::None)]);
    let wire = providers_rpc::wire_ops();
    let modes: Vec<_> = wire.iter().map(|op| (op.method, op.retry_mode)).collect();
    assert_eq!(modes, [("payments.providerStatus", RetryMode::OnceAfterReconnect)]);
}

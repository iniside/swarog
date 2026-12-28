use opsapi::{AuthReq, RetryMode};

use crate::*;

#[test]
fn only_the_callers_own_companies_have_a_route() {
    let ops = buyer_rpc::describe().ops;
    let shown: Vec<_> = ops
        .iter()
        .map(|op| (op.method.as_str(), op.verb.as_str(), op.path.as_str(), op.auth))
        .collect();
    assert_eq!(
        shown,
        [("companies.myCompanies", "GET", "/companies/mine", AuthReq::User)]
    );
    assert!(company_directory_rpc::describe().ops.is_empty());
    assert!(company_directory_rpc::route_bindings().is_empty());
}

#[test]
fn every_call_is_a_read_and_is_replayed() {
    let mut wire = buyer_rpc::wire_ops();
    wire.extend(company_directory_rpc::wire_ops());
    let mut methods: Vec<&str> = wire.iter().map(|op| op.method).collect();
    methods.sort_unstable();
    assert_eq!(
        methods,
        [
            "companies.companyByNumber",
            "companies.companyForBuyer",
            "companies.companyNames",
            "companies.myCompanies"
        ]
    );
    assert!(wire.iter().all(|op| op.retry_mode == RetryMode::OnceAfterReconnect));
}

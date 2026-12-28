use opsapi::{AuthReq, RetryMode};

use crate::*;

#[test]
fn only_what_a_customer_reads_has_a_route() {
    let ops = buyer_rpc::describe().ops;
    let shown: Vec<_> = ops
        .iter()
        .map(|op| (op.method.as_str(), op.verb.as_str(), op.path.as_str(), op.auth))
        .collect();
    assert_eq!(
        shown,
        [
            (
                "companies.companyPeople",
                "GET",
                "/companies/{id}/people",
                AuthReq::User
            ),
            ("companies.myCompanies", "GET", "/companies/mine", AuthReq::User),
            (
                "companies.myMemberships",
                "GET",
                "/companies/memberships",
                AuthReq::User
            ),
        ]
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
            "companies.companyPeople",
            "companies.companyRole",
            "companies.myCompanies",
            "companies.myMemberships"
        ]
    );
    assert!(wire.iter().all(|op| op.retry_mode == RetryMode::OnceAfterReconnect));
}

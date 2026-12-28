use opsapi::{AuthReq, RetryMode};

use crate::*;

#[test]
fn only_what_a_customer_calls_has_a_route_and_only_a_look_at_an_invitation_needs_no_user() {
    let ops = buyer_rpc::describe().ops;
    let shown: Vec<_> = ops
        .iter()
        .map(|op| (op.method.as_str(), op.verb.as_str(), op.path.as_str()))
        .collect();
    let limit = "/companies/{id}/people/{user_id}/limit";
    assert_eq!(
        shown,
        [
            ("companies.acceptInvitation", "POST", "/companies/invitations/accept"),
            ("companies.clearPersonLimit", "DELETE", limit),
            ("companies.companyInvitations", "GET", "/companies/{id}/invitations"),
            ("companies.companyPeople", "GET", "/companies/{id}/people"),
            ("companies.invitePerson", "POST", "/companies/{id}/invitations"),
            ("companies.lookAtInvitation", "POST", "/companies/invitations/look"),
            ("companies.myCompanies", "GET", "/companies/mine"),
            ("companies.myMemberships", "GET", "/companies/memberships"),
            ("companies.removePerson", "DELETE", "/companies/{id}/people/{user_id}"),
            ("companies.setPersonLimit", "PUT", limit),
            (
                "companies.setPersonName",
                "PUT",
                "/companies/{id}/people/{user_id}/name"
            ),
            (
                "companies.setPersonRole",
                "PUT",
                "/companies/{id}/people/{user_id}/role"
            ),
            (
                "companies.withdrawInvitation",
                "DELETE",
                "/companies/{id}/invitations/{invitation_id}"
            ),
        ]
    );
    let open = ops.iter().filter(|op| op.auth != AuthReq::User);
    let open: Vec<_> = open.map(|op| op.method.as_str()).collect();
    assert_eq!(open, ["companies.lookAtInvitation"]);
    assert!(company_directory_rpc::describe().ops.is_empty());
    assert!(company_directory_rpc::route_bindings().is_empty());
}

#[test]
fn every_read_is_replayed_and_no_change_is() {
    let mut wire = buyer_rpc::wire_ops();
    wire.extend(company_directory_rpc::wire_ops());
    let of = |mode: RetryMode| {
        let mut methods: Vec<&str> = wire
            .iter()
            .filter(|op| op.retry_mode == mode)
            .map(|op| op.method)
            .collect();
        methods.sort_unstable();
        methods
    };
    assert_eq!(
        of(RetryMode::OnceAfterReconnect),
        [
            "companies.companyByNumber",
            "companies.companyForBuyer",
            "companies.companyInvitations",
            "companies.companyNames",
            "companies.companyPeople",
            "companies.companyRole",
            "companies.lookAtInvitation",
            "companies.myCompanies",
            "companies.myMemberships"
        ]
    );
    assert_eq!(
        of(RetryMode::Never),
        [
            "companies.acceptInvitation",
            "companies.clearPersonLimit",
            "companies.invitePerson",
            "companies.removePerson",
            "companies.setPersonLimit",
            "companies.setPersonName",
            "companies.setPersonRole",
            "companies.withdrawInvitation"
        ]
    );
}

/// An older process sends no limit, and does not get the field for a company without one.
#[test]
fn an_answer_without_a_limit_is_read_as_no_limit() {
    let company = serde_json::to_value(Company::default()).unwrap();
    assert!(company.get("order_limit").is_none(), "{company}");
    assert_eq!(
        serde_json::from_value::<Company>(company.clone()).unwrap().order_limit,
        None
    );
    let membership = serde_json::json!({ "company": company, "role": "buyer" });
    assert_eq!(
        serde_json::from_value::<Membership>(membership).unwrap().order_limit,
        None
    );
    let person = serde_json::json!({ "user_id": "u", "role": "buyer", "since": "" });
    assert_eq!(serde_json::from_value::<Person>(person).unwrap().order_limit, None);
}

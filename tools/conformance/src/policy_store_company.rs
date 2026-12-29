//! The rows of the lookup by code and of the prices, the quote, the checkout, the orders and the requests for approval
//! of a company in the input policy, their cap cases and the outages of `companies` (split from `policy.rs`, which only takes them).

use std::sync::Arc;

use crate::input_inventory::{Exposure, InputKey};
use crate::model::{CapCase, InputPolicy, OutageCase, OutageClass};

const COMPANY: &str = "an opaque uuid: store::company_prices answers any id store::catalog::is_uuid_text does not admit as a company the caller may not buy for, before any call and any statement; the rest is only asked of companies.companyForBuyer, and the store's statements bind the id that answer gives";

const PRODUCTS: &str = "opaque uuids, at most storeapi::MAX_PRICED_PRODUCTS per call: store::company_prices refuses a longer list as Invalid before any call and any statement, drops every id store::catalog::is_uuid_text does not admit, and binds the rest only as lookup parameters (= ANY); an answer carries the matched product row's own id, never the caller's bytes";

const LINES: &str = "opaque uuids, at most storeapi::MAX_CART_LINES per call: store::quote::check_asked refuses a longer list as Invalid before any call and any statement, store::quote drops every id store::catalog::is_uuid_text does not admit, and binds the rest only as lookup parameters (= ANY); an answer carries the matched product row's own id, and a line that matched none only by its position";

const CODE: &str = "never read: a quote for a company refuses every code with one word, whatever its text";

const METHOD: &str = "store::quote::check_asked runs store::delivery::check_key (1..=MAX_DELIVERY_KEY_BYTES lowercase letters, digits and hyphens) on a named method before the company is asked for. The \"store quote company cart delivery method\" CapCase drives Service::quote_company_cart ITSELF without a `companies`, so at the cap it answers Unavailable and over it Invalid";

const CHECKOUT_COMPANY: &str = "an opaque uuid: a key that has its order only compares the id with the one the order keeps; for a fresh key store::company_prices answers any id store::catalog::is_uuid_text does not admit as a company the caller may not buy for, the rest is only asked of companies.companyForBuyer, and the order and its prices take the id that answer gives, never the caller's bytes";

const READER_COMPANY: &str = "an opaque uuid: store::company_orders answers any id store::catalog::is_uuid_text does not admit as a company whose orders the caller may not see, before any call and any statement; the rest is asked of companies.companyRole and bound, in lowercase, only as a lookup parameter, never stored or echoed";

const ORDERS_CURSOR: &str = "an opaque uuid cursor: store::catalog::decode_cursor admits only the empty string or the 36-byte hyphenated hex shape and answers Invalid(\"malformed cursor\") for anything else before any call and any statement; it is only bound as a keyset parameter, never stored or echoed";

const COMPANY_ORDER: &str = "an opaque uuid: store::company_orders answers NotFound for any id store::catalog::is_uuid_text does not admit, before any statement; a well-formed id is only bound as a lookup parameter, never stored or echoed";

const CODES: &str = "at most storeapi::MAX_ASKED_CODES per call: store::codes refuses a longer list as Invalid before any statement. A code that is empty, longer than storeapi::MAX_EXTERNAL_REF_BYTES or holds a NUL byte once trimmed is answered as one that nothing has, without a statement about it; the rest is bound only as a lookup parameter, and an answer carries the matched product row's own code and tells an asked one only by its position";

const ASK_LINES: &str = "opaque uuids, at most storeapi::MAX_CART_LINES per call: store::quote::check_asked refuses a longer list as Invalid before any call and any statement; an id is bound only as a lookup parameter (= ANY), one naming no product fails the call, and the stored line carries the matched product row's own id, never the caller's bytes";

const ASK_CODE: &str =
    "never read: a request for approval with a code is refused with one word, whatever its text, and nothing keeps it";

const ASK_KEY: &str = "store::orders::check_idempotency_key checks the key is 1..=MAX_IDEMPOTENCY_KEY_BYTES bytes before the company is asked for. The \"store ask company approval idempotency key\" and \"store revise company approval idempotency key\" CapCases drive Service::ask_company_approval and Service::revise_company_approval THEMSELVES without a `companies`, so at the cap each answers Unavailable and over it Invalid";

const ASK_METHOD: &str = "store::quote::check_asked runs store::delivery::check_key (1..=MAX_DELIVERY_KEY_BYTES lowercase letters, digits and hyphens) on a named method before the company is asked for. The \"store ask company approval delivery method\" and \"store revise company approval delivery method\" CapCases drive Service::ask_company_approval and Service::revise_company_approval THEMSELVES without a `companies`, so at the cap each answers Unavailable and over it Invalid";

const ASK_NOTE: &str = "store::company_approvals::written trims the note and refuses one over MAX_APPROVAL_TEXT_BYTES or with a control character other than newline and tab before the company is asked for. The \"store ask company approval note\" and \"store revise company approval note\" CapCases drive Service::ask_company_approval and Service::revise_company_approval THEMSELVES without a `companies`, so at the cap each answers Unavailable and over it Invalid";

const APPROVAL: &str = "an opaque uuid: store::company_approval_read answers NotFound for any id store::catalog::is_uuid_text does not admit, before any statement; a well-formed id is only bound as a lookup parameter, never stored or echoed";

const NAMED_APPROVAL: &str = "an opaque uuid: store::company_approval_fit answers any id store::catalog::is_uuid_text does not admit as a request the caller does not have, before any statement about it; a well-formed id is bound as a lookup parameter, an order is tied only to the request it matched, and a key that has its order only compares the id with the one the order keeps";

const SEEN_STATE: &str = "a closed vocabulary, not free text: storeapi::ApprovalState is an enum, so the request decode refuses any other value, and store::company_approvals::Seen refuses a state the change is not taken from";

const VERDICT: &str = "a closed vocabulary, not free text: storeapi::ApprovalVerdict is an enum, so the request decode refuses any other value";

const STATE_FILTER: &str = "a closed vocabulary, not free text: storeapi::ApprovalState is an enum, so the request decode refuses any other value; it only filters a read";

const COMMENT: &str = "store::company_approvals::written trims the comment and refuses one over MAX_APPROVAL_TEXT_BYTES or with a control character other than newline and tab before the company is asked for. The \"store decide company approval comment\" CapCase drives Service::decide_company_approval ITSELF without a `companies`, so at the cap it answers Unavailable and over it Invalid";

const NO_EXTRAS: &str = "never read: store::orders::check_lines refuses a line with any extra as Invalid with one word, before any call and any statement, and neither the key nor the text is stored, logged or echoed";

const SOLD_EXTRA: &str = "a fixed shape, not free text: for a company store::orders::check_lines refuses any extra; else a key is bound only when store::delivery::check_key admits it (1..=MAX_DELIVERY_KEY_BYTES lowercase letters, digits and hyphens), as a lookup parameter (= ANY). What is stored is the key of the matched offer's own row, and a refusal does not echo the asked one";

const SOLD_TEXT: &str = "stored in store.order_line_extras only after store::extra_offers::extras_for::judge admitted it for the matched offer: at most its text_max (1..=MAX_ENGRAVED_CHARS, checked when the offer is saved) letters, digits, spaces and simple punctuation, else the checkout is refused with a fixed word before anything is written. The column refuses over 100 characters. No log, event or refusal carries it, and storeapi::LineExtra leaves it out of Debug";

const PRICES_CALL: &str = "store.companyPrices";
const CODES_CALL: &str = "store.productsByCode";
const QUOTE_CALL: &str = "store.quoteCompanyCart";
const ORDERS_CALL: &str = "store.companyOrders";
const ORDER_CALL: &str = "store.companyOrder";
const CHECKOUT_CALL: &str = "store.startCheckout";
const ASK_CALL: &str = "store.askCompanyApproval";
const APPROVALS_CALL: &str = "store.myCompanyApprovals";
const APPROVAL_CALL: &str = "store.myCompanyApproval";
const REVISE_CALL: &str = "store.reviseCompanyApproval";
const WITHDRAW_CALL: &str = "store.withdrawCompanyApproval";
const ALL_APPROVALS_CALL: &str = "store.companyApprovals";
const WAITING_CALL: &str = "store.waitingCompanyApprovals";
const ANY_APPROVAL_CALL: &str = "store.companyApproval";
const DECIDE_CALL: &str = "store.decideCompanyApproval";

fn key(method: &str, field: &str) -> InputKey {
    InputKey {
        wire_method: method.to_owned(),
        wire_field_name: field.to_owned(),
        exposure: Exposure::External,
    }
}

pub(crate) fn input_policies() -> Vec<(InputKey, InputPolicy)> {
    let opaque = |rationale| InputPolicy::Opaque { rationale };
    let method = InputPolicy::Validated {
        cap: storeapi::MAX_DELIVERY_KEY_BYTES,
        basis: METHOD,
    };
    let validated = |cap, basis| InputPolicy::Validated { cap, basis };
    let contents = |call| {
        [
            (key(call, "code"), opaque(ASK_CODE)),
            (key(call, "company_id"), opaque(COMPANY)),
            (
                key(call, "delivery_method"),
                validated(storeapi::MAX_DELIVERY_KEY_BYTES, ASK_METHOD),
            ),
            (
                key(call, "idempotency_key"),
                validated(storeapi::MAX_IDEMPOTENCY_KEY_BYTES, ASK_KEY),
            ),
            (key(call, "lines.extras.key"), opaque(NO_EXTRAS)),
            (key(call, "lines.extras.text"), opaque(NO_EXTRAS)),
            (key(call, "lines.product_id"), opaque(ASK_LINES)),
            (
                key(call, "note"),
                validated(storeapi::MAX_APPROVAL_TEXT_BYTES, ASK_NOTE),
            ),
        ]
    };
    let mut rows = vec![
        (key(REVISE_CALL, "approval_id"), opaque(APPROVAL)),
        (key(REVISE_CALL, "seen_state"), opaque(SEEN_STATE)),
        (key(WITHDRAW_CALL, "approval_id"), opaque(APPROVAL)),
        (key(WITHDRAW_CALL, "company_id"), opaque(COMPANY)),
        (key(WITHDRAW_CALL, "seen_state"), opaque(SEEN_STATE)),
        (key(ALL_APPROVALS_CALL, "company_id"), opaque(COMPANY)),
        (key(ALL_APPROVALS_CALL, "cursor"), opaque(ORDERS_CURSOR)),
        (key(ALL_APPROVALS_CALL, "state"), opaque(STATE_FILTER)),
        (key(WAITING_CALL, "company_id"), opaque(COMPANY)),
        (key(ANY_APPROVAL_CALL, "approval_id"), opaque(APPROVAL)),
        (key(ANY_APPROVAL_CALL, "company_id"), opaque(COMPANY)),
        (key(DECIDE_CALL, "approval_id"), opaque(APPROVAL)),
        (
            key(DECIDE_CALL, "comment"),
            validated(storeapi::MAX_APPROVAL_TEXT_BYTES, COMMENT),
        ),
        (key(DECIDE_CALL, "company_id"), opaque(COMPANY)),
        (key(DECIDE_CALL, "verdict"), opaque(VERDICT)),
        (key(APPROVALS_CALL, "company_id"), opaque(COMPANY)),
        (key(APPROVALS_CALL, "cursor"), opaque(ORDERS_CURSOR)),
        (key(APPROVAL_CALL, "company_id"), opaque(COMPANY)),
        (key(APPROVAL_CALL, "approval_id"), opaque(APPROVAL)),
        (key(CHECKOUT_CALL, "approval_id"), opaque(NAMED_APPROVAL)),
        (key(CHECKOUT_CALL, "company_id"), opaque(CHECKOUT_COMPANY)),
        (key(ORDERS_CALL, "company_id"), opaque(READER_COMPANY)),
        (key(ORDERS_CALL, "cursor"), opaque(ORDERS_CURSOR)),
        (key(ORDER_CALL, "company_id"), opaque(READER_COMPANY)),
        (key(ORDER_CALL, "order_id"), opaque(COMPANY_ORDER)),
        (key(PRICES_CALL, "company_id"), opaque(COMPANY)),
        (key(PRICES_CALL, "product_ids"), opaque(PRODUCTS)),
        (key(CODES_CALL, "codes"), opaque(CODES)),
        (key(QUOTE_CALL, "approval_id"), opaque(NAMED_APPROVAL)),
        (key(QUOTE_CALL, "code"), opaque(CODE)),
        (key(QUOTE_CALL, "company_id"), opaque(COMPANY)),
        (key(QUOTE_CALL, "delivery_method"), method),
        (key(QUOTE_CALL, "lines.extras.key"), opaque(NO_EXTRAS)),
        (key(QUOTE_CALL, "lines.extras.text"), opaque(NO_EXTRAS)),
        (key(QUOTE_CALL, "lines.product_id"), opaque(LINES)),
        (key(CHECKOUT_CALL, "lines.extras.key"), opaque(SOLD_EXTRA)),
        (key(CHECKOUT_CALL, "lines.extras.text"), opaque(SOLD_TEXT)),
    ];
    rows.extend([ASK_CALL, REVISE_CALL].into_iter().flat_map(contents));
    rows
}

pub(crate) fn cap_cases() -> Vec<CapCase> {
    let approval = |revises, name, cap, proves, field: &'static str| CapCase {
        name,
        cap,
        exact: false,
        writer: None,
        credential: None,
        proves,
        probe: Arc::new(move |len| store::conformance::conformance_approval_field_rejected(revises, field, len)),
    };
    vec![
        CapCase {
            name: "store quote company cart delivery method",
            cap: storeapi::MAX_DELIVERY_KEY_BYTES,
            exact: false,
            writer: None,
            credential: None,
            proves: &[(QUOTE_CALL, "delivery_method")],
            probe: Arc::new(store::conformance::conformance_company_quote_delivery_method_rejected),
        },
        CapCase {
            name: "store decide company approval comment",
            cap: storeapi::MAX_APPROVAL_TEXT_BYTES,
            exact: false,
            writer: None,
            credential: None,
            proves: &[(DECIDE_CALL, "comment")],
            probe: Arc::new(store::conformance::conformance_decision_comment_rejected),
        },
        approval(
            false,
            "store ask company approval idempotency key",
            storeapi::MAX_IDEMPOTENCY_KEY_BYTES,
            &[(ASK_CALL, "idempotency_key")],
            "idempotency_key",
        ),
        approval(
            false,
            "store ask company approval delivery method",
            storeapi::MAX_DELIVERY_KEY_BYTES,
            &[(ASK_CALL, "delivery_method")],
            "delivery_method",
        ),
        approval(
            false,
            "store ask company approval note",
            storeapi::MAX_APPROVAL_TEXT_BYTES,
            &[(ASK_CALL, "note")],
            "note",
        ),
        approval(
            true,
            "store revise company approval idempotency key",
            storeapi::MAX_IDEMPOTENCY_KEY_BYTES,
            &[(REVISE_CALL, "idempotency_key")],
            "idempotency_key",
        ),
        approval(
            true,
            "store revise company approval delivery method",
            storeapi::MAX_DELIVERY_KEY_BYTES,
            &[(REVISE_CALL, "delivery_method")],
            "delivery_method",
        ),
        approval(
            true,
            "store revise company approval note",
            storeapi::MAX_APPROVAL_TEXT_BYTES,
            &[(REVISE_CALL, "note")],
            "note",
        ),
    ]
}

fn outage_class(answer: Result<(), opsapi::Error>) -> OutageClass {
    match answer {
        Err(error) if error.status.http() == 503 => OutageClass::Unavailable,
        Err(error) => OutageClass::Other(format!("unexpected error status {:?}: {}", error.status, error.msg)),
        Ok(()) => OutageClass::Other("the call succeeded with its peer down".into()),
    }
}

pub(crate) fn outage_cases() -> Vec<OutageCase> {
    vec![
        OutageCase {
            name: "store company_prices over a CompanyDirectory capability that answers Unavailable",
            probe: Arc::new(|| {
                Box::pin(async { outage_class(store::conformance::conformance_companies_outage().await) })
            }),
        },
        OutageCase {
            name: "store company_orders over a CompanyDirectory capability that answers Unavailable",
            probe: Arc::new(|| {
                Box::pin(async { outage_class(store::conformance::conformance_company_orders_outage().await) })
            }),
        },
        OutageCase {
            name: "store company_approvals over a CompanyDirectory capability that answers Unavailable",
            probe: Arc::new(|| {
                Box::pin(async { outage_class(store::conformance::conformance_company_approvals_outage().await) })
            }),
        },
    ]
}

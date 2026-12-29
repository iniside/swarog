use outbound::testing::{HttpsReceiver, Reply};
use serde_json::json;
use stripewire::{form, signature};

use super::*;
use crate::registry::tests::account;

pub(crate) const KEY: &str = "sk_test_51Secret";
pub(crate) const HOOK: &str = "whsec_hook";
const PAGE: &str = "https://checkout.stripe.com/c/pay/cs_1#fid";

fn secrets(key: &str, hook: &str) -> BTreeMap<String, String> {
    BTreeMap::from([
        (API_KEY.to_owned(), key.to_owned()),
        (WEBHOOK_SECRET.to_owned(), hook.to_owned()),
    ])
}

/// A double of Stripe's API and the provider that speaks to it.
pub(crate) async fn double() -> (HttpsReceiver, Stripe, Arc<dyn PaymentProvider>) {
    let rx = HttpsReceiver::start().await;
    let stripe = Stripe {
        endpoint: Endpoint::of_double(&rx.url("/"), rx.ca_certificate()),
    };
    let provider = stripe.connect(&sealed()).unwrap();
    (rx, stripe, provider)
}

/// The secrets the double is used with.
pub(crate) fn sealed() -> SealedSet {
    SealedSet {
        account: account("acct_1", Mode::Test),
        secrets: secrets(KEY, HOOK),
    }
}

/// Stripe under a name of its own, so that no stored key of somebody else is touched.
pub(crate) struct Renamed(pub(crate) &'static str, pub(crate) Stripe);

#[async_trait]
impl Kind for Renamed {
    fn name(&self) -> &'static str {
        self.0
    }
    fn label(&self) -> &'static str {
        self.1.label()
    }
    fn pretended(&self) -> bool {
        self.1.pretended()
    }
    fn secrets(&self) -> &'static [SecretField] {
        self.1.secrets()
    }
    fn lacks(&self) -> Option<&'static str> {
        self.1.lacks()
    }
    async fn account_of(&self, secrets: &BTreeMap<String, String>) -> Result<ProviderAccount, NoAccount> {
        self.1.account_of(secrets).await
    }
    fn connect(&self, set: &SealedSet) -> Option<Arc<dyn PaymentProvider>> {
        self.1.connect(set)
    }
}

pub(super) fn error(status: u16, kind: &str, code: &str) -> Reply {
    let message = format!("No such thing for {KEY} and a@shop.test");
    let error = json!({"error": {"type": kind, "code": code, "param": "customer", "message": message}});
    Reply::status(status)
        .header("request-id", "req_1")
        .body(error.to_string())
}

pub(super) fn missing() -> Reply {
    error(404, "invalid_request_error", "resource_missing")
}

pub(super) fn invalid() -> Reply {
    error(400, "invalid_request_error", "parameter_invalid_empty")
}

pub(super) fn answers(rx: &HttpsReceiver, bodies: impl IntoIterator<Item = Value>) {
    for body in bodies {
        rx.reply(Reply::status(200).body(body.to_string()));
    }
}

/// The method and path of every request so far.
pub(super) fn asked(rx: &HttpsReceiver) -> Vec<String> {
    let asked = rx.received().into_iter().map(|r| format!("{} {}", r.method, r.path));
    asked.collect()
}

fn saving(customer_ref: Option<&str>) -> SavingRequest {
    SavingRequest {
        saving_id: "s-1".into(),
        customer_ref: customer_ref.map(str::to_owned),
        email: "a@shop.test".into(),
        return_url: "https://shop.test/account?payment_saving=s-1#/cards".into(),
        language: "pl".into(),
    }
}

fn page(url: &str) -> Value {
    json!({"id": "cs_1", "mode": "setup", "status": "open", "customer": "cus_1", "url": url})
}

pub(super) fn class<T: std::fmt::Debug>(answer: Result<T, ProviderError>) -> &'static str {
    let (class, text) = match answer.unwrap_err() {
        ProviderError::Refused(text) => ("refused", text),
        ProviderError::NotSent(text) => ("not sent", text),
        ProviderError::Unclear(text) => ("unclear", text),
        ProviderError::Stuck(text) => ("stuck", text),
    };
    assert!(!text.contains(KEY) && !text.contains("a@shop.test"), "{text}");
    class
}

#[tokio::test]
async fn a_first_saving_makes_a_customer_and_a_page_and_a_repeat_is_the_same_request() {
    let (rx, _, p) = double().await;
    for _ in 0..2 {
        answers(&rx, [json!({"id": "cus_1"}), page(PAGE)]);
        let opened = p.start_saving(&saving(None)).await.unwrap();
        let expected = SavingPage {
            saving_ref: "cs_1".into(),
            customer_ref: "cus_1".into(),
            url: PAGE.into(),
        };
        assert_eq!(opened, expected);
    }
    let sent = rx.received();
    assert_eq!(asked(&rx)[..2], ["POST /v1/customers", "POST /v1/checkout/sessions"]);
    for (first, again) in sent[..2].iter().zip(&sent[2..]) {
        assert_eq!(first.body, again.body);
        assert_eq!(first.header("idempotency-key"), again.header("idempotency-key"));
        assert_eq!(first.header("authorization"), Some(&*format!("Bearer {KEY}")));
        assert_eq!(first.header("stripe-version"), Some("2024-10-28.acacia"));
    }
    assert_eq!(sent[0].header("idempotency-key"), Some("payments-saving-s-1-customer"));
    assert_eq!(sent[1].header("idempotency-key"), Some("payments-saving-s-1-page"));
    let back = saving(None).return_url;
    let customer = [("email", "a@shop.test"), ("metadata[payments_saving]", "s-1")];
    let session = [
        ("mode", "setup"),
        ("payment_method_types[0]", "card"),
        ("customer", "cus_1"),
        ("locale", "pl"),
        ("success_url", &back),
        ("cancel_url", &back),
        ("metadata[payments_saving]", "s-1"),
        ("setup_intent_data[metadata][payments_saving]", "s-1"),
    ];
    let encoded = |pairs: &[(&str, &str)]| form(&pairs.iter().map(|(k, v)| (*k, v.to_string())).collect::<Vec<_>>());
    assert_eq!(sent[0].body, encoded(&customer).into_bytes());
    assert_eq!(sent[1].body, encoded(&session).into_bytes());
}

#[tokio::test]
async fn a_person_is_sent_only_to_a_page_of_stripe_for_their_own_customer() {
    let (rx, _, p) = double().await;
    let known = saving(Some("cus_1"));
    answers(&rx, [page(PAGE)]);
    assert_eq!(p.start_saving(&known).await.unwrap().url, PAGE);
    for url in [
        "/c/pay/cs_1",
        "http://checkout.stripe.com/c",
        "https://pay.shop.test/c",
        "https://checkout.stripe.com.evil.test/c",
        "https://checkout.stripe.com@evil.test/c",
        "https://checkout.stripe.com:444/c",
        "javascript:alert(1)",
    ] {
        answers(&rx, [page(url)]);
        assert_eq!(class(p.start_saving(&known).await), "refused", "{url}");
    }
    let mut other = page(PAGE);
    other["customer"] = json!("cus_2");
    for unread in [
        other,
        json!({"id": "cs_1", "url": null, "customer": "cus_1"}),
        json!({}),
    ] {
        answers(&rx, [unread]);
        assert_eq!(class(p.start_saving(&known).await), "stuck");
    }
    assert!(asked(&rx).iter().all(|a| a == "POST /v1/checkout/sessions"));
}

/// A start that made a customer did something: it is told as refused only when the customer is gone again. What a repeat
/// can still change is unclear.
#[tokio::test]
async fn a_page_that_is_refused_leaves_no_customer_behind() {
    let (rx, _, p) = double().await;
    let gone = || Reply::status(200).body(r#"{"id":"cus_1","deleted":true}"#);
    for (page, removal, expected) in [
        (invalid(), Some(gone()), "refused"),
        (invalid(), Some(missing()), "refused"),
        (invalid(), Some(Reply::status(500)), "unclear"),
        (error(429, "invalid_request_error", "rate_limit"), None, "unclear"),
        (Reply::status(500), None, "stuck"),
    ] {
        let before = asked(&rx).len();
        answers(&rx, [json!({"id": "cus_1"})]);
        rx.reply(page);
        let removed = removal.is_some();
        removal.into_iter().for_each(|r| rx.reply(r));
        assert_eq!(class(p.start_saving(&saving(None)).await), expected);
        let after = asked(&rx).split_off(before + 2);
        let expected: &[&str] = if removed { &["DELETE /v1/customers/cus_1"] } else { &[] };
        assert_eq!(after, expected);
    }
    rx.reply(error(400, "invalid_request_error", "email_invalid"));
    assert_eq!(class(p.start_saving(&saving(None)).await), "refused");
}

#[tokio::test]
async fn an_error_is_refused_only_when_the_request_surely_did_nothing_and_a_final_one_is_not_repeated() {
    let (rx, _, p) = double().await;
    let invalid = "invalid_request_error";
    for (reply, expected) in [
        (error(400, invalid, "url_invalid"), "refused"),
        (error(400, invalid, "resource_missing"), "refused"),
        (missing(), "refused"),
        (error(402, invalid, "customer_max_payment_methods"), "refused"),
        (error(400, "idempotency_error", ""), "stuck"),
        (error(409, invalid, "idempotency_key_in_use"), "unclear"),
        (error(400, invalid, "idempotency_key_in_use"), "unclear"),
        (error(401, invalid, "api_key_expired"), "not sent"),
        (error(403, invalid, "secret_key_required"), "not sent"),
        (error(429, invalid, "rate_limit"), "not sent"),
        (error(429, invalid, "lock_timeout"), "not sent"),
        (error(402, "card_error", "card_declined"), "stuck"),
        (error(424, "api_error", ""), "stuck"),
        (error(500, "api_error", ""), "stuck"),
        (error(503, "api_error", ""), "stuck"),
        (
            Reply::status(302).header("location", "https://elsewhere.test/"),
            "stuck",
        ),
        (Reply::status(400).body("<html>"), "stuck"),
        (Reply::status(200).body("<html>"), "stuck"),
    ] {
        let told = format!("{reply:?}");
        rx.reply(reply);
        assert_eq!(class(p.start_saving(&saving(Some("cus_1"))).await), expected, "{told}");
    }
    rx.reply(self::error(400, invalid, "url_invalid"));
    let text = format!("{:?}", p.start_saving(&saving(Some("cus_1"))).await.unwrap_err());
    let says = "HTTP 400 invalid_request_error url_invalid customer (req_1)";
    assert!(text.contains(says), "{text}");
    drop(rx);
    assert_eq!(
        class(p.start_saving(&saving(Some("cus_1"))).await),
        "not sent",
        "nobody is there"
    );
}

fn method(change: Value) -> Value {
    let mut method = json!({
        "id": "pm_1", "type": "card", "customer": "cus_1",
        "card": {"brand": "visa", "last4": "4242", "exp_month": 8, "exp_year": 2031}
    });
    let card = change
        .get("card")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    method["card"].as_object_mut().unwrap().extend(card);
    for key in ["customer", "type"] {
        if let Some(value) = change.get(key) {
            method[key] = value.clone();
        }
    }
    method
}

#[tokio::test]
async fn a_page_tells_how_the_saving_stands() {
    let (rx, _, p) = double().await;
    let of =
        |status: &str, intent: Value| json!({"id": "cs_1", "mode": "setup", "status": status, "setup_intent": intent});
    let done = |change| {
        of(
            "complete",
            json!({"status": "succeeded", "payment_method": method(change)}),
        )
    };
    let failed = json!({"status": "requires_payment_method", "last_setup_error": {"code": "card_declined"}});
    let saved = SavedMethod {
        method_ref: "pm_1".into(),
        customer_ref: "cus_1".into(),
        brand: "visa".into(),
        last_four: "4242".into(),
        expiry_month: 8,
        expiry_year: 2031,
    };
    for (session, expected) in [
        (of("open", json!(null)), SavingState::Open),
        (of("open", failed.clone()), SavingState::Open),
        (of("expired", failed), SavingState::Declined),
        (
            of("expired", json!({"status": "canceled", "last_setup_error": null})),
            SavingState::Ended,
        ),
        (of("expired", json!(null)), SavingState::Ended),
        (of("complete", json!({"status": "processing"})), SavingState::Open),
        (done(json!({})), SavingState::Saved(saved.clone())),
        (done(json!({"customer": {"id": "cus_1"}})), SavingState::Saved(saved)),
        (done(json!({"customer": null})), SavingState::Ended),
    ] {
        answers(&rx, [session]);
        assert_eq!(p.saving_state("cs_1").await.unwrap(), expected);
    }
    let path = "GET /v1/checkout/sessions/cs_1?expand%5B%5D=setup_intent.payment_method";
    assert!(asked(&rx).iter().all(|a| a == path), "{:?}", asked(&rx));

    let mut payment = done(json!({}));
    payment["mode"] = json!("payment");
    let mut other = done(json!({}));
    other["id"] = json!("cs_2");
    for unread in [
        done(json!({"card": {"exp_month": 0}})),
        done(json!({"card": {"exp_month": 13}})),
        done(json!({"card": {"exp_month": 300}})),
        done(json!({"card": {"exp_year": 31}})),
        done(json!({"card": {"last4": "4242424242424242"}})),
        done(json!({"type": "link"})),
        of("complete", json!("seti_1")),
        of("other", json!(null)),
        payment,
        other,
    ] {
        let told = unread.to_string();
        answers(&rx, [unread]);
        assert_eq!(class(p.saving_state("cs_1").await), "unclear", "{told}");
    }
    rx.reply(missing());
    assert_eq!(class(p.saving_state("cs_1").await), "refused");
}

#[tokio::test]
async fn what_is_gone_already_is_removed_and_everything_else_is_asked_for_again() {
    let (rx, _, p) = double().await;
    let ok = |body: Value| Reply::status(200).body(body.to_string());
    let expect = |answer: Result<(), ProviderError>| answer.map_or_else(|e| class::<()>(Err(e)), |()| "gone");
    for (replies, expected) in [
        (vec![ok(method(json!({"customer": null})))], "gone"),
        (vec![missing()], "gone"),
        (vec![invalid(), ok(method(json!({"customer": null})))], "gone"),
        (vec![invalid(), missing()], "gone"),
        (vec![invalid(), ok(method(json!({})))], "refused"),
        (vec![invalid(), Reply::status(500)], "unclear"),
        (vec![Reply::status(500)], "unclear"),
        (vec![error(403, "invalid_request_error", "")], "not sent"),
    ] {
        replies.into_iter().for_each(|r| rx.reply(r));
        assert_eq!(expect(p.remove_method("pm_1").await), expected);
    }
    let first = &rx.received()[0];
    assert_eq!(first.path, "/v1/payment_methods/pm_1/detach");
    assert_eq!(first.header("idempotency-key"), None);

    let deleted = || ok(json!({"id": "cus_1", "deleted": true}));
    let held = || ok(json!({"id": "cus_1"}));
    for (replies, expected) in [
        (vec![deleted()], "gone"),
        (vec![held()], "unclear"),
        (vec![missing()], "gone"),
        (vec![invalid(), deleted()], "gone"),
        (vec![invalid(), held()], "refused"),
        (vec![Reply::status(500)], "unclear"),
    ] {
        replies.into_iter().for_each(|r| rx.reply(r));
        assert_eq!(expect(p.remove_customer("cus_1").await), expected);
    }
    for (reply, expected) in [
        (held(), Ok(true)),
        (deleted(), Ok(false)),
        (missing(), Ok(false)),
        (ok(json!({"id": "cus_2"})), Err("unclear")),
        (invalid(), Err("refused")),
        (error(404, "invalid_request_error", "other"), Err("refused")),
    ] {
        rx.reply(reply);
        let answer = p.holds_customer("cus_1").await;
        assert_eq!(answer.map_err(|e| class::<()>(Err(e))), expected);
    }
}

#[tokio::test]
async fn a_customer_left_by_a_lost_start_is_found_by_our_mark_and_deleted() {
    let (rx, _, p) = double().await;
    let customer = |id: &str, saving: &str| json!({"id": id, "metadata": {"payments_saving": saving}});
    let found = json!({"data": [customer("cus_1", "s-1"), customer("cus_2", "s-2"), {"id": "cus_3"}]});
    answers(
        &rx,
        [found, json!({"id": "cus_1", "deleted": true}), json!({"data": []})],
    );
    assert_eq!(p.remove_lost_customer("s-1").await, Ok(true));
    assert_eq!(p.remove_lost_customer("s-1").await, Ok(false), "none is found");
    let search = "GET /v1/customers/search?query=metadata%5B%22payments_saving%22%5D%3A%22s-1%22";
    assert_eq!(asked(&rx), [search, "DELETE /v1/customers/cus_1", search]);
    answers(&rx, [json!({})]);
    assert_eq!(class(p.remove_lost_customer("s-1").await), "unclear");
    for (reply, expected) in [
        (invalid(), "refused"),
        (error(403, "invalid_request_error", ""), "refused"),
        (error(429, "invalid_request_error", "rate_limit"), "not sent"),
        (Reply::status(500), "unclear"),
    ] {
        rx.reply(reply);
        assert_eq!(class(p.remove_lost_customer("s-1").await), expected);
    }
}

pub(super) fn event(kind: &str, object: Value) -> Value {
    json!({"id": "evt_1", "type": kind, "livemode": false, "data": {"object": object}})
}

/// The headers of a webhook signed just now.
pub(super) fn signed(secret: &str, body: &str) -> [(String, String); 1] {
    let key = hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes());
    [(
        "Stripe-Signature".to_owned(),
        signature(&key, body.as_bytes(), now_secs()),
    )]
}

pub(super) fn read(p: &dyn PaymentProvider, secret: &str, body: &str) -> Result<Option<WebhookFact>, ProviderError> {
    let event = p.read_webhook(&signed(secret, body), body.as_bytes())?;
    Ok(event.map(|event| {
        assert_eq!(event.event_id, "evt_1");
        event.fact
    }))
}

#[tokio::test]
async fn a_webhook_tells_of_our_savings_and_of_what_is_removed_or_renewed() {
    let (rx, _, p) = double().await;
    let session = |mode: &str, metadata: Value| json!({"id": "cs_1", "mode": mode, "metadata": metadata});
    let ours = || session("setup", json!({"payments_saving": "s-1"}));
    let saving = || {
        Some(WebhookFact::Saving {
            saving_ref: "cs_1".into(),
        })
    };
    let renewed = || {
        let card = CardLabel {
            brand: "visa".into(),
            last_four: "4242".into(),
            expiry_month: 8,
            expiry_year: 2031,
        };
        let method_ref = "pm_1".into();
        Some(WebhookFact::MethodUpdated { method_ref, card })
    };
    let removed = Some(WebhookFact::MethodRemoved {
        method_ref: "pm_1".into(),
    });
    let deleted = Some(WebhookFact::CustomerRemoved {
        customer_ref: "cus_1".into(),
    });
    for (kind, object, expected) in [
        ("checkout.session.completed", ours(), saving()),
        ("checkout.session.expired", ours(), saving()),
        ("checkout.session.completed", session("setup", json!({})), None),
        (
            "checkout.session.completed",
            session("payment", json!({"order_id": "o1"})),
            None,
        ),
        ("payment_method.detached", method(json!({"customer": null})), removed),
        ("payment_method.automatically_updated", method(json!({})), renewed()),
        ("payment_method.updated", method(json!({})), renewed()),
        (
            "payment_method.updated",
            method(json!({"card": {"exp_month": 13}})),
            None,
        ),
        ("payment_method.attached", method(json!({})), None),
        ("customer.deleted", json!({"id": "cus_1"}), deleted),
        ("setup_intent.setup_failed", json!({"id": "seti_1"}), None),
    ] {
        assert_eq!(
            read(&*p, HOOK, &event(kind, object).to_string()),
            Ok(expected),
            "{kind}"
        );
    }
    let body = event("checkout.session.completed", ours());
    assert_eq!(class(read(&*p, "whsec_other", &body.to_string())), "refused");
    assert_eq!(class(p.read_webhook(&[], body.to_string().as_bytes())), "refused");
    assert_eq!(class(read(&*p, HOOK, "not JSON")), "refused");
    let mut live = body;
    live["livemode"] = json!(true);
    assert_eq!(
        class(read(&*p, HOOK, &live.to_string())),
        "refused",
        "the key is a test one"
    );
    assert!(rx.received().is_empty(), "nobody is asked");
}

#[tokio::test]
async fn a_key_is_taken_only_with_the_account_stripe_names_for_it() {
    let (rx, stripe, _) = double().await;
    for (key, hook, field) in [
        ("pk_test_1", HOOK, API_KEY),
        ("sk_org_test_1", HOOK, API_KEY),
        ("sk_test_", HOOK, API_KEY),
        ("sk_test_a b", HOOK, API_KEY),
        (KEY, "we_1", WEBHOOK_SECRET),
    ] {
        let answer = stripe.account_of(&secrets(key, hook)).await;
        assert!(
            matches!(answer, Err(NoAccount::Refused { field: f, .. }) if f == field),
            "{key}"
        );
    }
    assert!(rx.received().is_empty());
    for (key, mode) in [
        (KEY, Mode::Test),
        ("rk_test_1", Mode::Test),
        ("sk_live_1", Mode::Live),
        ("rk_live_1", Mode::Live),
    ] {
        answers(&rx, [json!({"id": "acct_1"})]);
        assert_eq!(
            stripe.account_of(&secrets(key, HOOK)).await,
            Ok(account("acct_1", mode))
        );
    }
    assert_eq!(asked(&rx)[0], "GET /v1/account");
    for (reply, refused) in [
        (error(401, "invalid_request_error", ""), true),
        (error(403, "invalid_request_error", ""), true),
        (Reply::status(500), false),
        (Reply::status(200).body("{}"), false),
    ] {
        rx.reply(reply);
        let answer = stripe.account_of(&secrets(KEY, HOOK)).await.unwrap_err();
        assert_eq!(matches!(answer, NoAccount::Refused { .. }), refused, "{answer:?}");
        assert!(!format!("{answer:?}").contains(KEY), "{answer:?}");
    }
}

/// No request leaves, and no answer says that there is nothing or that it was refused, which would end a refund.
#[tokio::test]
async fn no_money_is_given_back_yet() {
    let (rx, _, p) = double().await;
    let refund = RefundRequest {
        refund_id: "r-1".into(),
        payment_ref: "pi_1".into(),
        amount: 100,
        currency: "PLN".into(),
    };
    assert_eq!(class(p.refund(&refund).await), "not sent");
    assert_eq!(class(p.refunds_of("pi_1").await), "not sent");
    assert_eq!(class(p.disputes_of("pi_1").await), "not sent");
    assert!(rx.received().is_empty());
}

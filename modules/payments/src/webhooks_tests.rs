use axum::body::{to_bytes, Body};
use axum::http::Request;
use serde_json::{json, Value};
use sqlx::PgPool;
use testdb::test_pool;
use tower::ServiceExt as _;

use super::*;
use crate::border::*;
use crate::registry::tests::{account, registry, set, told, HOOK_HEADER, KEK_A};
use crate::secrets::{save_secrets, Saved};

/// The charge `c-held` is held, and the payment `known/1`.
const HELD_SQL: &str = "SELECT $1::text <> '' AND $2::text = 'a' AND $3::text = 'live' \
                        AND (coalesce($4::text, '') = 'c-held' OR $5::text = 'known/1')";

struct World {
    pool: PgPool,
    provider: &'static str,
    app: Router,
}

/// A provider of its own that is armed for the account `a`.
async fn world(pool: PgPool, held_charge: &'static str) -> World {
    let registry = registry(&pool, KEK_A, false).await;
    let provider = registry.kinds[0].name();
    let secrets = set(account("a", Mode::Live), &["key", "hook"]);
    let (kek, open) = (registry.kek.as_ref().unwrap(), registry.open_elsewhere);
    let saved = save_secrets(&pool, kek, provider, &secrets, None, "ann", open).await;
    assert_eq!(saved.unwrap(), Saved::Done);
    let app = router(Arc::new(Webhooks {
        registry: Arc::new(registry),
        held_charge,
    }));
    World { pool, provider, app }
}

impl World {
    async fn post(&self, provider: &str, secret: &str, body: Vec<u8>) -> (u16, String) {
        let request = Request::post(format!("/payments/webhooks/{provider}"))
            .header(HOOK_HEADER, secret)
            .body(Body::from(body))
            .unwrap();
        let answer = self.app.clone().oneshot(request).await.unwrap();
        let status = answer.status().as_u16();
        let text = to_bytes(answer.into_body(), 10_000).await.unwrap();
        (status, String::from_utf8(text.to_vec()).unwrap())
    }

    async fn tell(&self, event_id: &str, fact: &WebhookFact) -> u16 {
        self.post(self.provider, "hook-of-a", told(event_id, fact)).await.0
    }

    /// The events kept, with their account, mode and fact.
    async fn kept(&self) -> Vec<(String, String, String, Value)> {
        let rows: Vec<(String, String, String, String)> = sqlx::query_as(
            "SELECT event_id, account, mode, fact::text FROM payments.webhook_facts WHERE provider = $1 ORDER BY event_id",
        )
        .bind(self.provider)
        .fetch_all(&self.pool)
        .await
        .unwrap();
        let read = |fact: String| serde_json::from_str(&fact).unwrap();
        rows.into_iter().map(|(e, a, m, f)| (e, a, m, read(f))).collect()
    }

    async fn kept_ids(&self) -> Vec<String> {
        self.kept().await.into_iter().map(|row| row.0).collect()
    }
}

fn charge(payment_ref: &str, charge_id: Option<&str>) -> WebhookFact {
    WebhookFact::Charge(HeldCharge {
        payment_ref: payment_ref.into(),
        charge_id: charge_id.map(str::to_owned),
        amount: 1299,
        currency: "PLN".into(),
        state: ChargeState::Declined(DeclineReason::NoFunds),
    })
}

fn refund(payment_ref: &str) -> WebhookFact {
    WebhookFact::Refund(HeldRefund {
        refund_ref: "r1".into(),
        refund_id: None,
        payment_ref: payment_ref.into(),
        amount: 500,
        currency: "PLN".into(),
        state: RefundState::Made,
    })
}

fn dispute(payment_ref: &str) -> WebhookFact {
    WebhookFact::Dispute(HeldDispute {
        dispute_ref: "d1".into(),
        payment_ref: payment_ref.into(),
        amount: 1299,
        currency: "PLN".into(),
        state: DisputeState::Opened,
    })
}

fn saving() -> WebhookFact {
    WebhookFact::Saving {
        saving_ref: "s1".into(),
    }
}

#[tokio::test]
async fn a_webhook_that_is_not_the_providers_is_refused_and_leaves_nothing() {
    let Some(pool) = test_pool().await else { return };
    let w = world(pool, HELD_CHARGE_SQL).await;
    let good = told("e1", &saving());
    let (status, text) = w.post(w.provider, "hook-of-b", good.clone()).await;
    assert_eq!((status, text.as_str()), (400, "bad signature"));
    assert_eq!(w.post("nobody", "hook-of-a", good.clone()).await.0, 404);
    // Read whole, it would be refused for its signature.
    let long = vec![b' '; MAX_WEBHOOK_BYTES + 1];
    assert_eq!(w.post(w.provider, "wrong", long).await.0, 413);
    let unread = json!({"event_id": "e2", "fact": "of another kind"}).to_string();
    assert_eq!(w.post(w.provider, "hook-of-a", unread.into_bytes()).await.0, 200);

    sqlx::query("DELETE FROM payments.secrets WHERE provider = $1")
        .bind(w.provider)
        .execute(&w.pool)
        .await
        .unwrap();
    let not_armed = w.post(w.provider, "hook-of-a", good).await.0;
    assert_eq!(not_armed, 503, "it is sent again once the secrets are there");
    assert_eq!(w.kept_ids().await, Vec::<String>::new());
}

#[tokio::test]
async fn an_event_is_kept_once_as_what_it_told_with_its_account() {
    let Some(pool) = test_pool().await else { return };
    let w = world(pool, HELD_CHARGE_SQL).await;
    let (first, second) = (saving(), saving());
    let both = tokio::join!(w.tell("e1", &first), w.tell("e1", &second));
    assert_eq!(both, (200, 200));
    let removed = WebhookFact::MethodRemoved {
        method_ref: "m1".into(),
    };
    assert_eq!(w.tell("e1", &removed).await, 200);
    assert_eq!(w.tell("e2", &removed).await, 200);
    let payout = WebhookFact::Payout(HeldPayout {
        payout_ref: "po1".into(),
        net: -5,
        currency: "PLN".into(),
        arrives_at: 1,
        state: PayoutState::Ready,
        by_hand: false,
    });
    assert_eq!(w.tell("e3", &payout).await, 200);
    let row = |id: &str, fact: Value| (id.to_owned(), "a".to_owned(), "live".to_owned(), fact);
    assert_eq!(
        w.kept().await,
        [
            row("e1", json!({"saving": {"saving_ref": "s1"}})),
            row("e2", json!({"method_removed": {"method_ref": "m1"}})),
            row(
                "e3",
                json!({"payout": {"payout_ref": "po1", "net": -5, "currency": "PLN", "arrives_at": 1, "state": "ready",
                                  "by_hand": false}}),
            ),
        ]
    );
}

/// A reference of no known form makes the provider of the tests panic when it is asked.
#[tokio::test]
async fn a_payment_that_is_held_is_kept_and_asked_about_only_when_its_reference_is_not_known() {
    let Some(pool) = test_pool().await else { return };
    let w = world(pool, HELD_SQL).await;
    for (id, fact) in [
        ("1-charge", charge("unasked/1", Some("c-held"))),
        ("2-charge", charge("known/1", None)),
        ("3-refund", refund("known/1")),
        ("4-refund", refund("marked/c-held")),
        ("5-dispute", dispute("marked/c-held")),
    ] {
        assert_eq!(w.tell(id, &fact).await, 200, "{id}");
    }
    let ids = ["1-charge", "2-charge", "3-refund", "4-refund", "5-dispute"];
    assert_eq!(w.kept_ids().await, ids);
}

#[tokio::test]
async fn an_unknown_payment_is_received_and_not_kept_and_in_doubt_it_is_asked_for_again() {
    let Some(pool) = test_pool().await else { return };
    for held in [HELD_CHARGE_SQL, HELD_SQL] {
        let w = world(pool.clone(), held).await;
        for (fact, status) in [
            (charge("unasked/2", None), 200),
            (charge("unasked/2", Some("c-elsewhere")), 200),
            (refund("plain/1"), 200),
            (dispute("plain/1"), 200),
            (refund("marked/c-elsewhere"), 200),
            (refund("missing/1"), 503),
            (refund("refused/1"), 503),
            (dispute("away/1"), 503),
        ] {
            assert_eq!(w.tell("e", &fact).await, status, "{fact:?}");
        }
        assert_eq!(w.kept_ids().await, Vec::<String>::new());
    }
}

#[tokio::test]
async fn a_provider_that_does_not_answer_holds_the_webhook_for_five_seconds() {
    let Some(pool) = test_pool().await else { return };
    let w = world(pool, HELD_CHARGE_SQL).await;
    let answer = tokio::time::timeout(ASK_TIMEOUT * 2, w.tell("e", &refund("silent/1"))).await;
    assert_eq!(answer, Ok(503));
    assert_eq!(w.kept_ids().await, Vec::<String>::new());
}

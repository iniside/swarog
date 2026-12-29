use std::sync::Mutex;

use serde_json::{json, Value};
use testdb::test_pool;

use super::*;
use crate::border::*;
use crate::test_support::{migrated, unique};

type Answers = Vec<Result<Taken, Error>>;

/// Writes a mark with every fact it is given and answers from the list, in the end always `Done`.
struct Script {
    answers: Mutex<Answers>,
    given: Mutex<Vec<KeptFact>>,
    /// Whether the fact is claimed again by somebody else while it is taken.
    outrun: bool,
}

#[async_trait]
impl TakeFact for Script {
    async fn take_on(&self, conn: &mut PgConnection, kept: &KeptFact) -> Result<Taken, Error> {
        sqlx::query("INSERT INTO payments.purged_users (user_id) VALUES ($1 || '/' || $2)")
            .bind(&kept.provider)
            .bind(kept.attempts.to_string())
            .execute(&mut *conn)
            .await
            .unwrap();
        if self.outrun {
            sqlx::query("UPDATE payments.webhook_facts SET attempts = attempts + 1 WHERE provider = $1")
                .bind(&kept.provider)
                .execute(&mut *conn)
                .await
                .unwrap();
        }
        self.given.lock().unwrap().push(kept.clone());
        self.answers.lock().unwrap().pop().unwrap_or(Ok(Taken::Done))
    }
}

struct World {
    facts: Facts,
    script: Arc<Script>,
    provider: &'static str,
}

/// A provider of its own. `answers` are given in turn.
async fn world(pool: PgPool, mut answers: Answers, outrun: bool) -> World {
    migrated(&pool).await;
    let provider: &'static str = Box::leak(unique(&pool).await.into_boxed_str());
    answers.reverse();
    let script = Arc::new(Script {
        answers: Mutex::new(answers),
        given: Mutex::default(),
        outrun,
    });
    let facts = Facts {
        pool,
        providers: vec![provider],
        taking: script.clone(),
    };
    World {
        facts,
        script,
        provider,
    }
}

fn account() -> ProviderAccount {
    ProviderAccount {
        id: "a".into(),
        mode: Mode::Live,
    }
}

fn saving() -> WebhookFact {
    WebhookFact::Saving {
        saving_ref: "s1".into(),
    }
}

impl World {
    async fn keep(&self, event_id: &str) {
        let event = WebhookEvent {
            event_id: event_id.into(),
            fact: saving(),
        };
        assert!(keep(&self.facts.pool, self.provider, &account(), &event).await.unwrap());
    }

    async fn run(&self, sql: &'static str) {
        sqlx::query(sql)
            .bind(self.provider)
            .execute(&self.facts.pool)
            .await
            .unwrap();
    }

    /// Whether it is done, the seconds to the next try, and what it waits for.
    async fn state(&self) -> (bool, f64, Option<String>) {
        sqlx::query_as(
            "SELECT done_at IS NOT NULL, extract(epoch FROM next_attempt_at - now())::float8, waits_for \
               FROM payments.webhook_facts WHERE provider = $1",
        )
        .bind(self.provider)
        .fetch_one(&self.facts.pool)
        .await
        .unwrap()
    }

    /// The marks that stayed, by the try that wrote them.
    async fn effects(&self) -> Vec<String> {
        sqlx::query_scalar(
            "SELECT split_part(user_id, '/', 2) FROM payments.purged_users WHERE user_id LIKE $1 || '/%' ORDER BY 1",
        )
        .bind(self.provider)
        .fetch_all(&self.facts.pool)
        .await
        .unwrap()
    }

    fn given(&self) -> usize {
        self.script.given.lock().unwrap().len()
    }
}

/// The effect stays, and the fact is given again; without the lease neither.
#[tokio::test]
async fn a_fact_that_waits_for_an_end_keeps_its_effect() {
    let Some(pool) = test_pool().await else { return };
    for outrun in [false, true] {
        let w = world(pool.clone(), vec![Ok(Taken::Until("open".into()))], outrun).await;
        w.keep("e1").await;
        assert_eq!(w.facts.work_off(10).await.unwrap(), 1);
        assert_eq!(w.effects().await.len(), usize::from(!outrun));
        let (done, _, why) = w.state().await;
        assert_eq!((done, why.as_deref()), (false, (!outrun).then_some("open")));
    }
}

const DUE_NOW: &str = "UPDATE payments.webhook_facts SET next_attempt_at = now() WHERE provider = $1";

#[tokio::test]
async fn a_fact_waits_with_growing_pauses_until_it_is_taken_and_then_has_its_effect_once() {
    let Some(pool) = test_pool().await else { return };
    let answers = vec![Ok(Taken::NotYet("nobody".into())), Err(Error::internal("broken"))];
    let w = world(pool, answers, false).await;
    w.keep("e1").await;

    assert_eq!(w.facts.work_off(10).await.unwrap(), 1, "it is not given twice at once");
    let (done, pause, why) = w.state().await;
    assert!(
        !done && pause <= 1.0 && why.as_deref() == Some("nobody"),
        "{pause} {why:?}"
    );
    w.run("UPDATE payments.webhook_facts SET next_attempt_at = now(), attempts = 9 WHERE provider = $1")
        .await;
    assert_eq!(w.facts.work_off(10).await.unwrap(), 1);
    let (done, pause, why) = w.state().await;
    assert!(!done && (500.0..=512.0).contains(&pause), "{pause}");
    assert_eq!(why.as_deref(), Some("broken"));
    assert_eq!(
        w.effects().await,
        Vec::<String>::new(),
        "nothing of a try that failed stays"
    );

    w.run(DUE_NOW).await;
    assert_eq!(w.facts.work_off(10).await.unwrap(), 1);
    assert_eq!((w.state().await.0, w.state().await.2), (true, None));
    w.run(DUE_NOW).await;
    assert_eq!(w.facts.work_off(10).await.unwrap(), 0);
    assert_eq!(w.effects().await, ["11"]);
    let last = w.script.given.lock().unwrap().last().cloned().unwrap();
    let expected = KeptFact {
        provider: w.provider.into(),
        account: account(),
        event_id: "e1".into(),
        fact: saving(),
        attempts: 11,
    };
    assert_eq!(last, expected);
    assert_eq!(
        [pause_secs(1), pause_secs(12), pause_secs(i32::MAX)],
        [1.0, 2048.0, 3600.0]
    );
}

#[tokio::test]
async fn two_workers_share_the_facts_and_one_that_lost_its_lease_has_no_effect() {
    let Some(pool) = test_pool().await else { return };
    let w = world(pool.clone(), Vec::new(), false).await;
    for id in ["e1", "e2", "e3", "e4"] {
        w.keep(id).await;
    }
    // The marks name the try, so each fact has numbers of its own.
    sqlx::query("UPDATE payments.webhook_facts SET attempts = right(event_id, 1)::integer * 10 WHERE provider = $1")
        .bind(w.provider)
        .execute(&pool)
        .await
        .unwrap();
    let (one, two) = tokio::join!(w.facts.work_off(10), w.facts.work_off(10));
    assert_eq!(one.unwrap() + two.unwrap(), 4);
    assert_eq!(w.effects().await, ["11", "21", "31", "41"]);

    let late = world(pool, Vec::new(), true).await;
    late.keep("e1").await;
    assert_eq!(late.facts.work_off(10).await.unwrap(), 1);
    assert_eq!(late.given(), 1);
    let (done, pause, _) = late.state().await;
    assert!(!done && pause > 50.0, "it is left to the lease: {pause}");
    assert_eq!(late.effects().await, Vec::<String>::new());
}

#[tokio::test]
async fn a_fact_no_part_of_this_version_keeps_or_can_read_waits() {
    let Some(pool) = test_pool().await else { return };
    let w = world(pool.clone(), Vec::new(), false).await;
    let dispute = HeldDispute {
        dispute_ref: "d1".into(),
        payment_ref: "p1".into(),
        amount: 100,
        currency: "PLN".into(),
        state: DisputeState::Opened,
    };
    let event = WebhookEvent {
        event_id: "e1".into(),
        fact: WebhookFact::Dispute(dispute),
    };
    assert!(keep(&pool, w.provider, &account(), &event).await.unwrap());
    let facts = Facts {
        pool,
        providers: vec![w.provider],
        taking: Arc::new(Taking {
            bus: Arc::new(bus::Bus::new()),
        }),
    };
    assert_eq!(facts.work_off(10).await.unwrap(), 1);
    let (done, _, why) = w.state().await;
    assert_eq!(
        (done, why.as_deref()),
        (false, Some("no charge that was paid has its payment"))
    );

    w.run("UPDATE payments.webhook_facts SET next_attempt_at = now(), fact = '{\"payout\": {}}' WHERE provider = $1")
        .await;
    assert_eq!(w.facts.work_off(10).await.unwrap(), 1);
    let (done, _, why) = w.state().await;
    assert!(
        !done && why.as_ref().is_some_and(|w| w.contains("cannot read it")),
        "{why:?}"
    );
    assert_eq!(w.given(), 0);
}

#[tokio::test]
async fn facts_are_deleted_after_ninety_days_but_no_paid_payment_that_waits() {
    let Some(pool) = test_pool().await else { return };
    let w = world(pool.clone(), Vec::new(), false).await;
    for id in [
        "89-done",
        "89-waits",
        "91-done",
        "91-waits",
        "91-paid-done",
        "91-paid-waits",
    ] {
        w.keep(id).await;
    }
    w.run(
        "UPDATE payments.webhook_facts SET fact = '{\"charge\": {\"state\": \"succeeded\"}}' \
          WHERE provider = $1 AND event_id LIKE '91-paid%'",
    )
    .await;
    w.run(
        "UPDATE payments.webhook_facts SET received_at = now() - make_interval(days => left(event_id, 2)::integer), \
                done_at = CASE WHEN event_id LIKE '%done' THEN now() END WHERE provider = $1",
    )
    .await;
    w.facts.empty_old().await.unwrap();
    let left: Vec<String> =
        sqlx::query_scalar("SELECT event_id FROM payments.webhook_facts WHERE provider = $1 ORDER BY 1")
            .bind(w.provider)
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(left, ["89-done", "89-waits", "91-paid-waits"]);
}

/// Facts are read by other versions of the module for 90 days.
#[test]
fn the_stored_form_of_a_fact_stays() {
    let (payment_ref, currency) = ("p".to_owned(), "PLN".to_owned());
    let charge = |state| {
        WebhookFact::Charge(HeldCharge {
            payment_ref: payment_ref.clone(),
            charge_id: Some("c".into()),
            amount: 1299,
            currency: currency.clone(),
            state,
        })
    };
    let charged = |state: Value| json!({"charge": {"payment_ref": "p", "charge_id": "c", "amount": 1299, "currency": "PLN", "state": state}});
    let refund = WebhookFact::Refund(HeldRefund {
        refund_ref: "r".into(),
        refund_id: None,
        payment_ref: payment_ref.clone(),
        amount: 1,
        currency: currency.clone(),
        state: RefundState::Failed,
    });
    let dispute = WebhookFact::Dispute(HeldDispute {
        dispute_ref: "d".into(),
        payment_ref: payment_ref.clone(),
        amount: 1,
        currency: currency.clone(),
        state: DisputeState::Won,
    });
    for (fact, stored) in [
        (charge(ChargeState::NeedsCustomer), charged(json!("needs_customer"))),
        (
            charge(ChargeState::Declined(DeclineReason::NoFunds)),
            charged(json!({"declined": "no_funds"})),
        ),
        (
            refund,
            json!({"refund": {"refund_ref": "r", "refund_id": null, "payment_ref": "p", "amount": 1, "currency": "PLN", "state": "failed"}}),
        ),
        (
            dispute,
            json!({"dispute": {"dispute_ref": "d", "payment_ref": "p", "amount": 1, "currency": "PLN", "state": "won"}}),
        ),
    ] {
        assert_eq!(serde_json::to_value(&fact).unwrap(), stored);
        assert_eq!(serde_json::from_value::<WebhookFact>(stored).unwrap(), fact);
    }
}

/// The label of a card goes with the account, so it stays in no fact that was taken.
#[tokio::test]
async fn a_taken_fact_keeps_no_label_of_a_card() {
    let Some(pool) = test_pool().await else { return };
    let w = world(pool.clone(), vec![Ok(Taken::NotYet("nobody".into()))], false).await;
    let card = CardLabel {
        brand: "visa".into(),
        last_four: "4242".into(),
        expiry_month: 8,
        expiry_year: 2031,
    };
    let method_ref = "pm_1".into();
    let fact = WebhookFact::MethodUpdated { method_ref, card };
    let event_id = "e1".into();
    let event = WebhookEvent { event_id, fact };
    assert!(keep(&pool, w.provider, &account(), &event).await.unwrap());
    let kept = async || -> Value {
        let fact = sqlx::query_scalar::<_, String>("SELECT fact::text FROM payments.webhook_facts WHERE provider = $1");
        let fact = fact.bind(w.provider).fetch_one(&pool).await.unwrap();
        serde_json::from_str(&fact).unwrap()
    };
    w.facts.work_off(1).await.unwrap();
    assert_eq!(
        kept().await["method_updated"]["card"]["last_four"],
        "4242",
        "not taken yet"
    );
    w.run(DUE_NOW).await;
    w.facts.work_off(1).await.unwrap();
    assert_eq!(w.script.given.lock().unwrap()[1].fact, event.fact);
    assert_eq!(kept().await, json!({"method_updated": {"method_ref": "pm_1"}}));
}

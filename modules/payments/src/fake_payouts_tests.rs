//! The pretended payouts over the test database. Payouts take every pretended payment of the database, so the
//! tests that make one run one after another, and each looks only at what it made itself.

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use controlplane::{InvokeCall, InvokeOutcome, Provider, Role};
use opsapi::Status;
use sqlx::PgPool;
use testdb::test_pool;
use tokio::sync::{Mutex, MutexGuard};

use super::*;
use crate::admin::payouts_page::{FIELD_STRAY, MAKE};
use crate::admin::PaymentsAdmin;
use crate::border::*;
use crate::charges::Charging;
use crate::payouts::{told, Payouts};
use crate::registry::tests::{account, kek, set, KEK_A};
use crate::registry::{Kind, NoAccount, SecretField};
use crate::secrets::{load_secrets, save_secrets, SealedSet};
use crate::test_support::{bus, migrated, someone_waits, unique};

static ONE_AT_A_TIME: Mutex<()> = Mutex::const_new(());

const SECRET: &str = "sixteen-letters!";

struct World {
    pool: PgPool,
    provider: Pretended,
    registry: Registry,
    _alone: MutexGuard<'static, ()>,
}

/// The pretended provider armed, with nothing left to pay out.
async fn world(pool: &PgPool) -> World {
    let alone = ONE_AT_A_TIME.lock().await;
    migrated(pool).await;
    let registry = Registry::built_in(pool.clone(), Some(kek(KEK_A)));
    let key = registry.kek.as_ref().unwrap();
    let seen = load_secrets(pool, key, FAKE).await.unwrap().map(|s| s.version);
    let mut secrets = set(account("pretended", Mode::Test), &[]);
    secrets.secrets.insert("webhook_secret".into(), SECRET.into());
    save_secrets(pool, key, FAKE, &secrets, seen, "ann", registry.open_elsewhere)
        .await
        .unwrap();
    while !pretend(&registry, &[], false).await.unwrap().is_empty() {}
    World {
        pool: pool.clone(),
        provider: Pretended::new(pool.clone(), SECRET),
        registry,
        _alone: alone,
    }
}

fn handed(kind: HandedKind, payment_ref: &str, refund_ref: Option<&str>, amount: i64) -> Handed {
    Handed {
        kind,
        payment_ref: payment_ref.into(),
        refund_ref: refund_ref.map(Into::into),
        amount,
        currency: "PLN".into(),
    }
}

impl World {
    async fn press(&self, items: &[Handed], stray: bool) -> Vec<String> {
        pretend(&self.registry, items, stray).await.unwrap()
    }

    /// All lines of a payout, page by page.
    async fn lines(&self, payout: &str) -> Vec<PayoutLine> {
        let mut lines = Vec::new();
        let mut after = None;
        loop {
            let page = self.provider.payout_page(payout, after.as_deref()).await.unwrap();
            assert!(page.lines.len() <= PAGE && !page.lines.is_empty());
            lines.extend(page.lines);
            after = page.next;
            if after.is_none() {
                return lines;
            }
        }
    }

    async fn payout_of(&self, payment_ref: &str) -> String {
        sqlx::query_scalar("SELECT payout_ref FROM payments.fake_payout_lines WHERE payment_ref = $1 LIMIT 1")
            .bind(payment_ref)
            .fetch_one(&self.pool)
            .await
            .unwrap()
    }

    /// The lines of all payouts that name the payment.
    async fn paid_out(&self, payment_ref: &str) -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM payments.fake_payout_lines WHERE payment_ref = $1")
            .bind(payment_ref)
            .fetch_one(&self.pool)
            .await
            .unwrap()
    }

    /// A paid pretended charge of this module's own.
    async fn charged(&self, amount: i64) -> HeldCharge {
        let saving = SavingRequest {
            saving_id: unique(&self.pool).await,
            customer_ref: None,
            email: "ann@example.test".into(),
            return_url: "https://shop.test/".into(),
            language: "en".into(),
        };
        let page = self.provider.start_saving(&saving).await.unwrap();
        sqlx::query("SELECT payments.fake_finish_saving($1, 'saved', 'good')")
            .bind(&page.saving_ref)
            .execute(&self.pool)
            .await
            .unwrap();
        let SavingState::Saved(method) = self.provider.saving_state(&page.saving_ref).await.unwrap() else {
            panic!("not saved");
        };
        let request = ChargeRequest {
            charge_id: unique(&self.pool).await,
            customer_ref: method.customer_ref,
            method_ref: method.method_ref,
            amount,
            currency: "PLN".into(),
            statement: "BOX".into(),
        };
        self.provider.charge(&request).await.unwrap()
    }

    /// The webhook that told of the payout, as the route reads it.
    async fn webhook_of(&self, payout: &str) -> HeldPayout {
        let id: String = sqlx::query_scalar(
            "SELECT id FROM payments.fake_events WHERE kind = 'payout' AND data ->> 'payout_ref' = $1",
        )
        .bind(payout)
        .fetch_one(&self.pool)
        .await
        .unwrap();
        let body: String = sqlx::query_scalar(
            "SELECT jsonb_build_object('id', id, 'kind', kind, 'data', data)::text FROM payments.fake_events \
              WHERE id = $1",
        )
        .bind(&id)
        .fetch_one(&self.pool)
        .await
        .unwrap();
        let signed = self.provider.sign(id, body.into_bytes(), now_secs());
        let event = self.provider.read_webhook(&signed.headers, &signed.body).unwrap();
        match event.unwrap().fact {
            WebhookFact::Payout(held) => held,
            other => panic!("{other:?}"),
        }
    }
}

fn now_secs() -> u64 {
    std::time::UNIX_EPOCH.elapsed().unwrap().as_secs()
}

#[tokio::test]
async fn a_payment_is_paid_out_once_however_often_it_is_handed_over() {
    let Some(pool) = test_pool().await else { return };
    let w = world(&pool).await;
    let (sale, back) = (unique(&pool).await, unique(&pool).await);
    let items = [
        handed(HandedKind::Payment, &sale, None, 1000),
        handed(HandedKind::Payment, &sale, None, 1000),
        handed(HandedKind::Refund, &sale, Some(&back), 400),
    ];
    w.press(&items, false).await;
    let payout = w.payout_of(&sale).await;
    // Other tests pay meanwhile, so more than these can be in it.
    let lines = w.lines(&payout).await;
    let mine = lines.iter().filter(|l| l.payment_ref.as_deref() == Some(sale.as_str()));
    let mut nets: Vec<(PayoutLineKind, i64, i64, i64)> = mine.map(|l| (l.kind, l.amount, l.fee, l.net)).collect();
    nets.sort_by_key(|n| n.1);
    assert_eq!(
        nets,
        [
            (PayoutLineKind::Refund, -400, 0, -400),
            (PayoutLineKind::Payment, 1000, 15, 985)
        ]
    );
    assert_eq!(
        w.webhook_of(&payout).await.net,
        lines.iter().map(|l| l.net).sum::<i64>()
    );
    // The answer was lost: the same is handed over again, with one more sale.
    let more = unique(&pool).await;
    let again = [
        items[0].clone(),
        items[2].clone(),
        handed(HandedKind::Payment, &more, None, 200),
    ];
    w.press(&again, false).await;
    assert_ne!(w.payout_of(&more).await, payout);
    w.press(&again, false).await;
    assert_eq!((w.paid_out(&sale).await, w.paid_out(&more).await), (2, 1));
}

#[tokio::test]
async fn nothing_left_makes_no_payout_also_with_the_line_that_fits_nothing() {
    let Some(pool) = test_pool().await else { return };
    let w = world(&pool).await;
    // A snapshot of its own, so what other tests pay meanwhile is not there.
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
        .execute(&mut *tx)
        .await
        .unwrap();
    let mut made = String::new();
    while made != "[]" {
        made = sqlx::query_scalar("SELECT payments.fake_pay_out('[]', false)::text")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    }
    let with_stray: String = sqlx::query_scalar("SELECT payments.fake_pay_out('[]', true)::text")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert_eq!(with_stray, "[]");
    tx.rollback().await.unwrap();
    drop(w);
}

#[tokio::test]
async fn of_two_presses_at_once_one_takes_the_sale() {
    let Some(pool) = test_pool().await else { return };
    let w = world(&pool).await;
    let sale = unique(&pool).await;
    let items = serde_json::to_string(&[handed(HandedKind::Payment, &sale, None, 500)]).unwrap();
    let mut first = pool.begin().await.unwrap();
    sqlx::query("SELECT payments.fake_pay_out($1::jsonb, false)")
        .bind(&items)
        .execute(&mut *first)
        .await
        .unwrap();
    let second = {
        let (pool, items) = (pool.clone(), items.clone());
        tokio::spawn(async move {
            sqlx::query("SELECT payments.fake_pay_out($1::jsonb, false)")
                .bind(items)
                .execute(&pool)
                .await
        })
    };
    someone_waits(&mut first).await;
    first.commit().await.unwrap();
    second.await.unwrap().unwrap();
    assert_eq!(w.paid_out(&sale).await, 1);
}

#[tokio::test]
async fn own_charges_and_refunds_are_in_the_payout_with_the_handed_ones_in_pages() {
    let Some(pool) = test_pool().await else { return };
    let w = world(&pool).await;
    let own = w.charged(10_000).await;
    let refund = w
        .provider
        .refund(&RefundRequest {
            refund_id: unique(&pool).await,
            payment_ref: own.payment_ref.clone(),
            amount: 2_500,
            currency: "PLN".into(),
        })
        .await
        .unwrap();
    let mut items = Vec::new();
    for _ in 0..PAGE + 5 {
        items.push(handed(HandedKind::Payment, &unique(&pool).await, None, 100));
    }
    w.press(&items, true).await;
    let payout = w.payout_of(&own.payment_ref).await;
    let lines = w.lines(&payout).await;
    // Other tests pay meanwhile, so more than these can be in it.
    let of_own: Vec<_> = lines
        .iter()
        .filter(|l| l.payment_ref.as_deref() == Some(&own.payment_ref))
        .collect();
    assert_eq!(of_own.len(), 2);
    for line in &of_own {
        assert_eq!(line.charge_id, own.charge_id);
    }
    let paid = of_own.iter().find(|l| l.kind == PayoutLineKind::Payment).unwrap();
    assert_eq!((paid.amount, paid.fee, paid.net), (10_000, 150, 9_850));
    let given = of_own.iter().find(|l| l.kind == PayoutLineKind::Refund).unwrap();
    assert_eq!(
        (given.amount, given.net, given.refund_ref.as_deref()),
        (-2_500, -2_500, Some(refund.refund_ref.as_str()))
    );
    assert_eq!((given.own_amount, paid.own_amount), (Some(2_500), Some(10_000)));
    assert!(lines.iter().all(|l| l.own_amount == Some(l.amount.abs())));
    let stray: Vec<_> = lines
        .iter()
        .filter(|l| l.payment_ref.as_deref().unwrap().starts_with("ppay_nobody_"))
        .collect();
    assert_eq!(stray.len(), 1);
    assert_eq!((stray[0].net, stray[0].charge_id.as_deref()), (1000, None));
    let net: i64 = lines.iter().map(|l| l.net).sum();
    let held = w.webhook_of(&payout).await;
    assert_eq!((held.net, held.state), (net, PayoutState::Ready));
    // Late in its second, which is still the second it is told and listed with.
    sqlx::query("UPDATE payments.fake_payouts SET created_at = date_trunc('second', created_at) + interval '900 ms' WHERE ref = $1")
        .bind(&held.payout_ref)
        .execute(&pool)
        .await
        .unwrap();
    let mut after = None;
    loop {
        let listed = w
            .provider
            .list_payouts(held.arrives_at, after.as_deref())
            .await
            .unwrap();
        if listed.payouts.contains(&held) {
            break;
        }
        after = Some(listed.next.expect("the payout is listed"));
    }

    // The reading of the module takes it to the end.
    let name: &'static str = Box::leak(unique(&pool).await.into_boxed_str());
    let reading = Payouts {
        registry: Arc::new(Registry {
            kinds: vec![Arc::new(Reads {
                name,
                pool: pool.clone(),
            })],
            ..Registry::built_in(pool.clone(), Some(kek(KEK_A)))
        }),
        bus: bus(&pool).await,
    };
    let at = account("pretended", Mode::Test);
    let mut secrets = set(at.clone(), &[]);
    secrets.secrets.insert("webhook_secret".into(), SECRET.into());
    let (key, open) = (reading.registry.kek.as_ref().unwrap(), reading.registry.open_elsewhere);
    save_secrets(&pool, key, name, &secrets, None, "ann", open)
        .await
        .unwrap();
    let mut tx = pool.begin().await.unwrap();
    assert!(told(&mut tx, &reading.bus, name, &at, &held).await.unwrap());
    tx.commit().await.unwrap();
    reading.read_due(20).await.unwrap();
    let stands: (String, i64) = sqlx::query_as(
        "SELECT p.state, count(l.line_ref) FROM payments.payouts p \
           JOIN payments.payout_lines l ON l.payout_id = p.id WHERE p.provider = $1 GROUP BY p.state",
    )
    .bind(name)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(stands, ("closed".to_owned(), lines.len() as i64));
}

/// The pretended provider under a name of its own, so what it reads is kept apart.
struct Reads {
    name: &'static str,
    pool: PgPool,
}

#[async_trait]
impl Kind for Reads {
    fn name(&self) -> &'static str {
        self.name
    }

    fn label(&self) -> &'static str {
        "Reads"
    }

    fn pretended(&self) -> bool {
        true
    }

    fn secrets(&self) -> &'static [SecretField] {
        &[]
    }

    async fn account_of(&self, _: &BTreeMap<String, String>) -> Result<ProviderAccount, NoAccount> {
        Ok(account("pretended", Mode::Test))
    }

    fn connect(&self, _: &SealedSet) -> Option<Arc<dyn PaymentProvider>> {
        Some(Arc::new(Pretended::new(self.pool.clone(), SECRET)))
    }
}

#[tokio::test]
async fn an_unarmed_provider_and_what_cannot_be_paid_out_make_nothing() {
    let Some(pool) = test_pool().await else { return };
    let w = world(&pool).await;
    let sale = unique(&pool).await;
    let unarmed = Registry::built_in(pool.clone(), None);
    let item = handed(HandedKind::Payment, &sale, None, 100);
    let refused = pretend(&unarmed, std::slice::from_ref(&item), true).await.unwrap_err();
    assert_eq!(refused.status, Status::Unavailable);
    let bad = [
        handed(HandedKind::Refund, &sale, None, 100),
        handed(HandedKind::Payment, &sale, Some("of a refund"), 100),
        handed(HandedKind::Payment, &sale, None, 0),
        handed(HandedKind::Payment, "", None, 100),
        Handed {
            currency: "pln".into(),
            ..item.clone()
        },
    ];
    for wrong in bad {
        let refused = pretend(&w.registry, &[item.clone(), wrong], false).await.unwrap_err();
        assert_eq!(refused.status, Status::Invalid);
    }
    let many = vec![item; MAX_HANDED + 1];
    let refused = pretend(&w.registry, &many, false).await.unwrap_err();
    assert_eq!(refused.status, Status::Invalid);
    assert_eq!(w.paid_out(&sale).await, 0);
}

#[tokio::test]
async fn the_button_of_the_admin_page_pays_out_what_is_left() {
    let Some(pool) = test_pool().await else { return };
    let w = world(&pool).await;
    let own = w.charged(700).await;
    let registry = Arc::new(Registry::built_in(pool.clone(), Some(kek(KEK_A))));
    let charging = Charging::new(registry.clone(), Arc::new(bus::Bus::new()));
    let admin = PaymentsAdmin::new(registry, Arc::new(charging));
    let manifest = Provider::manifest(&admin);
    let button = manifest.actions.iter().find(|a| a.id == MAKE).unwrap();
    assert_eq!(button.min_role, Role::Operator);
    let call = |stray: &str| InvokeCall {
        module: "payments".into(),
        action: MAKE.into(),
        entity: None,
        input: BTreeMap::from([(FIELD_STRAY.to_owned(), stray.to_owned())]),
        expected_revision: None,
        reason: None,
        operator: "ann".into(),
        item: None,
        items: Vec::new(),
        request_id: None,
    };
    let refused = admin.invoke(call("maybe")).await.unwrap();
    assert!(matches!(refused, InvokeOutcome::FieldErrors(_)));
    assert_eq!(w.paid_out(&own.payment_ref).await, 0);
    let made = admin.invoke(call("no")).await.unwrap();
    assert!(matches!(made, InvokeOutcome::Ok { .. }), "{made:?}");
    assert_eq!(w.paid_out(&own.payment_ref).await, 1);
}

//! Probes for `tools/conformance`: each drives the module against a pool that cannot connect.

use std::collections::BTreeMap;
use std::sync::Arc;

use accountsapi::{Contacts, UserContact};
use async_trait::async_trait;
use controlplane::{InvokeCall, Provider};
use opsapi::{Error, Identity, Status};
use paymentsapi::{
    Charges, Handed, HandedKind, Interval, IntervalUnit, Methods, NewCharge, NewPage, NewSchedule, Pages, Payouts,
    Schedules,
};

use crate::admin::{set_secrets, PaymentsAdmin};
use crate::charges::Charging;
use crate::fake::{FAKE, WEBHOOK_SECRET};
use crate::pages::Paging;
use crate::payout_lookup::PayoutLookup;
use crate::registry::Registry;
use crate::savings::Savings;
use crate::schedules::Scheduling;

/// The byte cap the provider applies to every `cp.invoke` input value.
pub const CP_INVOKE_INPUT_VALUE_BYTES: usize = controlplane::MAX_INPUT_VALUE_BYTES;

const DEAD_DSN: &str = "postgres://gamebackend:gamebackend@127.0.0.1:1/gamebackend?sslmode=disable";

/// Knows somebody who may save a method, or does not answer.
struct Accounts {
    answers: bool,
}

#[async_trait]
impl Contacts for Accounts {
    async fn contact_of(&self, _user_id: String) -> Result<UserContact, Error> {
        if !self.answers {
            return Err(Error::unavailable("peer offline"));
        }
        Ok(UserContact::Address {
            email: "a@shop.example".into(),
            verified: true,
            language: String::new(),
            guest: Some(false),
        })
    }
}

fn dead_registry() -> Arc<Registry> {
    let pool = sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(std::time::Duration::from_millis(250))
        .connect_lazy(DEAD_DSN)
        .expect("lazy pool from a well-formed DSN");
    Arc::new(Registry::built_in(pool, None))
}

async fn start_saving(accounts: Accounts, return_url: String) -> Result<(), Error> {
    let savings = Savings::new(dead_registry(), Arc::new(bus::Bus::new()));
    savings.set_contacts(Arc::new(accounts));
    let consent = savings.saving_consent("en".into()).await?;
    let who = Identity::user("00000000-0000-4000-8000-000000000001");
    let started = savings.start_saving(who, consent.version, consent.language, return_url);
    started.await.map(drop)
}

/// Whether a return address of `len` bytes is refused as invalid.
#[doc(hidden)]
pub fn conformance_return_url_rejected(len: usize) -> bool {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("current-thread runtime");
    let base = "https://shop.example/";
    let url = format!("{base}{}", "a".repeat(len.saturating_sub(base.len())));
    let started = rt.block_on(start_saving(Accounts { answers: true }, url));
    matches!(started, Err(e) if e.status == Status::Invalid)
}

/// Whether a charge is refused as invalid once `change` has put a text of `len` bytes into it.
fn charge_rejected(len: usize, change: fn(&mut NewCharge, String)) -> bool {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("current-thread runtime");
    let mut charge = NewCharge {
        caller: "store".into(),
        key: "order".into(),
        user_id: "00000000-0000-4000-8000-000000000001".into(),
        method_id: "00000000-0000-4000-8000-000000000002".into(),
        amount: 1,
        currency: "PLN".into(),
        statement: "SHOP".into(),
    };
    change(&mut charge, "a".repeat(len));
    let answer = rt.block_on(async {
        let charging = Charging::new(dead_registry(), Arc::new(bus::Bus::new()));
        charging.charge(charge).await
    });
    matches!(answer, Err(e) if e.status == Status::Invalid)
}

#[doc(hidden)]
pub fn conformance_charge_caller_rejected(len: usize) -> bool {
    charge_rejected(len, |charge, text| charge.caller = text)
}

#[doc(hidden)]
pub fn conformance_charge_key_rejected(len: usize) -> bool {
    charge_rejected(len, |charge, text| charge.key = text)
}

#[doc(hidden)]
pub fn conformance_charge_statement_rejected(len: usize) -> bool {
    charge_rejected(len, |charge, text| charge.statement = text)
}

/// Whether a payment page is refused as invalid once `change` has put a text of `len` bytes into it.
fn page_rejected(len: usize, change: fn(&mut NewPage, String)) -> bool {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("current-thread runtime");
    let mut page = NewPage {
        caller: "giftcards".into(),
        key: "sale".into(),
        user_id: "00000000-0000-4000-8000-000000000001".into(),
        amount: 1,
        currency: "PLN".into(),
        title: "Gift card".into(),
        email: "a@shop.example".into(),
        language: "en".into(),
        return_url: "https://shop.example/".into(),
    };
    change(&mut page, "a".repeat(len));
    let answer = rt.block_on(async {
        let paging = Paging::new(dead_registry(), Arc::new(bus::Bus::new()));
        paging.open_page(page).await
    });
    matches!(answer, Err(e) if e.status == Status::Invalid)
}

#[doc(hidden)]
pub fn conformance_page_caller_rejected(len: usize) -> bool {
    page_rejected(len, |page, text| page.caller = text)
}

#[doc(hidden)]
pub fn conformance_page_key_rejected(len: usize) -> bool {
    page_rejected(len, |page, text| page.key = text)
}

#[doc(hidden)]
pub fn conformance_page_title_rejected(len: usize) -> bool {
    page_rejected(len, |page, text| page.title = text)
}

#[doc(hidden)]
pub fn conformance_page_email_rejected(len: usize) -> bool {
    page_rejected(len, |page, text| page.email = text.replacen('a', "@", 1))
}

#[doc(hidden)]
pub fn conformance_page_return_url_rejected(len: usize) -> bool {
    page_rejected(len, |page, text| page.return_url = text)
}

/// Whether a refund under a key of `len` bytes is refused as invalid.
#[doc(hidden)]
pub fn conformance_refund_key_rejected(len: usize) -> bool {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("current-thread runtime");
    let answer = rt.block_on(async {
        let charging = Charging::new(dead_registry(), Arc::new(bus::Bus::new()));
        charging
            .refund_charge("store".into(), "order".into(), "a".repeat(len), 1)
            .await
    });
    matches!(answer, Err(e) if e.status == Status::Invalid)
}

/// Whether a refund handed over to a pretended payout is refused as invalid once `change` has put a text of `len` bytes into it.
fn handed_rejected(len: usize, change: fn(&mut Handed, String)) -> bool {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("current-thread runtime");
    let mut handed = Handed {
        kind: HandedKind::Refund,
        payment_ref: "payment".into(),
        refund_ref: Some("refund".into()),
        amount: 100,
        currency: "PLN".into(),
    };
    change(&mut handed, "a".repeat(len));
    let answer = rt.block_on(async {
        let payouts = PayoutLookup {
            registry: dead_registry(),
        };
        payouts.pretend(vec![handed], false).await
    });
    matches!(answer, Err(e) if e.status == Status::Invalid)
}

#[doc(hidden)]
pub fn conformance_handed_payment_rejected(len: usize) -> bool {
    handed_rejected(len, |handed, text| handed.payment_ref = text)
}

#[doc(hidden)]
pub fn conformance_handed_refund_rejected(len: usize) -> bool {
    handed_rejected(len, |handed, text| handed.refund_ref = Some(text))
}

/// Whether a schedule is refused as invalid once `change` has put a text of `len` bytes into it.
fn schedule_rejected(len: usize, change: fn(&mut NewSchedule, String)) -> bool {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("current-thread runtime");
    let mut schedule = NewSchedule {
        caller: "store".into(),
        reference: "subscription".into(),
        user_id: "00000000-0000-4000-8000-000000000001".into(),
        method_id: "00000000-0000-4000-8000-000000000002".into(),
        every: Interval {
            unit: IntervalUnit::Month,
            count: 1,
        },
        first_day: "2032-01-31".into(),
        first_period: 1,
    };
    change(&mut schedule, "a".repeat(len));
    let answer = rt.block_on(async {
        let scheduling = Scheduling::new(dead_registry(), Arc::new(bus::Bus::new()));
        scheduling.start_schedule(schedule).await
    });
    matches!(answer, Err(e) if e.status == Status::Invalid)
}

#[doc(hidden)]
pub fn conformance_schedule_caller_rejected(len: usize) -> bool {
    schedule_rejected(len, |schedule, text| schedule.caller = text)
}

#[doc(hidden)]
pub fn conformance_schedule_reference_rejected(len: usize) -> bool {
    schedule_rejected(len, |schedule, text| schedule.reference = text)
}

/// Starting a saving over an `accounts` that answers Unavailable: an error, never "a guest" or "no verified email".
#[doc(hidden)]
pub async fn conformance_contacts_outage() -> Result<(), Error> {
    start_saving(Accounts { answers: false }, "https://shop.example/".into()).await
}

/// Whether a secret of `len` bytes is refused as invalid.
#[doc(hidden)]
pub fn conformance_cp_invoke_input_rejected(len: usize) -> bool {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("current-thread runtime");
    let admin = {
        let _guard = rt.enter();
        let charging = Charging::new(dead_registry(), Arc::new(bus::Bus::new()));
        PaymentsAdmin::new(dead_registry(), Arc::new(charging))
    };
    let call = InvokeCall {
        module: "payments".into(),
        action: set_secrets(FAKE),
        entity: None,
        input: BTreeMap::from([(WEBHOOK_SECRET.to_string(), "a".repeat(len))]),
        expected_revision: Some(0),
        reason: None,
        operator: String::new(),
        item: None,
        items: Vec::new(),
        request_id: None,
    };
    matches!(rt.block_on(admin.invoke(call)), Err(e) if e.status == Status::Invalid)
}

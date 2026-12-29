//! Starting a subscription. The row of the start, one per person and key, decides: what `store`, `shipping`,
//! `accounts` and `payments` say is asked before it is written, and its schedule in `payments` is started after it, by the
//! request or by the job ([`run`], which tells `payments` of later changes too), under a reference the row holds. So a repeated start and a lost answer end in one
//! subscription with one schedule. Its first period is written with it, and nothing of it is delivered while it is
//! `starting`.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use accountsapi::UserContact;
use async_trait::async_trait;
use futures::FutureExt;
use opsapi::{Error, Identity, Status};
use paymentsapi::{HeldMethodState, Interval, IntervalUnit, NewSchedule, Schedule, ScheduleAnswer, ScheduleState};
use serde::Deserialize;
use serde_json::json;
use storeapi::{RecurringCart, RecurringPrice, RecurringPriceAnswer, RecurringRefusal, MAX_DELIVERY_KEY_BYTES};
use subscriptionsapi::{
    DeliveryPrice, NewSubscription, StartConsent, Subscribing, Subscription, SubscriptionState, CONSENT_CHANGED,
    EMAIL_NOT_VERIFIED, GUEST_ACCOUNT, KEY_USED, MAX_QUANTITY, MAX_START_KEY_BYTES, MAX_SUBSCRIPTIONS_PER_PERSON,
    METHOD_UNUSABLE, NOT_OFFERED, NOT_OPEN, NO_ADDRESS, NO_DELIVERY, NO_PROVIDER, PRICE_CHANGED, START_FAILED,
    TOO_MANY_SUBSCRIPTIONS, TOTAL_TOO_SMALL,
};
use tokio::sync::watch;
use tokio::time::MissedTickBehavior;

use crate::consent;
use crate::offers::{active_offers, StoredOffer};
use crate::service::{answer, internal, wired, Service, ASK_TIMEOUT};

/// The word of this module at `payments`.
pub(crate) const CALLER: &str = "subscriptions";

/// How many days before a delivery its schedule tells the period.
pub(crate) const DAYS_AHEAD: i32 = 3;

/// The zone the day of a start is of, the one `payments` counts in unless the operator sets another.
pub(crate) const START_ZONE: &str = "Europe/Warsaw";

/// Longer than [`ASK_TIMEOUT`], so that nobody asks while an answer can still come.
const LEASE_SECONDS: f64 = 30.0;

const TICK: Duration = Duration::from_secs(5);
pub(crate) const BATCH: i64 = 20;

/// Why a start that was taken ended, in `state_reason`.
const ENDED_METHOD: &str = "start_method_unusable";
const ENDED_ACCOUNT: &str = "start_account_deleted";
const ENDED_FAILED: &str = "start_failed";

const KNOWN_SQL: &str = "SELECT subscriptions.known_start($1, $2, $3::jsonb, make_interval(secs => $4))::text";
const BEGIN_SQL: &str = "\
SELECT subscriptions.begin_subscription($1, $2, $3::jsonb, $5, $6, $7, $8, $9, $10, $11, $12, $13, make_interval(secs => $4))::text";
const DUE_SQL: &str = "SELECT subscriptions.take_starts(NULL, $1, make_interval(secs => $2))::text";
const SETTLE_SQL: &str = "SELECT subscriptions.settle_start_and_ask($1, $2::date, $3, $4)::text";
const PUT_OFF_SQL: &str = "SELECT subscriptions.put_off_start($1, $2)";

/// What `payments` is to be asked for a start.
#[derive(Deserialize)]
struct Ask {
    id: String,
    schedule_ref: String,
    user_id: String,
    method_id: String,
    rhythm_months: u32,
    first_day: String,
    first_period: i64,
}

/// How the subscription of a key stands.
#[derive(Deserialize)]
struct Stands {
    subscription: Subscription,
    reason: Option<String>,
    ask: Option<Ask>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum NotBegun {
    KeyUsed,
    AccountDeleted,
    TooMany,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Begun {
    Refused { refused: NotBegun },
    Stands(Box<Stands>),
}

pub(crate) fn refused(status: Status, word: &str, why: &str) -> Error {
    Error::new(status, format!("{word}: {why}"))
}

pub(crate) fn conflict(word: &str, why: &str) -> Error {
    refused(Status::Conflict, word, why)
}

pub(crate) fn too_many() -> Error {
    conflict(
        TOO_MANY_SUBSCRIPTIONS,
        &format!("a person has at most {MAX_SUBSCRIPTIONS_PER_PERSON}"),
    )
}

fn account_deleted() -> Error {
    Error::forbidden("the account was deleted")
}

fn method_unusable() -> Error {
    conflict(
        METHOD_UNUSABLE,
        "the payment method cannot be charged; choose another one",
    )
}

pub(crate) fn caller(identity: &Identity) -> Result<&str, Error> {
    identity
        .user_id()
        .ok_or_else(|| Error::invalid("missing user identity"))
}

pub(crate) fn check_quantity(quantity: i64) -> Result<(), Error> {
    if (1..=MAX_QUANTITY).contains(&quantity) {
        return Ok(());
    }
    Err(Error::invalid(format!("quantity must be 1..={MAX_QUANTITY}")))
}

/// Fails for an id with a NUL, which no id has and the database does not take.
pub(crate) fn check_ids<'a>(ids: impl IntoIterator<Item = &'a String>) -> Result<(), Error> {
    if ids.into_iter().any(|id| id.contains('\0')) {
        return Err(Error::invalid("an id has no NUL character"));
    }
    Ok(())
}

fn check_key(key: &str) -> Result<(), Error> {
    if (1..=MAX_START_KEY_BYTES).contains(&key.len()) && key.bytes().all(|b| b.is_ascii_graphic()) {
        return Ok(());
    }
    Err(Error::invalid(format!(
        "idempotency_key must be 1..={MAX_START_KEY_BYTES} bytes of ASCII without spaces"
    )))
}

/// Whether `key` has the shape of one; `store` refuses another as a mistake of ours.
fn can_be_a_delivery(key: &str) -> bool {
    let allowed = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-';
    (1..=MAX_DELIVERY_KEY_BYTES).contains(&key.len()) && key.bytes().all(allowed)
}

/// What makes a repeated start the same one, by the names of the columns it fills.
fn asked(new: &NewSubscription) -> String {
    json!({
        "product_id": new.product_id,
        "quantity": new.quantity,
        "rhythm_months": new.rhythm_months,
        "delivery_method": new.delivery_method,
        "address_id": new.address_id,
        "method_id": new.method_id,
    })
    .to_string()
}

pub(crate) fn shown_price(price: RecurringPrice, discount_percent: i64) -> DeliveryPrice {
    DeliveryPrice {
        currency: price.currency,
        discount_percent,
        list_price: price.list_price,
        unit_price: price.unit_price,
        products_total: price.products_total,
        delivery: price.delivery,
        total: price.total,
    }
}

/// The answer of `accounts` for somebody who may subscribe.
fn check_contact(contact: UserContact) -> Result<(), Error> {
    match contact {
        UserContact::Address { guest: Some(true), .. } => {
            Err(refused(Status::Forbidden, GUEST_ACCOUNT, "a guest cannot subscribe"))
        }
        UserContact::Address {
            verified: true,
            guest: Some(false),
            ..
        } => Ok(()),
        UserContact::Address { verified: true, .. } => {
            tracing::warn!("subscriptions: accounts does not know who is a guest");
            Err(Error::unavailable("the account cannot be checked now; try again"))
        }
        UserContact::Address { .. } | UserContact::NoAddress => Err(refused(
            Status::Forbidden,
            EMAIL_NOT_VERIFIED,
            "verify the email address of the account first",
        )),
    }
}

impl Service {
    fn check_open(&self) -> Result<(), Error> {
        if self.open() {
            return Ok(());
        }
        Err(refused(
            Status::Unavailable,
            NOT_OPEN,
            "nothing can be subscribed to here",
        ))
    }

    pub(crate) async fn offer_of(&self, product_id: &str) -> Result<StoredOffer, Error> {
        let offers = active_offers(&self.pool, &[product_id.to_owned()]).await;
        let offer = offers.map_err(internal)?.pop();
        offer.ok_or_else(|| conflict(NOT_OFFERED, "the product cannot be subscribed to"))
    }

    /// What `quantity` pieces at the discount cost now with their delivery.
    pub(crate) async fn price(
        &self,
        product_id: &str,
        discount_percent: i64,
        quantity: i64,
        delivery_method: &str,
    ) -> Result<RecurringPrice, Error> {
        let no_delivery = || conflict(NO_DELIVERY, "this delivery method cannot be chosen");
        if !can_be_a_delivery(delivery_method) {
            return Err(no_delivery());
        }
        let cart = RecurringCart {
            product_id: product_id.to_owned(),
            quantity,
            discount_percent,
            delivery_method: delivery_method.to_owned(),
        };
        let asked = async { wired(&self.recurring, "store")?.recurring_price(cart).await };
        match answer("store", ASK_TIMEOUT, asked).await? {
            RecurringPriceAnswer::Price(price) => Ok(price),
            RecurringPriceAnswer::Refused(RecurringRefusal::NotOnSale) => {
                Err(conflict(NOT_OFFERED, "the product is not on sale"))
            }
            RecurringPriceAnswer::Refused(RecurringRefusal::NoDelivery) => Err(no_delivery()),
            RecurringPriceAnswer::Refused(RecurringRefusal::TotalTooSmall { least }) => Err(conflict(
                TOTAL_TOO_SMALL,
                &format!("a delivery must cost at least {least}"),
            )),
            RecurringPriceAnswer::Refused(other) => {
                tracing::error!(refusal = ?other, "subscriptions: store refused to tell a price");
                Err(Error::unavailable("the price is not known now; try again"))
            }
        }
    }

    /// Fails unless the method is the person's and can be charged.
    pub(crate) async fn check_method(&self, user: &str, method_id: &str) -> Result<(), Error> {
        let asked = async {
            let methods = wired(&self.saved_methods, "payments")?;
            methods.saved_method(method_id.to_owned()).await
        };
        match answer("payments", ASK_TIMEOUT, asked).await? {
            Some(held) if held.user_id == user && held.state == HeldMethodState::Active => Ok(()),
            _ => Err(method_unusable()),
        }
    }

    pub(crate) async fn check_address(&self, identity: &Identity, address_id: &str) -> Result<(), Error> {
        let asked = async {
            let book = wired(&self.delivery, "shipping")?;
            book.my_addresses(identity.clone()).await
        };
        let book = answer("shipping", ASK_TIMEOUT, asked).await?;
        if book.iter().any(|saved| saved.id == address_id) {
            return Ok(());
        }
        Err(conflict(NO_ADDRESS, "the address book has no such address"))
    }

    async fn check_person(&self, user: &str) -> Result<(), Error> {
        let asked = async { wired(&self.contacts, "accounts")?.contact_of(user.to_owned()).await };
        check_contact(answer("accounts", ASK_TIMEOUT, asked).await?)
    }

    async fn check_armed(&self) -> Result<(), Error> {
        if self.armed(ASK_TIMEOUT).await? {
            return Ok(());
        }
        Err(refused(
            Status::Unavailable,
            NO_PROVIDER,
            "nothing can be charged here now",
        ))
    }

    /// Every condition of a new start, and the price it holds at.
    async fn check_start(
        &self,
        identity: &Identity,
        user: &str,
        new: &NewSubscription,
    ) -> Result<(StoredOffer, RecurringPrice), Error> {
        let offer = self.offer_of(&new.product_id).await?;
        if !offer.rhythms.contains(&new.rhythm_months) {
            return Err(conflict(NOT_OFFERED, "the product is not delivered in this rhythm"));
        }
        let (person, armed, method, address, price) = tokio::join!(
            self.check_person(user),
            self.check_armed(),
            self.check_method(user, &new.method_id),
            self.check_address(identity, &new.address_id),
            self.price(
                &offer.product_id,
                offer.discount_percent,
                new.quantity,
                &new.delivery_method
            ),
        );
        person?;
        armed?;
        method?;
        address?;
        let price = price?;
        if price.currency != new.currency || price.total > new.shown_total {
            return Err(conflict(
                PRICE_CHANGED,
                "a delivery costs more now; look at the price again",
            ));
        }
        Ok((offer, price))
    }

    async fn start(&self, identity: &Identity, key: &str, new: &NewSubscription) -> Result<Subscription, Error> {
        let user = caller(identity)?;
        check_key(key)?;
        check_quantity(new.quantity)?;
        check_ids([&new.product_id, &new.delivery_method, &new.address_id, &new.method_id])?;
        let consent = consent::current(&new.language)?;
        self.check_open()?;
        let asked = asked(new);
        let known: Option<String> = sqlx::query_scalar(KNOWN_SQL)
            .bind(user)
            .bind(key)
            .bind(&asked)
            .bind(LEASE_SECONDS)
            .fetch_one(&self.pool)
            .await
            .map_err(internal)?;
        if let Some(known) = known {
            return self.go_on(&known).await;
        }
        if consent.version != new.consent_version {
            return Err(conflict(CONSENT_CHANGED, "the text was changed; read it again"));
        }
        let (offer, price) = self.check_start(identity, user, new).await?;
        let begun: String = sqlx::query_scalar(BEGIN_SQL)
            .bind(user)
            .bind(key)
            .bind(&asked)
            .bind(LEASE_SECONDS)
            .bind(offer.discount_percent)
            .bind(price.total)
            .bind(&price.currency)
            .bind(&consent.language)
            .bind(&consent.version)
            .bind(&consent.text)
            .bind(START_ZONE)
            .bind(DAYS_AHEAD)
            .bind(MAX_SUBSCRIPTIONS_PER_PERSON)
            .fetch_one(&self.pool)
            .await
            .map_err(internal)?;
        self.go_on(&begun).await
    }

    /// Goes on with a start that is kept, as far as it can be brought now.
    async fn go_on(&self, begun: &str) -> Result<Subscription, Error> {
        let mut stands = match serde_json::from_str(begun).map_err(internal)? {
            Begun::Stands(stands) => stands,
            Begun::Refused { refused } => {
                return Err(match refused {
                    NotBegun::KeyUsed => conflict(KEY_USED, "the key was used to start something else"),
                    NotBegun::AccountDeleted => account_deleted(),
                    NotBegun::TooMany => too_many(),
                })
            }
        };
        if let Some(ask) = stands.ask.take() {
            if let Some(settled) = self.start_schedule(ask).await? {
                *stands = settled;
            }
        }
        match (stands.subscription.state, stands.reason.as_deref()) {
            (SubscriptionState::Ended, Some(ENDED_METHOD)) => Err(method_unusable()),
            (SubscriptionState::Ended, Some(ENDED_ACCOUNT)) => Err(account_deleted()),
            (SubscriptionState::Ended, Some(ENDED_FAILED)) => {
                Err(conflict(START_FAILED, "the subscription did not start; start it anew"))
            }
            _ => Ok(stands.subscription),
        }
    }

    /// Starts the schedule in `payments` and keeps the answer; `None` without one, and the job asks again.
    async fn start_schedule(&self, ask: Ask) -> Result<Option<Stands>, Error> {
        let schedule = NewSchedule {
            caller: CALLER.to_owned(),
            reference: ask.schedule_ref,
            user_id: ask.user_id,
            method_id: ask.method_id,
            every: Interval {
                unit: IntervalUnit::Month,
                count: ask.rhythm_months,
            },
            first_day: ask.first_day,
            first_period: ask.first_period,
        };
        let asked = async { wired(&self.schedules, "payments")?.start_schedule(schedule).await };
        let (next_day, refusal) = match answer("payments", ASK_TIMEOUT, asked).await {
            Ok(ScheduleAnswer::Schedule(Schedule {
                state: ScheduleState::Active,
                next_day: Some(day),
                ..
            })) => (Some(day), None),
            Ok(ScheduleAnswer::NoSuchMethod | ScheduleAnswer::MethodExpired) => (None, Some(ENDED_METHOD)),
            Ok(ScheduleAnswer::AccountDeleted) => (None, Some(ENDED_ACCOUNT)),
            // Nobody but payments ends a schedule that is still being started here, with the account.
            Ok(ScheduleAnswer::Schedule(Schedule {
                state: ScheduleState::Ended,
                ..
            })) => (None, Some(ENDED_ACCOUNT)),
            Ok(other) => {
                tracing::error!(subscription = %ask.id, answer = ?other, "subscriptions: payments keeps no schedule for a start");
                (None, Some(ENDED_FAILED))
            }
            Err(e) => {
                sqlx::query(PUT_OFF_SQL)
                    .bind(&ask.id)
                    .bind(&e.msg)
                    .execute(&self.pool)
                    .await
                    .map_err(internal)?;
                return Ok(None);
            }
        };
        let settled: String = sqlx::query_scalar(SETTLE_SQL)
            .bind(&ask.id)
            .bind(next_day)
            .bind(DAYS_AHEAD)
            .bind(refusal)
            .fetch_one(&self.pool)
            .await
            .map_err(internal)?;
        serde_json::from_str(&settled).map(Some).map_err(internal)
    }

    /// Goes on with the starts whose schedule `payments` did not confirm to anybody.
    pub(crate) async fn start_due_schedules(&self) -> Result<(), Error> {
        let due: Vec<String> = sqlx::query_scalar(DUE_SQL)
            .bind(BATCH)
            .bind(LEASE_SECONDS)
            .fetch_all(&self.pool)
            .await
            .map_err(internal)?;
        let asks = due.iter().map(async |ask| {
            let ask = serde_json::from_str(ask).map_err(internal)?;
            self.start_schedule(ask).await
        });
        for done in futures::future::join_all(asks).await {
            if let Err(e) = done {
                tracing::warn!(error = %e.msg, "subscriptions: a start waits for the next pass");
            }
        }
        Ok(())
    }
}

/// Runs `pass` again and again until it is told to stop. One that fails or panics is logged and the next one runs.
async fn every_tick<P>(what: &'static str, mut stop: watch::Receiver<bool>, pass: impl Fn() -> P)
where
    P: Future<Output = Result<(), Error>>,
{
    let mut tick = tokio::time::interval(TICK);
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            biased;
            _ = stop.changed() => return,
            _ = tick.tick() => {}
        }
        match std::panic::AssertUnwindSafe(pass()).catch_unwind().await {
            Ok(Ok(())) => {}
            Ok(Err(e)) => tracing::warn!(error = %e.msg, what, "subscriptions: a pass failed"),
            Err(_) => tracing::error!(what, "subscriptions: a pass panicked"),
        }
    }
}

/// The jobs: one of the starts and of the changes `payments` is told of, one of the periods, which wait longer for answers,
/// and one of the mails.
pub(crate) async fn run(svc: Arc<Service>, stop: watch::Receiver<bool>) {
    let (starts, periods, mails) = (svc.clone(), svc.clone(), svc);
    let starts = move || {
        let svc = starts.clone();
        async move { svc.start_due_schedules().await.and(svc.tell_due_schedules().await) }
    };
    let periods = move || {
        let svc = periods.clone();
        async move { svc.open_periods_without_card().await.and(svc.work_due_periods().await) }
    };
    let mails = move || {
        let svc = mails.clone();
        async move { svc.send_due_mails().await }
    };
    tokio::join!(
        every_tick("schedules", stop.clone(), starts),
        every_tick("periods", stop.clone(), periods),
        every_tick("mails", stop, mails)
    );
}

#[async_trait]
impl Subscribing for Service {
    async fn start_consent(&self, language: String) -> Result<StartConsent, Error> {
        consent::current(&language)
    }

    async fn delivery_price(
        &self,
        identity: Identity,
        product_id: String,
        quantity: i64,
        delivery_method: String,
    ) -> Result<DeliveryPrice, Error> {
        caller(&identity)?;
        check_quantity(quantity)?;
        self.check_open()?;
        let offer = self.offer_of(&product_id).await?;
        let price = self
            .price(&offer.product_id, offer.discount_percent, quantity, &delivery_method)
            .await?;
        Ok(shown_price(price, offer.discount_percent))
    }

    async fn start_subscription(
        &self,
        identity: Identity,
        idempotency_key: String,
        subscription: NewSubscription,
    ) -> Result<Subscription, Error> {
        self.start(&identity, &idempotency_key, &subscription).await
    }
}

#[cfg(test)]
#[path = "starting_tests.rs"]
pub(crate) mod tests;

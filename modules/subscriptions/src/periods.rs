//! Takes the periods to their paid orders. What decides at each step is in `periods_schema`; the worker here asks the other
//! modules, once more after a lost answer, and writes down what they said.

use std::time::Duration;

use accountsapi::UserContact;
use opsapi::{Error, Status};
use serde::Deserialize;
use shippingapi::BookAddressAnswer;
use sqlx::PgConnection;
use storeapi::{
    ChargeDecline, ChargeRefusal, RecurringCart, RecurringCharge, RecurringGiveUp, RecurringOrderAnswer,
    RecurringPriceAnswer, RecurringRefusal,
};
use subscriptionsapi::{EMAIL_NOT_VERIFIED, METHOD_UNUSABLE, NOT_OFFERED, NO_ADDRESS, NO_DELIVERY, TOTAL_TOO_SMALL};

use crate::service::{answer, internal, wired, Service, ASK_TIMEOUT};
use crate::starting::{BATCH, CALLER, DAYS_AHEAD};

pub(crate) const PERIOD_DUE_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "subscriptions.payments-period-due.v1",
    start: bus::StartPosition::Genesis,
};

/// How long `store` has to answer about a charge: it asks `payments` meanwhile.
const CHARGE_TIMEOUT: Duration = Duration::from_secs(20);

/// Longer than all the questions of one turn take together.
const LEASE_SECONDS: f64 = 120.0;

const MINUTE: f64 = 60.0;
const HOUR: f64 = 60.0 * MINUTE;
const DAY: f64 = 24.0 * HOUR;

/// Why a period waits, besides the words of `subscriptionsapi`.
pub(crate) const OUT_OF_STOCK: &str = "out_of_stock";
pub(crate) const NOT_CHARGEABLE: &str = "not_chargeable";
const CHARGE_DECLINED: &str = "charge_declined";

/// The words `subscriptions.keep_order` gives an order up with.
const STOPPED: &str = "stopped";
const TOLD_ANEW: &str = "told_anew";

const OPEN_SQL: &str = "SELECT subscriptions.open_period($1, $2, $3)";
const WITHOUT_CARD_SQL: &str = "SELECT schedule_ref, zone FROM subscriptions.periods_without_card($1, $2)";
const TAKE_SQL: &str = "SELECT subscriptions.take_periods($1, make_interval(secs => $2))::text";
const CLOSE_SQL: &str = "SELECT subscriptions.close_skipped_period($1)";
const PUT_OFF_SQL: &str =
    "SELECT subscriptions.put_off_and_follow($1, $2, $3::timestamptz, make_interval(secs => $4), $5, $6)";
const TELL_SQL: &str =
    "SELECT subscriptions.tell_period($1, $2, $3::timestamptz, $4, $5, $6, $7, make_interval(secs => $8))";
const BEGIN_SQL: &str = "SELECT subscriptions.begin_charging($1, $2, $3::timestamptz, $4)";
const MAY_CHARGE_SQL: &str = "SELECT subscriptions.may_be_charged($1, $2, $3::timestamptz)";
const WAIT_SQL: &str =
    "SELECT subscriptions.wait_for_order($1, $2, $3::timestamptz, make_interval(secs => $4), NULL, $5)";
const WAIT_FOR_CUSTOMER_SQL: &str =
    "SELECT subscriptions.wait_for_customer($1, $2, $3::timestamptz, make_interval(secs => $4))";
const KEEP_ORDER_SQL: &str = "SELECT subscriptions.keep_order($1, $2, $3::timestamptz, $4, $5, $6, $7)::text";
const END_SQL: &str =
    "SELECT subscriptions.end_try_and_follow($1, $2, $3::timestamptz, $4, $5, make_interval(secs => $6), $7, $8)";

/// `payments` told a period of a schedule of ours.
pub(crate) async fn on_period_due(conn: &mut PgConnection, due: &paymentsevents::PeriodDue) -> Result<(), bus::Error> {
    if due.caller != CALLER {
        return Ok(());
    }
    sqlx::query(OPEN_SQL)
        .bind(&due.reference)
        .bind(&due.zone)
        .bind(DAYS_AHEAD)
        .execute(conn)
        .await
        .map_err(bus::Error::transport)?;
    Ok(())
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Todo {
    Close,
    Tell,
    Wait,
    Charge,
    GoOn,
}

/// The order of the attempt, as `subscriptions.orders` keeps it.
#[derive(Deserialize)]
struct KeptOrder {
    id: String,
    /// Why it is not to be charged.
    give_up: Option<String>,
    /// Whether `store` said that a charge of it stands.
    stands: bool,
    /// Seconds since it was kept.
    age: f64,
}

impl KeptOrder {
    /// In how many seconds `store` is asked again how it ends: soon, and ever later.
    fn ask_in(&self) -> f64 {
        (self.age / 2.0).clamp(5.0, HOUR)
    }
}

/// A period whose turn it is, held until `lease`.
#[derive(Deserialize)]
struct Turn {
    subscription_id: String,
    number: i64,
    attempt: i64,
    lease: String,
    todo: Todo,
    user_id: String,
    product_id: String,
    discount_percent: i64,
    language: String,
    method_id: Option<String>,
    quantity: i64,
    delivery_method: String,
    address_id: Option<String>,
    told_total: Option<i64>,
    /// Seconds until it may be charged.
    charge_in: Option<f64>,
    order: Option<KeptOrder>,
}

impl Turn {
    fn cart(&self) -> RecurringCart {
        RecurringCart {
            product_id: self.product_id.clone(),
            quantity: self.quantity,
            discount_percent: self.discount_percent,
            delivery_method: self.delivery_method.clone(),
        }
    }

    /// The key at `store` of the order of this attempt.
    fn order_key(&self) -> String {
        format!("subscription/{}/{}/{}", self.subscription_id, self.number, self.attempt)
    }
}

/// How an attempt ends without a payment, and what becomes of the period.
struct Ending {
    outcome: String,
    obstacle: Option<&'static str>,
    /// In how many seconds the period is due again. `None` after a failed try: how many there were decides (`end_try`).
    after: Option<f64>,
    tell_anew: bool,
}

impl Ending {
    fn again(outcome: &str, after: f64) -> Ending {
        Ending {
            outcome: outcome.to_owned(),
            obstacle: None,
            after: Some(after),
            tell_anew: false,
        }
    }

    /// Something is in the way: it is looked at again in a day.
    fn hindered(obstacle: &'static str) -> Ending {
        Ending {
            obstacle: Some(obstacle),
            ..Ending::again(obstacle, DAY)
        }
    }

    fn told_anew() -> Ending {
        Ending {
            tell_anew: true,
            ..Ending::again(TOLD_ANEW, 0.0)
        }
    }

    fn declined(reason: ChargeDecline) -> Ending {
        let reason = match reason {
            ChargeDecline::NoFunds => "no_funds",
            ChargeDecline::Expired => "expired",
            ChargeDecline::Refused => "refused",
        };
        Ending {
            outcome: format!("declined_{reason}"),
            obstacle: Some(CHARGE_DECLINED),
            after: None,
            tell_anew: false,
        }
    }

    /// Of an order that was kept only to be given up.
    fn of_kept(give_up: &str) -> Ending {
        match give_up {
            TOLD_ANEW => Ending::told_anew(),
            NO_ADDRESS => Ending::hindered(NO_ADDRESS),
            NO_DELIVERY => Ending::hindered(NO_DELIVERY),
            EMAIL_NOT_VERIFIED => Ending::hindered(EMAIL_NOT_VERIFIED),
            other => Ending::again(other, 0.0),
        }
    }

    fn of_refusal(refusal: RecurringRefusal) -> Ending {
        match refusal {
            RecurringRefusal::TotalHigher { .. } => Ending::told_anew(),
            // The end of the subscription is on its way.
            RecurringRefusal::AccountDeleted => Ending::again(STOPPED, HOUR),
            RecurringRefusal::KeyUsed => {
                tracing::error!("subscriptions: the key of an order was used for another one");
                Ending::again("key_used", HOUR)
            }
            other => Ending::hindered(obstacle_of(other)),
        }
    }
}

fn obstacle_of(refusal: RecurringRefusal) -> &'static str {
    match refusal {
        RecurringRefusal::NoDelivery => NO_DELIVERY,
        RecurringRefusal::TotalTooSmall { .. } => TOTAL_TOO_SMALL,
        RecurringRefusal::OutOfStock => OUT_OF_STOCK,
        RecurringRefusal::NotOnSale
        | RecurringRefusal::TotalHigher { .. }
        | RecurringRefusal::KeyUsed
        | RecurringRefusal::AccountDeleted => NOT_OFFERED,
    }
}

impl Service {
    async fn put_off(&self, turn: &Turn, after: f64, obstacle: Option<&str>, error: Option<&str>) -> Result<(), Error> {
        sqlx::query(PUT_OFF_SQL)
            .bind(&turn.subscription_id)
            .bind(turn.number)
            .bind(&turn.lease)
            .bind(after)
            .bind(obstacle)
            .bind(error)
            .execute(&self.pool)
            .await
            .map(|_| ())
            .map_err(internal)
    }

    /// `store` waits for the charge if it `stands`, or for a checkout of the customer.
    async fn wait_for_order(&self, turn: &Turn, after: f64, stands: bool) -> Result<(), Error> {
        sqlx::query(WAIT_SQL)
            .bind(&turn.subscription_id)
            .bind(turn.number)
            .bind(&turn.lease)
            .bind(after)
            .bind(stands)
            .execute(&self.pool)
            .await
            .map(|_| ())
            .map_err(internal)
    }

    async fn wait_for_customer(&self, turn: &Turn) -> Result<(), Error> {
        sqlx::query(WAIT_FOR_CUSTOMER_SQL)
            .bind(&turn.subscription_id)
            .bind(turn.number)
            .bind(&turn.lease)
            .bind(10.0 * MINUTE)
            .execute(&self.pool)
            .await
            .map(|_| ())
            .map_err(internal)
    }

    async fn end_attempt(&self, turn: &Turn, ending: Ending) -> Result<(), Error> {
        sqlx::query(END_SQL)
            .bind(&turn.subscription_id)
            .bind(turn.number)
            .bind(&turn.lease)
            .bind(ending.outcome)
            .bind(ending.obstacle)
            .bind(ending.after)
            .bind(ending.tell_anew)
            .bind(DAYS_AHEAD)
            .execute(&self.pool)
            .await
            .map(|_| ())
            .map_err(internal)
    }

    async fn tell(&self, turn: &Turn) -> Result<(), Error> {
        if self.card_is_gone(turn).await? {
            return self.put_off(turn, DAY, Some(METHOD_UNUSABLE), None).await;
        }
        let asked = async { wired(&self.recurring, "store")?.recurring_price(turn.cart()).await };
        let price = match answer("store", ASK_TIMEOUT, asked).await? {
            RecurringPriceAnswer::Price(price) => price,
            RecurringPriceAnswer::Refused(refusal) => {
                return self.put_off(turn, DAY, Some(obstacle_of(refusal)), None).await
            }
        };
        sqlx::query(TELL_SQL)
            .bind(&turn.subscription_id)
            .bind(turn.number)
            .bind(&turn.lease)
            .bind(turn.quantity)
            .bind(&turn.delivery_method)
            .bind(price.total)
            .bind(price.currency)
            .bind(HOUR)
            .execute(&self.pool)
            .await
            .map(|_| ())
            .map_err(internal)
    }

    /// The verified email of the person, if there is one, and the language of their account, empty when they chose none.
    pub(crate) async fn verified_contact(&self, user: &str) -> Result<Option<(String, String)>, Error> {
        let asked = async { wired(&self.contacts, "accounts")?.contact_of(user.to_owned()).await };
        Ok(match answer("accounts", ASK_TIMEOUT, asked).await? {
            UserContact::Address {
                email,
                verified: true,
                language,
                ..
            } => Some((email, language)),
            UserContact::Address { .. } | UserContact::NoAddress => None,
        })
    }

    async fn card_is_gone(&self, turn: &Turn) -> Result<bool, Error> {
        let Some(method) = &turn.method_id else {
            return Ok(true);
        };
        match self.check_method(&turn.user_id, method).await {
            Err(e) if e.status == Status::Conflict => Ok(true),
            answer => answer.map(|()| false),
        }
    }

    /// Why no order is worth making now.
    async fn obstacle_before(&self, turn: &Turn) -> Result<Option<&'static str>, Error> {
        if turn.address_id.is_none() {
            return Ok(Some(NO_ADDRESS));
        }
        let (email, no_card) = tokio::join!(self.verified_contact(&turn.user_id), self.card_is_gone(turn));
        if no_card? {
            return Ok(Some(METHOD_UNUSABLE));
        }
        Ok(email?.is_none().then_some(EMAIL_NOT_VERIFIED))
    }

    /// Gives the order the address; the answer is why it cannot be sent.
    async fn address_order(&self, turn: &Turn, order_id: &str) -> Result<Option<&'static str>, Error> {
        let Some(address) = &turn.address_id else {
            return Ok(Some(NO_ADDRESS));
        };
        let Some((email, _)) = self.verified_contact(&turn.user_id).await? else {
            return Ok(Some(EMAIL_NOT_VERIFIED));
        };
        let asked = async {
            let shipments = wired(&self.shipments, "shipping")?;
            let (order, user) = (order_id.to_owned(), turn.user_id.clone());
            shipments
                .set_address_from_book(order, user, address.clone(), email, turn.language.clone())
                .await
        };
        Ok(match answer("shipping", ASK_TIMEOUT, asked).await? {
            // `store` answers how an order that is sent or given up stands.
            BookAddressAnswer::Set | BookAddressAnswer::OrderSent | BookAddressAnswer::OrderGivenUp => None,
            BookAddressAnswer::AddressGone | BookAddressAnswer::AddressUnusable => Some(NO_ADDRESS),
            BookAddressAnswer::NotToAnAddress => Some(NO_DELIVERY),
            BookAddressAnswer::AccountDeleted => Some(STOPPED),
            BookAddressAnswer::NoSuchOrder => return Err(Error::unavailable("shipping does not know the order yet")),
        })
    }

    /// The order of the attempt with its address, made now or found by its key. `None` when the turn is over.
    async fn open_order(&self, turn: &Turn) -> Result<Option<KeptOrder>, Error> {
        let most = turn
            .told_total
            .ok_or_else(|| internal("a period without a total is charged"))?;
        let asked = async {
            let store = wired(&self.recurring, "store")?;
            store
                .open_recurring_order(turn.user_id.clone(), turn.order_key(), turn.cart(), most)
                .await
        };
        let order = match answer("store", ASK_TIMEOUT, asked).await? {
            RecurringOrderAnswer::Order(order) => order,
            RecurringOrderAnswer::Refused(refusal) => {
                self.end_attempt(turn, Ending::of_refusal(refusal)).await?;
                return Ok(None);
            }
        };
        let give_up = self.address_order(turn, &order.id).await?;
        let kept: Option<String> = sqlx::query_scalar(KEEP_ORDER_SQL)
            .bind(&turn.subscription_id)
            .bind(turn.number)
            .bind(&turn.lease)
            .bind(&order.id)
            .bind(order.total)
            .bind(&order.currency)
            .bind(give_up)
            .fetch_one(&self.pool)
            .await
            .map_err(internal)?;
        kept.map(|kept| serde_json::from_str(&kept).map_err(internal))
            .transpose()
    }

    /// Ends the attempt once `store` says that nothing can pay the order any more.
    async fn give_up(&self, turn: &Turn, order: &KeptOrder, ending: Ending) -> Result<(), Error> {
        let asked = async {
            let store = wired(&self.recurring, "store")?;
            store.give_up_recurring_order(order.id.clone()).await
        };
        match answer("store", CHARGE_TIMEOUT, asked).await? {
            RecurringGiveUp::GivenUp => self.end_attempt(turn, ending).await,
            RecurringGiveUp::Paid => self.end_attempt(turn, Ending::again("paid", 0.0)).await,
            RecurringGiveUp::Closing => self.put_off(turn, order.ask_in(), None, None).await,
            RecurringGiveUp::UnknownOrder => Err(Error::unavailable("store does not know the order")),
        }
    }

    /// Brings a period that is being charged as far as it can be brought now.
    async fn go_on_charging(&self, mut turn: Turn) -> Result<(), Error> {
        let order = match turn.order.take() {
            Some(mut order) => {
                if order.give_up.is_none() && !order.stands {
                    let charged: Option<bool> = sqlx::query_scalar(MAY_CHARGE_SQL)
                        .bind(&turn.subscription_id)
                        .bind(turn.number)
                        .bind(&turn.lease)
                        .fetch_one(&self.pool)
                        .await
                        .map_err(internal)?;
                    match charged {
                        Some(true) => {}
                        Some(false) => order.give_up = Some(STOPPED.to_owned()),
                        None => return Ok(()),
                    }
                }
                order
            }
            None => match self.open_order(&turn).await? {
                Some(order) => order,
                None => return Ok(()),
            },
        };
        if let Some(why) = &order.give_up {
            return self.give_up(&turn, &order, Ending::of_kept(why)).await;
        }
        // It went with the account.
        let Some(method) = turn.method_id.clone() else {
            return self.give_up(&turn, &order, Ending::again(STOPPED, 0.0)).await;
        };
        let asked = async {
            let store = wired(&self.recurring, "store")?;
            store.charge_recurring_order(order.id.clone(), method).await
        };
        let ending = match answer("store", CHARGE_TIMEOUT, asked).await? {
            RecurringCharge::Paid => return self.end_attempt(&turn, Ending::again("paid", 0.0)).await,
            RecurringCharge::Charging => return self.wait_for_order(&turn, order.ask_in(), true).await,
            RecurringCharge::CheckoutOpen => return self.wait_for_order(&turn, order.ask_in(), false).await,
            RecurringCharge::ByHand => return self.wait_for_customer(&turn).await,
            RecurringCharge::GivenUp { declined: Some(reason) } => Ending::declined(reason),
            RecurringCharge::GivenUp { declined: None } => Ending::again("unpaid", HOUR),
            RecurringCharge::Refused(ChargeRefusal::NoSuchMethod | ChargeRefusal::MethodExpired) => {
                Ending::hindered(METHOD_UNUSABLE)
            }
            RecurringCharge::Refused(ChargeRefusal::NotChargeable) => Ending::hindered(NOT_CHARGEABLE),
            RecurringCharge::Refused(ChargeRefusal::AccountDeleted) => Ending::again(STOPPED, HOUR),
            RecurringCharge::UnknownOrder => return Err(Error::unavailable("store does not know the order")),
        };
        self.give_up(&turn, &order, ending).await
    }

    async fn take_turn(&self, turn: Turn) -> Result<(), Error> {
        match turn.todo {
            Todo::Close => {
                let closed = sqlx::query(CLOSE_SQL).bind(&turn.subscription_id);
                closed.execute(&self.pool).await.map(|_| ()).map_err(internal)
            }
            Todo::Tell => self.tell(&turn).await,
            Todo::Wait => self.put_off(&turn, turn.charge_in.unwrap_or(HOUR), None, None).await,
            Todo::Charge => {
                if let Some(obstacle) = self.obstacle_before(&turn).await? {
                    return self.put_off(&turn, DAY, Some(obstacle), None).await;
                }
                let begun: bool = sqlx::query_scalar(BEGIN_SQL)
                    .bind(&turn.subscription_id)
                    .bind(turn.number)
                    .bind(&turn.lease)
                    .bind(&turn.method_id)
                    .fetch_one(&self.pool)
                    .await
                    .map_err(internal)?;
                if begun {
                    self.go_on_charging(turn).await
                } else {
                    Ok(())
                }
            }
            Todo::GoOn => self.go_on_charging(turn).await,
        }
    }

    /// Opens the periods whose clock does not strike, as their subscriptions have no card that can be charged.
    pub(crate) async fn open_periods_without_card(&self) -> Result<(), Error> {
        let near: Vec<(String, String)> = sqlx::query_as(WITHOUT_CARD_SQL)
            .bind(DAYS_AHEAD)
            .bind(BATCH)
            .fetch_all(&self.pool)
            .await
            .map_err(internal)?;
        for (schedule_ref, zone) in near {
            let open = sqlx::query(OPEN_SQL).bind(schedule_ref).bind(zone).bind(DAYS_AHEAD);
            open.execute(&self.pool).await.map_err(internal)?;
        }
        Ok(())
    }

    /// Takes every period that is due one turn further.
    pub(crate) async fn work_due_periods(&self) -> Result<(), Error> {
        loop {
            let due: Vec<String> = sqlx::query_scalar(TAKE_SQL)
                .bind(BATCH)
                .bind(LEASE_SECONDS)
                .fetch_all(&self.pool)
                .await
                .map_err(internal)?;
            let turns = due.iter().map(async |turn| -> Result<(), Error> {
                let taken: Turn = serde_json::from_str(turn).map_err(internal)?;
                let Err(e) = self.take_turn(taken).await else {
                    return Ok(());
                };
                let taken: Turn = serde_json::from_str(turn).map_err(internal)?;
                tracing::warn!(subscription = %taken.subscription_id, number = taken.number, error = %e.msg, "subscriptions: a period waits");
                self.put_off(&taken, MINUTE, None, Some(&e.msg)).await
            });
            for done in futures::future::join_all(turns).await {
                done?;
            }
            if due.len() < BATCH as usize {
                return Ok(());
            }
        }
    }
}

#[cfg(test)]
#[path = "periods_tests.rs"]
mod tests;

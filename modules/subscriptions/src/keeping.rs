//! What a person sees of their subscriptions and changes about them. The rules are in `keeping_schema`; what other modules
//! know of a wish is asked before it is written.

use async_trait::async_trait;
use opsapi::{Error, Identity, Status};
use serde::Deserialize;
use subscriptionsapi::{
    DeliveryPrice, Keeping, KeptSubscription, SubscriptionChange, SubscriptionState, CHANGED_MEANWHILE,
    CHARGE_ON_ITS_WAY, DAY_NOT_POSSIBLE, DELIVERY_PASSED, HAS_ENDED, IS_PAUSED, MAX_DAYS_TO_NEXT,
    MAX_SUBSCRIPTIONS_PER_PERSON, METHOD_UNUSABLE, NOT_OFFERED, NO_SUCH_SUBSCRIPTION, RHYTHM_MONTHS, STILL_STARTING,
    TAKE_UP_DAYS,
};

use crate::service::{internal, Service};
use crate::starting::{caller, check_ids, check_quantity, conflict, refused, shown_price, too_many, DAYS_AHEAD};

const LIST_SQL: &str = "SELECT subscriptions.subscriptions_shown($1, $2, $3, $4)::text";
const CHANGE_SQL: &str =
    "SELECT subscriptions.answer_shown(subscriptions.change_kept($1, $2, $3, $4::jsonb, $5, $6, $7), $5)::text";
const SKIP_SQL: &str =
    "SELECT subscriptions.answer_shown(subscriptions.skip_delivery($1, $2, $3, $4, $5, $6), $5)::text";
const STATE_SQL: &str =
    "SELECT subscriptions.answer_shown(subscriptions.set_state_and_tell($1, $2, $3, $4, $5, $6), $4)::text";
const BY_OPERATOR_SQL: &str = "SELECT subscriptions.set_state_by_operator($1, $2, $3, $4, $5, $6, $7, $8)::text";

/// No version of a row, so a change that names it changes nothing.
const NO_VERSION: i64 = -1;

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Answer {
    Kept(Box<KeptSubscription>),
    Refused(Refusal),
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Refusal {
    NoSuchSubscription,
    Starting,
    Paused,
    Ended,
    ChangedMeanwhile,
    ChargeOnItsWay,
    DayNotPossible,
    DeliveryPassed,
    TooMany,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum AnswerToOperator {
    Changed,
    Already,
    /// With the version of the subscription now.
    ChangedMeanwhile(i64),
    Refused(Refusal),
}

/// A change of the state for a customer who asked an operator for it.
pub(crate) struct OperatorChange<'a> {
    pub(crate) id: &'a str,
    pub(crate) seen_version: i64,
    /// `active`, `paused` or `ended`.
    pub(crate) state: &'a str,
    pub(crate) operator: &'a str,
    pub(crate) reason: &'a str,
}

#[derive(Debug, PartialEq)]
pub(crate) enum OperatorOutcome {
    Changed,
    /// It had the state already.
    Already,
    ChangedMeanwhile {
        version: i64,
    },
}

fn no_such() -> Error {
    refused(
        Status::NotFound,
        NO_SUCH_SUBSCRIPTION,
        "the account has no such subscription",
    )
}

fn answered(answer: &str) -> Result<KeptSubscription, Error> {
    match serde_json::from_str(answer).map_err(internal)? {
        Answer::Kept(kept) => Ok(*kept),
        Answer::Refused(refusal) => Err(refusal_error(refusal)),
    }
}

fn refusal_error(refusal: Refusal) -> Error {
    match refusal {
        Refusal::NoSuchSubscription => no_such(),
        Refusal::Starting => conflict(STILL_STARTING, "the subscription is not active yet; try again later"),
        Refusal::Paused => conflict(IS_PAUSED, "the subscription is paused"),
        Refusal::Ended => conflict(HAS_ENDED, "the subscription has ended"),
        Refusal::ChangedMeanwhile => conflict(CHANGED_MEANWHILE, "the subscription was changed; look at it again"),
        Refusal::ChargeOnItsWay => conflict(CHARGE_ON_ITS_WAY, "a delivery is being charged now; try again later"),
        Refusal::DayNotPossible => conflict(DAY_NOT_POSSIBLE, "the next delivery cannot be on this day"),
        Refusal::DeliveryPassed => conflict(DELIVERY_PASSED, "it is too late for this delivery"),
        Refusal::TooMany => too_many(),
    }
}

/// Whether `text` is written as a day. Whether the calendar has it is told by the database.
fn is_written_as_a_day(text: &str) -> bool {
    text.len() == 10
        && text.bytes().enumerate().all(|(at, b)| match at {
            4 | 7 => b == b'-',
            _ => b.is_ascii_digit(),
        })
}

fn check_change(change: &SubscriptionChange) -> Result<(), Error> {
    if *change == SubscriptionChange::default() {
        return Err(Error::invalid("the change names nothing"));
    }
    if let Some(quantity) = change.quantity {
        check_quantity(quantity)?;
    }
    if change.rhythm_months.is_some_and(|m| !RHYTHM_MONTHS.contains(&m)) {
        return Err(Error::invalid(format!("rhythm_months is one of {RHYTHM_MONTHS:?}")));
    }
    let ids = [&change.delivery_method, &change.address_id, &change.method_id];
    check_ids(ids.into_iter().flatten())?;
    if change.next_day.as_deref().is_some_and(|day| !is_written_as_a_day(day)) {
        return Err(Error::invalid("next_day is a day like 2027-01-31"));
    }
    Ok(())
}

/// The wish, when it is another one than what holds.
fn other<'a, T: PartialEq>(wish: &'a Option<T>, holds: Option<&T>) -> Option<&'a T> {
    wish.as_ref().filter(|wish| Some(*wish) != holds)
}

/// The id of a subscription as it can be asked for; the database takes no NUL.
fn askable(id: &str) -> Result<&str, Error> {
    if id.contains('\0') {
        return Err(no_such());
    }
    Ok(id)
}

impl Service {
    async fn kept(&self, user: &str, id: Option<&str>) -> Result<Vec<KeptSubscription>, Error> {
        let kept: String = sqlx::query_scalar(LIST_SQL)
            .bind(user)
            .bind(id)
            .bind(DAYS_AHEAD)
            .bind(TAKE_UP_DAYS as i32)
            .fetch_one(&self.pool)
            .await
            .map_err(internal)?;
        serde_json::from_str(&kept).map_err(internal)
    }

    /// Fails unless the other modules know what the change names anew. A wish that already holds is asked about nobody.
    async fn check_wishes(
        &self,
        identity: &Identity,
        user: &str,
        kept: &KeptSubscription,
        change: &SubscriptionChange,
    ) -> Result<(), Error> {
        let now = &kept.subscription;
        let price = async {
            let quantity = other(&change.quantity, Some(&now.quantity));
            let method = other(&change.delivery_method, Some(&now.delivery_method));
            if quantity.is_none() && method.is_none() {
                return Ok(());
            }
            let quantity = *quantity.unwrap_or(&now.quantity);
            let method = method.unwrap_or(&now.delivery_method);
            self.price(&now.product_id, now.discount_percent, quantity, method)
                .await
                .map(|_| ())
        };
        let rhythm = async {
            let Some(rhythm) = other(&change.rhythm_months, Some(&now.rhythm_months)) else {
                return Ok(());
            };
            if self.offer_of(&now.product_id).await?.rhythms.contains(rhythm) {
                return Ok(());
            }
            Err(conflict(NOT_OFFERED, "the product is not delivered in this rhythm"))
        };
        let address = async {
            match other(&change.address_id, now.address_id.as_ref()) {
                Some(id) => self.check_address(identity, id).await,
                None => Ok(()),
            }
        };
        let method = async {
            // The card that is in the way can be good again.
            let holds = now
                .method_id
                .as_ref()
                .filter(|_| kept.obstacle.as_deref() != Some(METHOD_UNUSABLE));
            match other(&change.method_id, holds) {
                Some(id) => self.check_method(user, id).await,
                None => Ok(()),
            }
        };
        tokio::try_join!(price, rhythm, address, method).map(|_| ())
    }

    async fn set_state(&self, identity: &Identity, id: &str, state: &str) -> Result<KeptSubscription, Error> {
        let answer: String = sqlx::query_scalar(STATE_SQL)
            .bind(caller(identity)?)
            .bind(askable(id)?)
            .bind(state)
            .bind(DAYS_AHEAD)
            .bind(TAKE_UP_DAYS as i32)
            .bind(MAX_SUBSCRIPTIONS_PER_PERSON)
            .fetch_one(&self.pool)
            .await
            .map_err(internal)?;
        answered(&answer)
    }

    /// The change the owner could make, made by an operator who saw `seen_version`.
    pub(crate) async fn set_state_by_operator(&self, change: OperatorChange<'_>) -> Result<OperatorOutcome, Error> {
        let answer: String = sqlx::query_scalar(BY_OPERATOR_SQL)
            .bind(askable(change.id)?)
            .bind(change.seen_version)
            .bind(change.state)
            .bind(change.operator)
            .bind(change.reason)
            .bind(DAYS_AHEAD)
            .bind(TAKE_UP_DAYS as i32)
            .bind(MAX_SUBSCRIPTIONS_PER_PERSON)
            .fetch_one(&self.pool)
            .await
            .map_err(internal)?;
        match serde_json::from_str(&answer).map_err(internal)? {
            AnswerToOperator::Changed => Ok(OperatorOutcome::Changed),
            AnswerToOperator::Already => Ok(OperatorOutcome::Already),
            AnswerToOperator::ChangedMeanwhile(version) => Ok(OperatorOutcome::ChangedMeanwhile { version }),
            AnswerToOperator::Refused(refusal) => Err(refusal_error(refusal)),
        }
    }
}

#[async_trait]
impl Keeping for Service {
    async fn my_subscriptions(&self, identity: Identity) -> Result<Vec<KeptSubscription>, Error> {
        self.kept(caller(&identity)?, None).await
    }

    async fn change_subscription(
        &self,
        identity: Identity,
        subscription_id: String,
        seen_version: i64,
        change: SubscriptionChange,
    ) -> Result<KeptSubscription, Error> {
        let user = caller(&identity)?;
        check_change(&change)?;
        let kept = self.kept(user, Some(askable(&subscription_id)?)).await?.pop();
        let kept = kept.ok_or_else(no_such)?;
        let seen_it = kept.version == seen_version;
        if seen_it
            && matches!(
                kept.subscription.state,
                SubscriptionState::Active | SubscriptionState::Paused
            )
        {
            self.check_wishes(&identity, user, &kept, &change).await?;
        }
        let answer: String = sqlx::query_scalar(CHANGE_SQL)
            .bind(user)
            .bind(&subscription_id)
            .bind(if seen_it { seen_version } else { NO_VERSION })
            .bind(serde_json::to_string(&change).map_err(internal)?)
            .bind(DAYS_AHEAD)
            .bind(MAX_DAYS_TO_NEXT as i32)
            .bind(TAKE_UP_DAYS as i32)
            .fetch_one(&self.pool)
            .await
            .map_err(internal)?;
        answered(&answer)
    }

    async fn kept_price(
        &self,
        identity: Identity,
        subscription_id: String,
        quantity: i64,
        delivery_method: String,
    ) -> Result<DeliveryPrice, Error> {
        let user = caller(&identity)?;
        check_quantity(quantity)?;
        let kept = self.kept(user, Some(askable(&subscription_id)?)).await?.pop();
        let now = kept.ok_or_else(no_such)?.subscription;
        let price = self
            .price(&now.product_id, now.discount_percent, quantity, &delivery_method)
            .await?;
        Ok(shown_price(price, now.discount_percent))
    }

    async fn skip_delivery(
        &self,
        identity: Identity,
        subscription_id: String,
        number: i64,
        skip: bool,
    ) -> Result<KeptSubscription, Error> {
        let answer: String = sqlx::query_scalar(SKIP_SQL)
            .bind(caller(&identity)?)
            .bind(askable(&subscription_id)?)
            .bind(number)
            .bind(skip)
            .bind(DAYS_AHEAD)
            .bind(TAKE_UP_DAYS as i32)
            .fetch_one(&self.pool)
            .await
            .map_err(internal)?;
        answered(&answer)
    }

    async fn pause_subscription(&self, identity: Identity, subscription_id: String) -> Result<KeptSubscription, Error> {
        self.set_state(&identity, &subscription_id, "paused").await
    }

    async fn resume_subscription(
        &self,
        identity: Identity,
        subscription_id: String,
    ) -> Result<KeptSubscription, Error> {
        self.set_state(&identity, &subscription_id, "active").await
    }

    async fn end_subscription(&self, identity: Identity, subscription_id: String) -> Result<KeptSubscription, Error> {
        self.set_state(&identity, &subscription_id, "ended").await
    }
}

#[cfg(test)]
#[path = "keeping_tests.rs"]
mod tests;

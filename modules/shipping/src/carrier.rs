//! What a carrier says about a parcel. A provider is asked only through `Carrier`, which bounds how long an answer may
//! take and how many calls run at once, and refuses an answer that cannot be kept. The words here are the shop's own;
//! a provider translates its carrier's.

use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use sqlx::PgPool;
use url::Url;

use crate::carrier_fake::FakeCarrier;
use crate::points::Share;
use crate::service::env_text;

pub(crate) const PROVIDER_ENV: &str = "SHIPPING_CARRIER_PROVIDER";
const FAKE_PROVIDER: &str = "fake";
pub(crate) const FAKE_STEP_ENV: &str = "SHIPPING_FAKE_CARRIER_STEP_SECONDS";
pub(crate) const DEFAULT_FAKE_STEP: u32 = 30;
pub(crate) const MAX_FAKE_STEP: u32 = 24 * 60 * 60;

const ANSWER_LIMIT: Duration = Duration::from_secs(10);
const CALLS_AT_ONCE: usize = 8;
/// The bounds of `Answer::ask_again`.
pub(crate) const SOONEST_AGAIN: Duration = Duration::from_secs(5);
pub(crate) const LATEST_AGAIN: Duration = Duration::from_secs(24 * 60 * 60);
/// An answer with more is refused whole: a part of the events could hide the one that ends the way.
pub(crate) const MAX_EVENTS: usize = 200;
const MAX_KEY_BYTES: usize = 128;
/// Characters kept of a carrier's word, a place and an error.
pub(crate) const MAX_TEXT_CHARS: usize = 300;
const MAX_PAGE_BYTES: usize = 2048;

/// Where a parcel is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ParcelState {
    /// The carrier knows the number and has no parcel yet.
    Registered,
    Accepted,
    InTransit,
    OutForDelivery,
    ReadyToCollect,
    Delivered,
    AttemptFailed,
    Returning,
    Returned,
}

impl ParcelState {
    pub(crate) const ALL: [ParcelState; 9] = [
        ParcelState::Registered,
        ParcelState::Accepted,
        ParcelState::InTransit,
        ParcelState::OutForDelivery,
        ParcelState::ReadyToCollect,
        ParcelState::Delivered,
        ParcelState::AttemptFailed,
        ParcelState::Returning,
        ParcelState::Returned,
    ];

    pub(crate) fn text(self) -> &'static str {
        match self {
            ParcelState::Registered => "registered",
            ParcelState::Accepted => "accepted",
            ParcelState::InTransit => "in_transit",
            ParcelState::OutForDelivery => "out_for_delivery",
            ParcelState::ReadyToCollect => "ready_to_collect",
            ParcelState::Delivered => "delivered",
            ParcelState::AttemptFailed => "attempt_failed",
            ParcelState::Returning => "returning",
            ParcelState::Returned => "returned",
        }
    }

    pub(crate) fn parse(text: &str) -> Option<ParcelState> {
        ParcelState::ALL.into_iter().find(|state| state.text() == text)
    }
}

/// One thing that happened to a parcel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ParcelEvent {
    /// The carrier's own key: an event told again under it is the same event.
    pub(crate) key: String,
    pub(crate) at: SystemTime,
    /// `None` for a word the provider does not know.
    pub(crate) state: Option<ParcelState>,
    /// The carrier's word, for the operator only.
    pub(crate) word: String,
    pub(crate) place: String,
}

/// What a carrier knows about a number.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Tracked {
    /// When the parcel should come; noon of the day when the carrier names only a day.
    pub(crate) estimate: Option<SystemTime>,
    /// The carrier's own page of the parcel.
    pub(crate) page: Option<Url>,
    /// All events so far, those of one moment in the order they happened.
    pub(crate) events: Vec<ParcelEvent>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Answer {
    /// `None` when the carrier does not know the number.
    pub(crate) parcel: Option<Tracked>,
    /// How long to wait before the next question.
    pub(crate) ask_again: Duration,
}

/// A source of what happens to parcels. A call is dropped when it takes too long.
#[async_trait]
pub(crate) trait CarrierProvider: Send + Sync {
    /// The carrier's name as the customer reads it, 1 to 64 bytes. Parcels keep it, and only a carrier of the same name
    /// is asked about them.
    fn name(&self) -> &str;

    /// Whether orders shipped before the carrier was set get a parcel too.
    fn takes_earlier_orders(&self) -> bool;

    /// What the carrier knows about `tracking`, the number of the parcel `parcel_id` of `shipping.parcels`.
    async fn track(&self, parcel_id: &str, tracking: &str) -> anyhow::Result<Answer>;
}

pub(crate) struct Carrier {
    provider: Option<Arc<dyn CarrierProvider>>,
    share: Share,
    fake: Option<Arc<FakeCarrier>>,
}

impl Carrier {
    pub(crate) fn from_env(pool: &PgPool) -> anyhow::Result<Carrier> {
        Carrier::named(&env_text(PROVIDER_ENV)?, &env_text(FAKE_STEP_ENV)?, pool)
    }

    /// The carrier that the two settings name. The second is checked also when it is not used.
    pub(crate) fn named(provider: &str, fake_step: &str, pool: &PgPool) -> anyhow::Result<Carrier> {
        let fake_step = parse_fake_step(fake_step)?;
        match provider.trim() {
            "" => Ok(Carrier::new(None)),
            FAKE_PROVIDER => {
                tracing::warn!(
                    "shipping: {PROVIDER_ENV}={FAKE_PROVIDER}: the carrier is pretended and marks real orders as delivered"
                );
                let fake = Arc::new(FakeCarrier::new(pool.clone(), fake_step));
                Ok(Carrier {
                    fake: Some(fake.clone()),
                    ..Carrier::new(Some(fake))
                })
            }
            other => anyhow::bail!("{PROVIDER_ENV}={other:?} is not a known carrier (one of: {FAKE_PROVIDER})"),
        }
    }

    /// The pretended carrier while it is the one set, for the clicks of an operator.
    #[cfg_attr(not(test), expect(dead_code))]
    pub(crate) fn fake(&self) -> Option<&FakeCarrier> {
        self.fake.as_deref()
    }

    pub(crate) fn new(provider: Option<Arc<dyn CarrierProvider>>) -> Carrier {
        Carrier::with_share(provider, Share::new(CALLS_AT_ONCE, ANSWER_LIMIT))
    }

    pub(crate) fn with_share(provider: Option<Arc<dyn CarrierProvider>>, share: Share) -> Carrier {
        Carrier {
            provider,
            share,
            fake: None,
        }
    }

    /// `None` when no provider is set: then no parcel is made.
    pub(crate) fn name(&self) -> Option<&str> {
        self.provider.as_deref().map(CarrierProvider::name)
    }

    pub(crate) fn takes_earlier_orders(&self) -> bool {
        self.provider
            .as_deref()
            .is_some_and(CarrierProvider::takes_earlier_orders)
    }

    /// Asks about one parcel; a call over the cap waits for its turn within the time limit. The `Err` is what the
    /// operator reads, and it never means that the number is unknown.
    pub(crate) async fn track(&self, parcel_id: &str, tracking: &str) -> Result<Answer, String> {
        let Some(provider) = self.provider.as_deref() else {
            return Err("no carrier is set".into());
        };
        match self.share.wait_for(provider.track(parcel_id, tracking.trim())).await {
            Ok(Ok(answer)) => checked(answer),
            Ok(Err(e)) => Err(shown(&format!("{e:#}"))),
            Err(_) => Err("the carrier did not answer in time".into()),
        }
    }
}

fn parse_fake_step(raw: &str) -> anyhow::Result<u32> {
    match raw.trim() {
        "" => Ok(DEFAULT_FAKE_STEP),
        raw => raw.parse().ok().filter(|n| *n <= MAX_FAKE_STEP).ok_or_else(|| {
            anyhow::anyhow!("invalid {FAKE_STEP_ENV} {raw:?}: must be a whole number from 0 to {MAX_FAKE_STEP}")
        }),
    }
}

fn checked(mut answer: Answer) -> Result<Answer, String> {
    answer.ask_again = answer.ask_again.clamp(SOONEST_AGAIN, LATEST_AGAIN);
    let Some(parcel) = &mut answer.parcel else {
        return Ok(answer);
    };
    if parcel.events.len() > MAX_EVENTS {
        return Err(format!("the carrier told more than {MAX_EVENTS} events"));
    }
    if parcel.estimate.is_some_and(|at| micros(at).is_none()) {
        return Err("the carrier told an impossible estimate".into());
    }
    for event in &mut parcel.events {
        if event.key.is_empty() || event.key.len() > MAX_KEY_BYTES || event.key.chars().any(char::is_control) {
            return Err("the carrier told an event without a usable key".into());
        }
        if micros(event.at).is_none() {
            return Err("the carrier told an event at an impossible time".into());
        }
        event.word = shown(&event.word);
        event.place = shown(&event.place);
    }
    // A customer follows it, so a link that is not safe to follow is left out; the rest of the answer stands.
    if parcel
        .page
        .as_ref()
        .is_some_and(|page| page.scheme() != "https" || page.as_str().len() > MAX_PAGE_BYTES)
    {
        tracing::warn!("shipping: the carrier's page of a parcel is not a usable https address");
        parcel.page = None;
    }
    Ok(answer)
}

/// Microseconds since 1970, for years 1970 to 9999.
pub(crate) fn micros(at: SystemTime) -> Option<i64> {
    const YEAR_10000: Duration = Duration::from_secs(253_402_300_800);
    let since = at.duration_since(UNIX_EPOCH).ok().filter(|since| *since < YEAR_10000)?;
    i64::try_from(since.as_micros()).ok()
}

/// A foreign text without characters that show nothing or break a line, cut to [`MAX_TEXT_CHARS`].
pub(crate) fn shown(text: &str) -> String {
    let kept = text
        .chars()
        .filter(|c| !c.is_control() && !invisiblechars::is_invisible(*c));
    kept.take(MAX_TEXT_CHARS).collect::<String>().trim().to_owned()
}

#[cfg(test)]
#[path = "carrier_tests.rs"]
mod tests;

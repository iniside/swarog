//! Where parcel lockers come from. A provider is asked only through `Points`, which bounds how long an answer may
//! take and how many calls run at once. Searches and lookups of one code have a share of calls each, so searches,
//! which anybody can send, never keep an order from its locker.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use opsapi::Error;
use shippingapi::{
    Locker, LOCKER_NO_ANSWER, LOCKER_NO_PROVIDER, MAX_LOCKERS_FOUND, MAX_LOCKER_CODE_BYTES, MAX_LOCKER_QUERY_CHARS,
    MIN_LOCKER_QUERY_CHARS,
};
use tokio::sync::Semaphore;
use tokio::time::error::Elapsed;

use crate::points_fake::FakePoints;
use crate::service::{env_text, Service};

pub(crate) const PROVIDER_ENV: &str = "SHIPPING_POINTS_PROVIDER";
const FAKE_PROVIDER: &str = "fake";

const ANSWER_LIMIT: Duration = Duration::from_secs(5);
const SEARCHES_AT_ONCE: usize = 16;
const LOOKUPS_AT_ONCE: usize = 16;

/// A source of parcel lockers. A call is dropped when it takes too long.
#[async_trait]
pub(crate) trait PointsProvider: Send + Sync {
    /// At most `limit` lockers whose town, postal code or code fits `text`, whatever its case and Polish accents.
    async fn search(&self, text: &str, limit: usize) -> anyhow::Result<Vec<Locker>>;

    /// The locker with this code, `None` when there is none.
    async fn find(&self, code: &str) -> anyhow::Result<Option<Locker>>;
}

/// How many calls of one kind run at once and how long each may take.
pub(crate) struct Share {
    calls: Semaphore,
    limit: Duration,
}

impl Share {
    pub(crate) fn new(calls: usize, limit: Duration) -> Share {
        Share {
            calls: Semaphore::new(calls),
            limit,
        }
    }

    /// Runs `call` once a place is free; the wait counts into the time limit.
    pub(crate) async fn wait_for<T>(
        &self,
        call: impl Future<Output = anyhow::Result<T>>,
    ) -> Result<anyhow::Result<T>, Elapsed> {
        let asked = async {
            let _call = self.calls.acquire().await?;
            call.await
        };
        tokio::time::timeout(self.limit, asked).await
    }
}

pub(crate) struct Points {
    provider: Option<Arc<dyn PointsProvider>>,
    searches: Share,
    lookups: Share,
}

impl Points {
    pub(crate) fn new(provider: Option<Arc<dyn PointsProvider>>) -> Points {
        Points::with_shares(
            provider,
            Share::new(SEARCHES_AT_ONCE, ANSWER_LIMIT),
            Share::new(LOOKUPS_AT_ONCE, ANSWER_LIMIT),
        )
    }

    pub(crate) fn with_shares(provider: Option<Arc<dyn PointsProvider>>, searches: Share, lookups: Share) -> Points {
        Points {
            provider,
            searches,
            lookups,
        }
    }

    pub(crate) fn from_env() -> anyhow::Result<Points> {
        Ok(Points::new(provider_named(&env_text(PROVIDER_ENV)?)?))
    }

    fn provider(&self) -> Result<&dyn PointsProvider, Error> {
        self.provider
            .as_deref()
            .ok_or_else(|| Error::unavailable(format!("{LOCKER_NO_PROVIDER}: this shop has no parcel lockers")))
    }

    /// A search over the cap is refused at once: anybody can send one, so none may queue.
    pub(crate) async fn search(&self, query: &str) -> Result<Vec<Locker>, Error> {
        let text = checked_query(query)?;
        let provider = self.provider()?;
        let Ok(_call) = self.searches.calls.try_acquire() else {
            tracing::debug!("shipping: too many locker searches at once");
            return Err(no_answer());
        };
        let asked = provider.search(text, MAX_LOCKERS_FOUND);
        let mut found = answer(tokio::time::timeout(self.searches.limit, asked).await)?;
        found.truncate(MAX_LOCKERS_FOUND);
        Ok(found)
    }

    /// The locker with this code, spaces left out; `None` for an unknown code and for a text that cannot be one. A
    /// lookup over the cap waits for its turn within the time limit.
    pub(crate) async fn find(&self, code: &str) -> Result<Option<Locker>, Error> {
        let provider = self.provider()?;
        let code = without_spaces(code);
        if code.is_empty() || code.len() > MAX_LOCKER_CODE_BYTES {
            return Ok(None);
        }
        answer(self.lookups.wait_for(provider.find(&code)).await)
    }
}

pub(crate) fn without_spaces(code: &str) -> String {
    code.split_whitespace().collect()
}

fn checked_query(query: &str) -> Result<&str, Error> {
    let text = query.trim();
    let chars = text.chars().take(MAX_LOCKER_QUERY_CHARS + 1).count();
    if !(MIN_LOCKER_QUERY_CHARS..=MAX_LOCKER_QUERY_CHARS).contains(&chars) {
        return Err(Error::invalid(format!(
            "query must be {MIN_LOCKER_QUERY_CHARS} to {MAX_LOCKER_QUERY_CHARS} characters"
        )));
    }
    Ok(text)
}

fn answer<T>(said: Result<anyhow::Result<T>, Elapsed>) -> Result<T, Error> {
    let failed = match said {
        Ok(Ok(answer)) => return Ok(answer),
        Ok(Err(e)) => format!("{e:#}"),
        Err(_) => "no answer in time".into(),
    };
    tracing::warn!(error = %failed, "shipping: the source of parcel lockers did not answer");
    Err(no_answer())
}

fn no_answer() -> Error {
    Error::unavailable(format!(
        "{LOCKER_NO_ANSWER}: parcel lockers cannot be read now, try again"
    ))
}

pub(crate) fn provider_named(raw: &str) -> anyhow::Result<Option<Arc<dyn PointsProvider>>> {
    match raw.trim() {
        "" => Ok(None),
        FAKE_PROVIDER => {
            tracing::warn!("shipping: {PROVIDER_ENV}={FAKE_PROVIDER}: parcel lockers are invented, not real ones");
            Ok(Some(Arc::new(FakePoints::new())))
        }
        other => {
            anyhow::bail!("{PROVIDER_ENV}={other:?} is not a known source of parcel lockers (one of: {FAKE_PROVIDER})")
        }
    }
}

impl Service {
    pub(crate) async fn search_lockers(&self, query: String) -> Result<Vec<Locker>, Error> {
        self.points.search(&query).await
    }
}

#[cfg(test)]
#[path = "points_tests.rs"]
mod tests;

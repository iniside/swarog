//! What the page Payouts says when the last look for payouts at a provider failed: without it an empty page looks like a
//! provider that paid nothing out.

use std::time::Duration;

use paymentsapi::{FailedLook, PayoutLook, PayoutTrouble};

use super::*;

/// Under the deadline of the panel, which shows the store's copy also without an answer.
const LOOKS_LIMIT: Duration = Duration::from_secs(1);

const PROVIDERS_PAGE: &str = "Economy → Charging providers";

/// `2027-01-31T10:20:30.000Z` as the other times of the page.
fn minute(at: &str) -> String {
    match (at.get(..10), at.get(11..16)) {
        (Some(day), Some(time)) => format!("{day} {time} UTC"),
        _ => at.to_string(),
    }
}

/// What is wrong and what to do about it; `what` is what could not be read.
fn advice(trouble: PayoutTrouble, what: &str) -> String {
    match trouble {
        PayoutTrouble::KeyRefused => {
            format!("the provider does not accept the key. Enter a valid one on {PROVIDERS_PAGE}.")
        }
        PayoutTrouble::NoRight => format!(
            "the key may not read {what}. At the provider, give the restricted key the rights to read payouts, the \
             balance, charges and disputes, or enter a key that has them on {PROVIDERS_PAGE}."
        ),
        PayoutTrouble::NoAnswer => {
            "the provider gave no usable answer. There is nothing to do now; if it stays so for a \
                                    day, see whether the provider reports an outage."
                .to_string()
        }
        PayoutTrouble::Other => "something unexpected went wrong. If it stays so for a day, look into the log of the \
                                 payments module."
            .to_string(),
    }
}

fn failure(provider: &str, look: &PayoutLook) -> Option<(PayoutTrouble, String)> {
    let since = match &look.ended_at {
        Some(at) => format!("The last look that worked ended on {}.", minute(at)),
        None => "No look has worked yet.".to_string(),
    };
    if let Some(FailedLook { at, trouble }) = &look.failed {
        let again = match trouble {
            PayoutTrouble::Other => "within a day",
            _ => "every ten minutes",
        };
        let words = format!(
            "The last look for payouts at {provider} failed on {}: {} It is tried again by itself {again}. \
             {since} Until a look works, payouts can be missing here, and \"Paid, but in no payout\" can miss orders.",
            minute(at),
            advice(*trouble, "payouts"),
        );
        return Some((*trouble, words));
    }
    let FailedLook { at, trouble } = look.lines_failed.as_ref()?;
    let words = format!(
        "The last try to read what is in a payout of {provider} failed on {}: {} It is tried again by itself, with pauses \
         of up to six hours. Until then the payout stays incomplete.",
        minute(at),
        advice(*trouble, "what is in a payout"),
    );
    Some((*trouble, words))
}

/// `None` when the last looks worked, and when an older `payments` cannot tell.
fn banner_of(looks: Result<Vec<PayoutLook>, Error>) -> Option<Banner> {
    let looks = match looks {
        Ok(looks) => looks,
        Err(e) if e.status == Status::NotFound => return None,
        Err(e) => {
            tracing::warn!(error = %e.msg, "store: payments does not tell how the looks for payouts went");
            return Some(Banner {
                tone: Tone::Warn,
                text:
                    "The payments module does not answer, so it is not known whether the last look for payouts worked. \
                       What is here was copied before."
                        .to_string(),
            });
        }
    };
    let failures: Vec<_> = looks.iter().filter_map(|look| failure(&look.provider, look)).collect();
    if failures.is_empty() {
        return None;
    }
    let needs_somebody =
        |(trouble, _): &(PayoutTrouble, String)| matches!(trouble, PayoutTrouble::KeyRefused | PayoutTrouble::NoRight);
    let tone = if failures.iter().any(needs_somebody) {
        Tone::Err
    } else {
        Tone::Warn
    };
    let words: Vec<String> = failures.into_iter().map(|(_, words)| words).collect();
    Some(Banner {
        tone,
        text: words.join(" "),
    })
}

impl StoreAdmin {
    pub(super) async fn payout_looks_banner(&self) -> Option<Banner> {
        let looks = match self.svc.payouts.get() {
            Some(payouts) => tokio::time::timeout(LOOKS_LIMIT, payouts.payout_looks())
                .await
                .unwrap_or_else(|_| Err(Error::unavailable("no answer came in time"))),
            None => Err(Error::unavailable("payments is not connected")),
        };
        banner_of(looks)
    }
}

#[cfg(test)]
#[path = "admin_payout_looks_tests.rs"]
mod tests;

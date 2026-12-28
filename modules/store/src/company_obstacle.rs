//! What keeps a cart from being ordered for a company, judged alike for its quote and its checkout.

use companiesapi::OrderLimit;
use opsapi::Error;
use storeapi::{CompanyObstacle, CompanyOrderLimit, VatBreakdown, COMPANY_OVER_LIMIT, COMPANY_VAT_UNKNOWN};

use crate::vat::{breakdown, unrated, Taxed, Unrated};

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Obstacle {
    VatUnknown(Unrated),
    OverLimit(CompanyOrderLimit),
}

/// The VAT of an order in `currency` of these `lines` and its delivery, and what is in its way. `limit` is that
/// of the buyer. Without every rate the net total is not known, so that is told before the limit.
pub(crate) fn judge(
    limit: Option<&OrderLimit>,
    currency: &str,
    lines: &[Taxed],
    delivery: Option<Taxed>,
) -> (Option<VatBreakdown>, Option<Obstacle>) {
    let vat = breakdown(lines.iter().copied(), delivery);
    let over = |(vat, limit): &(&VatBreakdown, &OrderLimit)| limit.currency != currency || vat.net > limit.amount;
    let obstacle = match unrated(lines, delivery) {
        Some(unrated) => Some(Obstacle::VatUnknown(unrated)),
        None => vat.as_ref().zip(limit).filter(over).map(|(_, limit)| {
            Obstacle::OverLimit(CompanyOrderLimit {
                amount: limit.amount,
                currency: limit.currency.clone(),
            })
        }),
    };
    (vat, obstacle)
}

impl Obstacle {
    /// As the quote tells it; `positions` are those of the judged lines among the asked ones.
    pub(crate) fn told(self, positions: &[u32]) -> CompanyObstacle {
        match self {
            Obstacle::VatUnknown(unrated) => CompanyObstacle {
                reason: COMPANY_VAT_UNKNOWN.into(),
                lines: unrated.lines.iter().map(|&at| positions[at]).collect(),
                delivery: unrated.delivery,
                limit: None,
            },
            Obstacle::OverLimit(limit) => CompanyObstacle {
                reason: COMPANY_OVER_LIMIT.into(),
                lines: Vec::new(),
                delivery: false,
                limit: Some(limit),
            },
        }
    }

    /// The refusal of a checkout, whose judged lines are the asked ones.
    pub(crate) fn into_error(self) -> Error {
        let unrated = match self {
            Obstacle::VatUnknown(unrated) => unrated,
            Obstacle::OverLimit(CompanyOrderLimit { amount, currency }) => {
                return Error::conflict(format!(
                "{COMPANY_OVER_LIMIT}: {amount} {currency}: the order is over the net limit of the buyer (minor units)"
            ))
            }
        };
        let lines: Vec<String> = unrated.lines.iter().map(usize::to_string).collect();
        let mut named = Vec::new();
        if !lines.is_empty() {
            named.push(format!("the lines {} (counted from 0)", lines.join(", ")));
        }
        if unrated.delivery {
            named.push("the delivery".to_owned());
        }
        Error::conflict(format!(
            "{COMPANY_VAT_UNKNOWN}: no known VAT rate for {}",
            named.join(" and ")
        ))
    }
}

#[cfg(test)]
#[path = "company_obstacle_tests.rs"]
mod tests;

//! Whether a cart is the one a manager approved, judged alike for its quote and its checkout.

use std::collections::BTreeMap;

use opsapi::Error;
use sqlx::{PgConnection, PgExecutor};
use storeapi::{
    ApprovalFit, CartLine, VatBreakdown, COMPANY_APPROVAL_EXPIRED, COMPANY_APPROVAL_HIGHER_TOTAL,
    COMPANY_APPROVAL_NOT_APPROVED, COMPANY_APPROVAL_OTHER_DELIVERY, COMPANY_APPROVAL_OTHER_LINES,
    COMPANY_APPROVAL_UNKNOWN, COMPANY_APPROVAL_USED,
};

use crate::catalog::is_uuid_text;
use crate::service::internal;

const READ_SQL: &str = "SELECT * FROM store.approval_terms($1, $2, $3, now())";
const LOCK_SQL: &str = "SELECT * FROM store.lock_approval_terms($1, $2, $3)";

/// The time is that of the write and not of its transaction, which may have waited for the order before.
const TIE_SQL: &str = "\
INSERT INTO store.company_approval_orders (order_id, approval_id, created_at) VALUES ($1, $2, clock_timestamp())";

/// The request as somebody asks for it: of one buyer and one company.
#[derive(Clone, Copy)]
pub(crate) struct Named<'a> {
    pub(crate) id: &'a str,
    pub(crate) company_id: &'a str,
    pub(crate) buyer: &'a str,
}

/// What the request approves, and how it stands. `product_ids` are distinct.
#[derive(Clone, Debug, sqlx::FromRow)]
pub(crate) struct Terms {
    standing: String,
    order_id: Option<String>,
    currency: String,
    total: i64,
    net_total: i64,
    delivery_key: Option<String>,
    product_ids: Vec<String>,
    quantities: Vec<i64>,
}

/// A cart at the prices the company pays now.
pub(crate) struct Priced<'a> {
    pub(crate) lines: &'a [CartLine],
    /// The positions of the lines that are not in `total`.
    pub(crate) left_out: &'a [u32],
    pub(crate) currency: &'a str,
    pub(crate) method: Option<&'a str>,
    pub(crate) total: i64,
    /// `None` while a rate is not known, which alone keeps the cart from being ordered.
    pub(crate) vat: Option<&'a VatBreakdown>,
}

/// Why an approval does not count for a cart.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Misfit {
    /// None of this buyer for this company.
    Unknown,
    /// How it stands instead.
    NotApproved(String),
    Expired,
    /// By this order.
    Used(Option<String>),
    OtherLines {
        /// The positions of the lines whose product was approved in another quantity or not at all.
        lines: Vec<u32>,
        /// The approved products that no line asks for.
        missing: Vec<String>,
    },
    OtherDelivery,
    HigherTotal,
}

pub(crate) async fn read(db: impl PgExecutor<'_>, named: Named<'_>) -> Result<Option<Terms>, Error> {
    fetch(db, READ_SQL, named).await
}

/// Holds the request until the transaction ends. The products of the cart are locked before it.
pub(crate) async fn lock_on(conn: &mut PgConnection, named: Named<'_>) -> Result<Option<Terms>, Error> {
    fetch(conn, LOCK_SQL, named).await
}

async fn fetch(db: impl PgExecutor<'_>, sql: &'static str, named: Named<'_>) -> Result<Option<Terms>, Error> {
    if !is_uuid_text(named.id) {
        return Ok(None);
    }
    sqlx::query_as(sql)
        .bind(named.company_id)
        .bind(named.id)
        .bind(named.buyer)
        .fetch_optional(db)
        .await
        .map_err(internal)
}

/// Uses the approval up for the order, in the transaction that locked it and made the order.
pub(crate) async fn tie_on(conn: &mut PgConnection, order_id: &str, approval_id: &str) -> Result<(), Error> {
    sqlx::query(TIE_SQL)
        .bind(order_id)
        .bind(approval_id)
        .execute(conn)
        .await
        .map_err(internal)?;
    Ok(())
}

/// Why the approval does not count for the cart; `None` when it does.
pub(crate) fn misfit(terms: Option<&Terms>, cart: &Priced<'_>) -> Option<Misfit> {
    let Some(terms) = terms else {
        return Some(Misfit::Unknown);
    };
    match terms.standing.as_str() {
        "approved" => {}
        "ordered" => return Some(Misfit::Used(terms.order_id.clone())),
        "expired" => return Some(Misfit::Expired),
        other => return Some(Misfit::NotApproved(other.to_owned())),
    }
    let approved = terms.product_ids.iter().map(String::as_str);
    let approved: BTreeMap<&str, i64> = approved.zip(terms.quantities.iter().copied()).collect();
    let mut asked: BTreeMap<&str, i64> = BTreeMap::new();
    for line in cart.lines {
        *asked.entry(line.product_id.as_str()).or_default() += line.quantity;
    }
    let differs = |at: u32, id: &str| cart.left_out.contains(&at) || approved.get(id) != asked.get(id);
    let lines: Vec<u32> = (0u32..)
        .zip(cart.lines)
        .filter(|(at, line)| differs(*at, &line.product_id))
        .map(|(at, _)| at)
        .collect();
    let missing: Vec<String> = approved
        .keys()
        .filter(|id| !asked.contains_key(*id))
        .map(|id| (*id).to_owned())
        .collect();
    if !lines.is_empty() || !missing.is_empty() {
        return Some(Misfit::OtherLines { lines, missing });
    }
    if terms.delivery_key.as_deref() != cart.method {
        return Some(Misfit::OtherDelivery);
    }
    let higher = cart.total > terms.total || cart.vat.is_some_and(|vat| vat.net > terms.net_total);
    (terms.currency != cart.currency || higher).then_some(Misfit::HigherTotal)
}

impl Misfit {
    fn word(&self) -> &'static str {
        match self {
            Misfit::Unknown => COMPANY_APPROVAL_UNKNOWN,
            Misfit::NotApproved(_) => COMPANY_APPROVAL_NOT_APPROVED,
            Misfit::Expired => COMPANY_APPROVAL_EXPIRED,
            Misfit::Used(_) => COMPANY_APPROVAL_USED,
            Misfit::OtherLines { .. } => COMPANY_APPROVAL_OTHER_LINES,
            Misfit::OtherDelivery => COMPANY_APPROVAL_OTHER_DELIVERY,
            Misfit::HigherTotal => COMPANY_APPROVAL_HIGHER_TOTAL,
        }
    }

    /// The refusal of a checkout.
    pub(crate) fn into_error(self) -> Error {
        let word = self.word();
        let why = match self {
            Misfit::Unknown => "the caller has no such request for this company".to_owned(),
            Misfit::NotApproved(state) => format!("the request is {state}"),
            Misfit::Expired => "the request ran out".to_owned(),
            Misfit::Used(_) => "an order was made with the approval".to_owned(),
            Misfit::OtherLines { .. } => "the cart has other lines than were approved".to_owned(),
            Misfit::OtherDelivery => "another delivery method was approved".to_owned(),
            Misfit::HigherTotal => "the order costs more than was approved, or in another currency".to_owned(),
        };
        Error::conflict(format!("{word}: {why}"))
    }
}

/// As the quote tells it.
pub(crate) fn told(misfit: Option<Misfit>) -> ApprovalFit {
    let reason = misfit.as_ref().map(|misfit| misfit.word().to_owned());
    let (lines, missing, order_id) = match misfit {
        Some(Misfit::OtherLines { lines, missing }) => (lines, missing, None),
        Some(Misfit::Used(order_id)) => (Vec::new(), Vec::new(), order_id),
        _ => (Vec::new(), Vec::new(), None),
    };
    ApprovalFit {
        reason,
        lines,
        missing,
        order_id,
    }
}

#[cfg(test)]
#[path = "company_approval_fit_tests.rs"]
mod tests;

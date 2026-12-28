//! A buyer asks the managers of a company to approve an order over their limit, sends a new revision of a request and
//! takes one back.

use std::time::Duration;

use bus::AnyTx;
use companiesapi::Company;
use opsapi::{Error, Identity};
use serde::Serialize;
use sqlx::types::Json;
use sqlx::{Connection, PgConnection};
use storeapi::{
    ApprovalState, CartLine, CompanyApproval, COMPANY_APPROVALS_FULL, COMPANY_APPROVAL_NOT_NEEDED, COMPANY_NOT_ALLOWED,
    MAX_APPROVAL_TEXT_BYTES, MAX_OPEN_APPROVALS,
};
use storeevents::{CompanyApprovalChanged, CompanyApprovalState, COMPANY_APPROVAL_CHANGED};

use crate::cart_products::{self, check_shown, product_ids, OrderableCart};
use crate::company_approval_read::{check_approval_id, state_text};
use crate::families::check_text;
use crate::order_delivery;
use crate::orders::check_idempotency_key;
use crate::quote::check_asked;
use crate::service::{caller, internal, Service};

/// How long a request waits for a manager.
pub(crate) const WAITS: Duration = Duration::from_secs(14 * 24 * 60 * 60);

const SEND_SQL: &str = "SELECT outcome, made FROM store.send_approval($1, $2, $3, $4, $5, $6)";
const REVISE_SQL: &str = "SELECT store.revise_approval($1, $2, $3, $4, $5, $6, $7, $8), $6";
const WITHDRAW_SQL: &str = "SELECT store.withdraw_approval($1, $2, $3, $4, $5)";

/// What a buyer sends. The caller, the company, `key`, `lines`, `delivery_method` and `note` identify the contents;
/// `shown_total` only guards that they are stored.
#[derive(Clone, Debug)]
pub(crate) struct ApprovalRequest {
    pub(crate) lines: Vec<CartLine>,
    pub(crate) key: String,
    pub(crate) delivery_method: Option<String>,
    pub(crate) shown_total: i64,
    pub(crate) code: Option<String>,
    pub(crate) note: Option<String>,
}

/// The request a buyer changes, as they saw it.
#[derive(Clone, Debug)]
pub(crate) struct Seen {
    pub(crate) approval_id: String,
    pub(crate) state: ApprovalState,
    pub(crate) revision: i64,
}

impl Seen {
    fn checked(
        approval_id: String,
        state: Option<ApprovalState>,
        revision: i64,
        open: &[ApprovalState],
    ) -> Result<Seen, Error> {
        let Some(state) = state.filter(|state| open.contains(state)) else {
            return Err(Error::invalid("seen_state is not one a request takes this change from"));
        };
        check_revision(revision)?;
        Ok(Seen {
            approval_id,
            state,
            revision,
        })
    }
}

/// How the storing of priced contents ended.
enum Stored {
    /// Under the key: now or before.
    Sent,
    Full,
    Changed,
    /// Not at all: the account was deleted.
    Gone,
}

/// The contents of a revision as `store.add_approval_revision` takes them.
#[derive(Serialize)]
struct Asked<'a> {
    currency: &'a str,
    total: i64,
    net_total: i64,
    limit_amount: i64,
    limit_currency: String,
    delivery_key: Option<&'a str>,
    delivery_pl: Option<&'a str>,
    delivery_en: Option<&'a str>,
    delivery_kind: Option<&'a str>,
    delivery_price: Option<i64>,
    delivery_vat_rate_bp: Option<i32>,
    note: Option<&'a str>,
    lines: Vec<AskedLine<'a>>,
}

#[derive(Serialize)]
struct AskedLine<'a> {
    idx: usize,
    product_id: &'a str,
    title: &'a str,
    quantity: i64,
    unit_price: i64,
    vat_rate_bp: Option<i32>,
}

pub(crate) fn check_revision(seen: i64) -> Result<(), Error> {
    if seen < 1 {
        return Err(Error::invalid("seen_revision must be at least 1"));
    }
    Ok(())
}

/// The text without the spaces around it; a blank one is none.
pub(crate) fn written(what: &str, text: Option<&str>) -> Result<Option<String>, Error> {
    let text = text.map(str::trim).filter(|text| !text.is_empty());
    if let Some(text) = text {
        check_text(what, text, MAX_APPROVAL_TEXT_BYTES)?;
    }
    Ok(text.map(str::to_owned))
}

/// Checks the request and writes its note as it is stored.
fn checked(mut request: ApprovalRequest) -> Result<ApprovalRequest, Error> {
    check_idempotency_key(&request.key)?;
    check_asked(&request.lines, request.delivery_method.as_deref())?;
    request.note = written("note", request.note.as_deref())?;
    Ok(request)
}

impl Service {
    /// `Storefront::ask_company_approval`. The company is asked for first, so nobody reads a request after they left it.
    pub(crate) async fn ask_company_approval(
        &self,
        identity: Identity,
        company_id: String,
        request: ApprovalRequest,
    ) -> Result<CompanyApproval, Error> {
        let user = caller(&identity, "asking for an approval")?;
        self.send(&identity, &user, &company_id, request, None).await
    }

    /// `Storefront::revise_company_approval`.
    pub(crate) async fn revise_company_approval(
        &self,
        identity: Identity,
        company_id: String,
        approval_id: String,
        seen_state: Option<ApprovalState>,
        seen_revision: i64,
        request: ApprovalRequest,
    ) -> Result<CompanyApproval, Error> {
        let user = caller(&identity, "revising a request for approval")?;
        let open = [ApprovalState::Waiting, ApprovalState::ChangesWanted];
        let seen = Seen::checked(approval_id, seen_state, seen_revision, &open)?;
        self.send(&identity, &user, &company_id, request, Some(&seen)).await
    }

    /// `Storefront::withdraw_company_approval`.
    pub(crate) async fn withdraw_company_approval(
        &self,
        identity: Identity,
        company_id: String,
        approval_id: String,
        seen_state: Option<ApprovalState>,
        seen_revision: i64,
    ) -> Result<CompanyApproval, Error> {
        let user = caller(&identity, "withdrawing a request for approval")?;
        let open = [
            ApprovalState::Waiting,
            ApprovalState::ChangesWanted,
            ApprovalState::Approved,
        ];
        let seen = Seen::checked(approval_id, seen_state, seen_revision, &open)?;
        let company = self.company_of_buyer(&identity, &company_id).await?;
        check_approval_id(&seen.approval_id)?;
        let withdrawn: bool = sqlx::query_scalar(WITHDRAW_SQL)
            .bind(&company.id)
            .bind(&user)
            .bind(&seen.approval_id)
            .bind(seen.revision)
            .bind(state_text(seen.state))
            .fetch_one(&self.pool)
            .await
            .map_err(internal)?;
        let now = self.approval_of_buyer(&user, &company.id, &seen.approval_id).await?;
        if withdrawn {
            Ok(now)
        } else {
            Err(changed(&now))
        }
    }

    /// Sends a first revision, or the next one of `seen`, and answers the request.
    async fn send(
        &self,
        identity: &Identity,
        user: &str,
        company_id: &str,
        request: ApprovalRequest,
        seen: Option<&Seen>,
    ) -> Result<CompanyApproval, Error> {
        let request = checked(request)?;
        let company = self.company_of_buyer(identity, company_id).await?;
        if let Some(seen) = seen {
            check_approval_id(&seen.approval_id)?;
        }
        if let Some(sent) = self.approval_of_key(user, &company.id, &request, seen).await? {
            return Ok(sent);
        }
        match (self.store_revision(user, &company, &request, seen).await?, seen) {
            (Stored::Sent, _) => self
                .approval_of_key(user, &company.id, &request, seen)
                .await?
                .ok_or_else(|| internal("a request for approval vanished after it was made")),
            (Stored::Changed, Some(seen)) => {
                let now = self.approval_of_buyer(user, &company.id, &seen.approval_id).await?;
                Err(changed(&now))
            }
            (Stored::Gone, _) => Err(Error::forbidden(format!(
                "{COMPANY_NOT_ALLOWED}: the caller may not buy for this company"
            ))),
            (Stored::Full | Stored::Changed, _) => Err(Error::conflict(format!(
                "{COMPANY_APPROVALS_FULL}: at most {MAX_OPEN_APPROVALS} open requests per buyer and company"
            ))),
        }
    }

    /// Prices the contents and stores them unless their key was used meanwhile. `store.company_approval_changed` tells
    /// of new ones in the transaction that stores them.
    async fn store_revision(
        &self,
        user: &str,
        company: &Company,
        request: &ApprovalRequest,
        seen: Option<&Seen>,
    ) -> Result<Stored, Error> {
        let mut conn = self.pool.acquire().await.map_err(internal)?;
        let asked = self.asked_on(&mut conn, company, request).await?;
        let mut tx = conn.begin().await.map_err(internal)?;
        let sql = sqlx::query_as(if seen.is_some() { REVISE_SQL } else { SEND_SQL })
            .bind(&company.id)
            .bind(user)
            .bind(&request.key)
            .bind(WAITS.as_secs_f64())
            .bind(&asked);
        let sql = match seen {
            Some(seen) => sql
                .bind(&seen.approval_id)
                .bind(seen.revision)
                .bind(state_text(seen.state)),
            None => sql.bind(MAX_OPEN_APPROVALS),
        };
        let (outcome, id): (String, Option<String>) = sql.fetch_one(&mut *tx).await.map_err(internal)?;
        let stored = match (outcome.as_str(), id) {
            ("sent", Some(approval_id)) => {
                let waits = CompanyApprovalChanged {
                    approval_id,
                    company_id: company.id.clone(),
                    user_id: user.to_owned(),
                    revision: seen.map_or(1, |seen| seen.revision + 1),
                    state: CompanyApprovalState::Waiting,
                };
                self.tell(&mut tx, &waits).await?;
                Stored::Sent
            }
            ("used", _) => Stored::Sent,
            ("full", _) => Stored::Full,
            ("changed", _) => Stored::Changed,
            ("gone", _) => Stored::Gone,
            (other, _) => return Err(internal(format!("unknown outcome of a sending {other:?}"))),
        };
        tx.commit().await.map_err(internal)?;
        Ok(stored)
    }

    /// Tells how the request stands in the transaction that made it so.
    pub(crate) async fn tell(&self, tx: &mut PgConnection, now: &CompanyApprovalChanged) -> Result<(), Error> {
        self.bus
            .emit_tx(AnyTx::new(tx), &COMPANY_APPROVAL_CHANGED, now)
            .await
            .map_err(internal)
    }

    /// The contents at the prices of now, or why the company's checkout would refuse them for more than the limit.
    async fn asked_on(
        &self,
        conn: &mut PgConnection,
        company: &Company,
        request: &ApprovalRequest,
    ) -> Result<Json<serde_json::Value>, Error> {
        let products = cart_products::read_on(&mut *conn, &product_ids(&request.lines)).await?;
        let cart = OrderableCart::of(&request.lines, &products)?;
        let method = request.delivery_method.as_deref();
        let delivery = order_delivery::choose_on(&mut *conn, method, cart.currency).await?;
        let priced = self
            .price_for_company_on(conn, company, &cart, delivery.as_ref(), request.code.is_some())
            .await?;
        let total = priced.cart.products_total + priced.delivery;
        check_shown(Some(request.shown_total), total)?;
        let (Some(vat), Some(limit)) = (priced.vat, priced.over_limit) else {
            return Err(Error::conflict(format!(
                "{COMPANY_APPROVAL_NOT_NEEDED}: the buyer may order this without an approval"
            )));
        };
        let of_lines = cart.rows.iter().zip(priced.cart.lines.iter().flatten());
        let lines = of_lines.enumerate().map(|(idx, (row, paid))| AskedLine {
            idx,
            product_id: &row.id,
            title: &row.title,
            quantity: paid.pieces.quantity,
            unit_price: paid.unit_price,
            vat_rate_bp: row.vat_rate_bp,
        });
        let delivery = delivery.as_ref();
        let asked = Asked {
            currency: cart.currency,
            total,
            net_total: vat.net,
            limit_amount: limit.amount,
            limit_currency: limit.currency,
            delivery_key: delivery.map(|d| d.method.key.as_str()),
            delivery_pl: delivery.map(|d| d.name_pl.as_str()),
            delivery_en: delivery.map(|d| d.name_en.as_str()),
            delivery_kind: delivery.and_then(|d| d.method.kind.as_deref()),
            delivery_price: delivery.map(|_| priced.delivery),
            delivery_vat_rate_bp: delivery.and_then(|d| d.vat_rate_bp),
            note: request.note.as_deref(),
            lines: lines.collect(),
        };
        serde_json::to_value(&asked).map(Json).map_err(internal)
    }
}

pub(crate) fn changed(now: &CompanyApproval) -> Error {
    let (state, revision) = (state_text(now.state), now.revision);
    Error::conflict(format!(
        "{}: the request is {state} at revision {revision}",
        storeapi::COMPANY_APPROVAL_CHANGED
    ))
}

#[cfg(test)]
#[path = "company_approval_changes_tests.rs"]
pub(crate) mod changes_tests;
#[cfg(test)]
#[path = "company_approvals_tests.rs"]
pub(crate) mod tests;

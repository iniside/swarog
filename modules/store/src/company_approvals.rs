//! A buyer asks the managers of a company to approve an order over their limit.

use std::time::Duration;

use companiesapi::Company;
use opsapi::{Error, Identity};
use serde::Serialize;
use sqlx::types::Json;
use storeapi::{
    CartLine, CompanyApproval, COMPANY_APPROVALS_FULL, COMPANY_APPROVAL_NOT_NEEDED, MAX_APPROVAL_TEXT_BYTES,
    MAX_OPEN_APPROVALS,
};

use crate::cart_products::{self, check_shown, product_ids, OrderableCart};
use crate::families::check_text;
use crate::order_delivery;
use crate::orders::check_idempotency_key;
use crate::quote::check_asked;
use crate::service::{caller, internal, Service};

/// How long a request waits for a manager.
pub(crate) const WAITS: Duration = Duration::from_secs(14 * 24 * 60 * 60);

const ASK_SQL: &str = "SELECT store.ask_company_approval($1, $2, $3, $4, $5, $6)";

/// What a buyer sends. The caller, the company, `key`, `lines`, `delivery_method` and `note` identify the request;
/// `shown_total` only guards that it is made.
#[derive(Clone, Debug)]
pub(crate) struct ApprovalRequest {
    pub(crate) lines: Vec<CartLine>,
    pub(crate) key: String,
    pub(crate) delivery_method: Option<String>,
    pub(crate) shown_total: i64,
    pub(crate) code: Option<String>,
    pub(crate) note: Option<String>,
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

/// Checks the request and takes the spaces around its note away; a blank note is none.
fn checked(mut request: ApprovalRequest) -> Result<ApprovalRequest, Error> {
    check_idempotency_key(&request.key)?;
    check_asked(&request.lines, request.delivery_method.as_deref())?;
    let note = request.note.as_deref().map(str::trim).filter(|note| !note.is_empty());
    if let Some(note) = note {
        check_text("note", note, MAX_APPROVAL_TEXT_BYTES)?;
    }
    request.note = note.map(str::to_owned);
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
        let request = checked(request)?;
        let company = self.company_of_buyer(&identity, &company_id).await?;
        if let Some(sent) = self.approval_of_key(&user, &company.id, &request).await? {
            return Ok(sent);
        }
        if !self.send_approval(&user, &company, &request).await? {
            return Err(Error::conflict(format!(
                "{COMPANY_APPROVALS_FULL}: at most {MAX_OPEN_APPROVALS} open requests per buyer and company"
            )));
        }
        self.approval_of_key(&user, &company.id, &request)
            .await?
            .ok_or_else(|| internal("a request for approval vanished after it was made"))
    }

    /// Prices the request and stores it unless its key was used meanwhile; false when the buyer has too many open.
    async fn send_approval(&self, user: &str, company: &Company, request: &ApprovalRequest) -> Result<bool, Error> {
        let mut conn = self.pool.acquire().await.map_err(internal)?;
        let products = cart_products::read_on(&mut conn, &product_ids(&request.lines)).await?;
        let cart = OrderableCart::of(&request.lines, &products)?;
        let method = request.delivery_method.as_deref();
        let delivery = order_delivery::choose_on(&mut conn, method, cart.currency).await?;
        let priced = self
            .price_for_company_on(&mut conn, company, &cart, delivery.as_ref(), request.code.is_some())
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
        sqlx::query_scalar(ASK_SQL)
            .bind(&company.id)
            .bind(user)
            .bind(&request.key)
            .bind(WAITS.as_secs_f64())
            .bind(MAX_OPEN_APPROVALS)
            .bind(Json(&asked))
            .fetch_one(&mut *conn)
            .await
            .map_err(internal)
    }
}

#[cfg(test)]
#[path = "company_approvals_tests.rs"]
mod tests;

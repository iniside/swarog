//! The orders made for a company, read by its managers and accountants.

use companiesapi::CompanyRole;
use opsapi::{Error, Identity};
use storeapi::{CompanyOrder, CompanyOrderPage, Order, OrderPage, COMPANY_ORDERS_NOT_ALLOWED};

use crate::catalog::{decode_cursor, is_uuid_text, resolve_limit};
use crate::order_read::page_on;
use crate::service::{caller, internal, Service};

const COMPANY_ORDERS_SQL: &str = "\
SELECT o.id FROM store.order_companies co JOIN store.orders o ON o.id = co.order_id \
 WHERE co.company_id = $1 \
   AND ($2::text IS NULL OR (o.created_at, o.id) < \
        (SELECT c.created_at, c.id FROM store.orders c JOIN store.order_companies cc ON cc.order_id = c.id \
          WHERE c.id = $2 AND cc.company_id = $1)) \
 ORDER BY o.created_at DESC, o.id DESC LIMIT $3";

/// Who sees what others do for the company.
pub(crate) const READERS: [CompanyRole; 2] = [CompanyRole::Manager, CompanyRole::Accountant];

/// Names every field it tells, so a new one of `Order` stays with the person who made it.
fn told(o: Order) -> CompanyOrder {
    CompanyOrder {
        id: o.id,
        number: o.number,
        user_id: o.user_id,
        state: o.state,
        created_at: o.created_at,
        currency: o.currency,
        products_total: o.lines.iter().map(|l| l.unit_price * l.quantity).sum(),
        lines: o.lines,
        delivery: o.delivery.as_ref().map(|d| d.price),
        delivery_net: o.delivery.and_then(|d| d.net_price),
        total: o.total,
        vat: o.vat,
        approval_id: o.approval_id,
        refunded: match o.refunded_at {
            Some(_) => Some(o.total),
            None => o.refunded_in_parts,
        },
    }
}

impl Service {
    /// The id of the company as it is stored, when the caller is one of `roles` in it now. Everybody else gets the
    /// same `refusal`.
    pub(crate) async fn company_of_role(
        &self,
        identity: &Identity,
        company_id: &str,
        roles: &[CompanyRole],
        refusal: &str,
    ) -> Result<String, Error> {
        let user = caller(identity, "acting for a company")?;
        let not_allowed = || Error::forbidden(refusal);
        if !is_uuid_text(company_id) {
            return Err(not_allowed());
        }
        let company_id = company_id.to_ascii_lowercase();
        let asked = company_id.clone();
        let role = self.ask_companies(|companies| async move { companies.company_role(user, asked).await });
        match role.await? {
            Some(role) if roles.contains(&role) => Ok(company_id),
            _ => Err(not_allowed()),
        }
    }

    async fn company_of_reader(&self, identity: &Identity, company_id: &str) -> Result<String, Error> {
        let refusal = format!("{COMPANY_ORDERS_NOT_ALLOWED}: the caller may not see the orders of this company");
        self.company_of_role(identity, company_id, &READERS, &refusal).await
    }

    /// `Storefront::company_orders`. The role is asked for before a connection is taken.
    pub(crate) async fn company_orders(
        &self,
        identity: Identity,
        company_id: String,
        cursor: String,
        limit: i64,
    ) -> Result<CompanyOrderPage, Error> {
        let after = decode_cursor(&cursor)?;
        let limit = resolve_limit(limit)?;
        let company_id = self.company_of_reader(&identity, &company_id).await?;
        let mut conn = self.pool.acquire().await.map_err(internal)?;
        let ids: Vec<String> = sqlx::query_scalar(COMPANY_ORDERS_SQL)
            .bind(&company_id)
            .bind(after)
            .bind(limit + 1)
            .fetch_all(&mut *conn)
            .await
            .map_err(internal)?;
        let OrderPage { items, next_cursor } = page_on(&mut conn, ids, limit).await?;
        Ok(CompanyOrderPage {
            items: items.into_iter().map(told).collect(),
            next_cursor,
        })
    }

    /// `Storefront::company_order`.
    pub(crate) async fn company_order(
        &self,
        identity: Identity,
        company_id: String,
        order_id: String,
    ) -> Result<CompanyOrder, Error> {
        let company_id = self.company_of_reader(&identity, &company_id).await?;
        let found = match is_uuid_text(&order_id) {
            true => self.load_order(&order_id).await?,
            false => None,
        };
        found
            .filter(|o| o.company.as_ref().is_some_and(|c| c.id == company_id))
            .map(told)
            .ok_or_else(|| Error::not_found("no such order"))
    }
}

#[cfg(test)]
#[path = "company_orders_tests.rs"]
mod tests;

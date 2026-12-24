use opsapi::{Error, Identity};
use shippingapi::{
    Address, OrderAddress, Shipment, ShipmentPage, ShipmentStatus, COUNTRY_CODE_BYTES, DEFAULT_PAGE_LIMIT,
    MAX_ADDRESS_LINE_BYTES, MAX_CITY_BYTES, MAX_CURSOR_BYTES, MAX_EMAIL_BYTES, MAX_PAGE_LIMIT, MAX_PHONE_BYTES,
    MAX_POSTAL_CODE_BYTES, MAX_RECIPIENT_BYTES, ORDER_LANGUAGES,
};

use crate::order_locker::{checked_code, keep_locker, locker_address};
use crate::service::{caller, emit_status, internal, is_uuid_text, lock_live_user, parse_status, Service};

const LOCK_FACTS_SQL: &str = "\
INSERT INTO shipping.order_facts (order_id) VALUES ($1) \
ON CONFLICT (order_id) DO UPDATE SET order_id = EXCLUDED.order_id \
RETURNING refunded_at IS NOT NULL, paid_at IS NOT NULL";

const CREATE_SHIPMENT_SQL: &str = "\
INSERT INTO shipping.shipments (order_id, user_id, status) VALUES ($1, $2, 'awaiting') \
ON CONFLICT (order_id) DO NOTHING RETURNING tracking";

const UPSERT_ADDRESS_SQL: &str = "\
WITH kept AS ( \
INSERT INTO shipping.addresses (order_id, recipient, line1, line2, postal_code, city, country, phone) \
VALUES ($1, $2, $3, $4, $5, $6, $7, $8) \
ON CONFLICT (order_id) DO UPDATE SET recipient = EXCLUDED.recipient, line1 = EXCLUDED.line1, \
       line2 = EXCLUDED.line2, postal_code = EXCLUDED.postal_code, city = EXCLUDED.city, \
       country = EXCLUDED.country, phone = EXCLUDED.phone, updated_at = now() \
RETURNING order_id \
), cleared AS ( \
DELETE FROM shipping.order_emails WHERE order_id = $1 AND $9::text IS NULL \
), spoken AS ( \
INSERT INTO shipping.order_languages (order_id, language) SELECT order_id, $10 FROM kept WHERE $10::text IS NOT NULL \
ON CONFLICT (order_id) DO UPDATE SET language = EXCLUDED.language \
), unspoken AS ( \
DELETE FROM shipping.order_languages WHERE order_id = $1 AND $10::text IS NULL \
), located AS ( \
INSERT INTO shipping.order_lockers (order_id, carrier, code, name) \
SELECT order_id, $11, $12, $13 FROM kept WHERE $12::text IS NOT NULL \
ON CONFLICT (order_id) DO UPDATE SET carrier = EXCLUDED.carrier, code = EXCLUDED.code, name = EXCLUDED.name \
) \
INSERT INTO shipping.order_emails (order_id, email) SELECT order_id, $9 FROM kept WHERE $9::text IS NOT NULL \
ON CONFLICT (order_id) DO UPDATE SET email = EXCLUDED.email";

const MY_SHIPMENTS_SQL: &str = "\
SELECT s.order_id, s.status, s.tracking FROM shipping.shipments s \
  JOIN shipping.order_facts f ON f.order_id = s.order_id AND f.paid_at IS NOT NULL \
 WHERE s.user_id = $1 \
   AND ($2::text IS NULL OR (s.created_at, s.order_id) < \
        (SELECT c.created_at, c.order_id FROM shipping.shipments c WHERE c.order_id = $2 AND c.user_id = $1)) \
 ORDER BY s.created_at DESC, s.order_id DESC LIMIT $3";

pub(crate) fn required(value: &str, field: &str, cap: usize) -> Result<(), Error> {
    if value.is_empty() || value.len() > cap {
        return Err(Error::invalid(format!("{field} must be 1..={cap} bytes")));
    }
    if value.trim().is_empty() {
        return Err(Error::invalid(format!("{field} must not be blank")));
    }
    visible(value, field)
}

pub(crate) fn optional(value: &str, field: &str, cap: usize) -> Result<(), Error> {
    if value.len() > cap {
        return Err(Error::invalid(format!("{field} must be at most {cap} bytes")));
    }
    visible(value, field)
}

fn visible(value: &str, field: &str) -> Result<(), Error> {
    if value.chars().any(|c| c.is_control() || invisiblechars::is_invisible(c)) {
        return Err(Error::invalid(format!(
            "{field} must not contain control or invisible characters"
        )));
    }
    Ok(())
}

/// What an address keeps of the caller's when a locker gives the rest.
fn check_person(a: &Address) -> Result<(), Error> {
    required(&a.recipient, "recipient", MAX_RECIPIENT_BYTES)?;
    optional(&a.phone, "phone", MAX_PHONE_BYTES)
}

pub(crate) fn check_address(a: &Address) -> Result<(), Error> {
    required(&a.recipient, "recipient", MAX_RECIPIENT_BYTES)?;
    required(&a.line1, "line1", MAX_ADDRESS_LINE_BYTES)?;
    optional(&a.line2, "line2", MAX_ADDRESS_LINE_BYTES)?;
    required(&a.postal_code, "postal_code", MAX_POSTAL_CODE_BYTES)?;
    required(&a.city, "city", MAX_CITY_BYTES)?;
    if a.country.len() != COUNTRY_CODE_BYTES || !a.country.bytes().all(|b| b.is_ascii_uppercase()) {
        return Err(Error::invalid(format!(
            "country must be {COUNTRY_CODE_BYTES} ASCII uppercase letters"
        )));
    }
    optional(&a.phone, "phone", MAX_PHONE_BYTES)
}

/// The email as it is stored; `None` for an absent or blank one. No refusal repeats the value.
pub(crate) fn checked_email(email: Option<String>) -> Result<Option<String>, Error> {
    let Some(raw) = email else {
        return Ok(None);
    };
    visible(&raw, "email")?;
    let email = emailaddress::normalize(&raw);
    if email.is_empty() {
        return Ok(None);
    }
    if email.len() > MAX_EMAIL_BYTES {
        return Err(Error::invalid(format!("email must be at most {MAX_EMAIL_BYTES} bytes")));
    }
    if !emailaddress::is_email(&email) {
        return Err(Error::invalid("email is not an email address"));
    }
    Ok(Some(email))
}

fn check_language(language: Option<&str>) -> Result<(), Error> {
    match language {
        Some(l) if !ORDER_LANGUAGES.contains(&l) => {
            Err(Error::invalid(format!("language must be one of {ORDER_LANGUAGES:?}")))
        }
        _ => Ok(()),
    }
}

pub(crate) fn decode_cursor(cursor: &str) -> Result<Option<&str>, Error> {
    if cursor.is_empty() {
        return Ok(None);
    }
    if cursor.len() > MAX_CURSOR_BYTES || !is_uuid_text(cursor) {
        return Err(Error::invalid("malformed cursor"));
    }
    Ok(Some(cursor))
}

pub(crate) fn resolve_limit(limit: i64) -> Result<i64, Error> {
    match limit {
        l if l < 0 => Err(Error::invalid("limit must not be negative")),
        0 => Ok(DEFAULT_PAGE_LIMIT),
        l => Ok(l.min(MAX_PAGE_LIMIT)),
    }
}

impl Service {
    pub(crate) async fn set_address(
        &self,
        identity: Identity,
        order_id: String,
        address: Address,
        email: Option<String>,
        language: Option<String>,
        locker_code: Option<String>,
    ) -> Result<Shipment, Error> {
        let user = caller(&identity, "set a delivery address")?;
        let code = checked_code(locker_code.as_deref())?;
        if code.is_some() {
            check_person(&address)?;
        } else if let Err(e) = check_address(&address) {
            return Err(self.lacks_code(&user, &order_id, &address).await.unwrap_or(e));
        }
        let email = checked_email(email)?;
        check_language(language.as_deref())?;
        if !is_uuid_text(&order_id) {
            return Err(Error::not_found("no such order"));
        }
        let order = self.order_to_address(&user, &order_id).await?;
        let mut locker = self.locker_for(&order, code.as_deref(), &address.phone).await?;
        let mut address = match &locker {
            Some(locker) => locker_address(address, locker)?,
            None => address,
        };
        let mut tx = self.pool.begin().await.map_err(internal)?;
        if !lock_live_user(&mut tx, &user).await.map_err(internal)? {
            return Err(Error::not_found("no such order"));
        }
        let (refunded, paid): (bool, bool) = sqlx::query_as(LOCK_FACTS_SQL)
            .bind(&order_id)
            .fetch_one(&mut *tx)
            .await
            .map_err(internal)?;
        let created: Option<String> = if refunded {
            None
        } else {
            sqlx::query_scalar(CREATE_SHIPMENT_SQL)
                .bind(&order_id)
                .bind(&user)
                .fetch_optional(&mut *tx)
                .await
                .map_err(internal)?
        };
        let tracking = match created {
            Some(tracking) => {
                emit_status(
                    &self.bus,
                    &mut tx,
                    &order_id,
                    &user,
                    ShipmentStatus::Awaiting,
                    &tracking,
                )
                .await
                .map_err(internal)?;
                tracking
            }
            None => {
                let row: Option<(String, String)> =
                    sqlx::query_as("SELECT status, tracking FROM shipping.shipments WHERE order_id = $1 FOR UPDATE")
                        .bind(&order_id)
                        .fetch_optional(&mut *tx)
                        .await
                        .map_err(internal)?;
                match row {
                    Some((status, tracking)) if status == "awaiting" => {
                        if let Some(locker) = &mut locker {
                            let paid = paid || order.paid_at.is_some();
                            keep_locker(&mut tx, &order_id, paid, locker, &mut address).await?;
                        }
                        tracking
                    }
                    Some((status, _)) => {
                        return Err(Error::conflict(format!("a {status} shipment keeps its address")));
                    }
                    None => return Err(Error::conflict("a refunded order is not shipped")),
                }
            }
        };
        sqlx::query(UPSERT_ADDRESS_SQL)
            .bind(&order_id)
            .bind(&address.recipient)
            .bind(&address.line1)
            .bind(&address.line2)
            .bind(&address.postal_code)
            .bind(&address.city)
            .bind(&address.country)
            .bind(&address.phone)
            .bind(&email)
            .bind(&language)
            .bind(locker.as_ref().map(|l| &l.carrier))
            .bind(locker.as_ref().map(|l| &l.code))
            .bind(locker.as_ref().map(|l| &l.name))
            .execute(&mut *tx)
            .await
            .map_err(internal)?;
        tx.commit().await.map_err(internal)?;
        Ok(Shipment {
            order_id,
            status: ShipmentStatus::Awaiting,
            tracking,
        })
    }

    pub(crate) async fn address_for(&self, order_id: String) -> Result<Option<OrderAddress>, Error> {
        type Row = (String, String, String, String, String, String, String, Option<String>);
        let row: Option<Row> = sqlx::query_as("SELECT * FROM shipping.hand_out_address($1)")
            .bind(&order_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(internal)?;
        Ok(row.map(
            |(recipient, line1, line2, postal_code, city, country, phone, email)| OrderAddress {
                address: Address {
                    recipient,
                    line1,
                    line2,
                    postal_code,
                    city,
                    country,
                    phone,
                },
                email,
            },
        ))
    }

    pub(crate) async fn my_shipments(
        &self,
        identity: Identity,
        cursor: String,
        limit: i64,
    ) -> Result<ShipmentPage, Error> {
        let user = caller(&identity, "list my shipments")?;
        let after = decode_cursor(&cursor)?;
        let limit = resolve_limit(limit)?;
        let rows: Vec<(String, String, String)> = sqlx::query_as(MY_SHIPMENTS_SQL)
            .bind(&user)
            .bind(after)
            .bind(limit + 1)
            .fetch_all(&self.pool)
            .await
            .map_err(internal)?;
        let more = rows.len() as i64 > limit;
        let mut items = Vec::with_capacity(rows.len().min(limit as usize));
        for (order_id, status, tracking) in rows.into_iter().take(limit as usize) {
            items.push(Shipment {
                order_id,
                status: parse_status(&status)?,
                tracking,
            });
        }
        let next_cursor = match (more, items.last()) {
            (true, Some(last)) => last.order_id.clone(),
            _ => String::new(),
        };
        Ok(ShipmentPage { items, next_cursor })
    }
}

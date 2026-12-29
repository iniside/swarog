//! Saved payment methods: who sees them, every way out of use and the way back of a renewed card, each told once.

use async_trait::async_trait;
use bus::{AnyTx, Bus};
use opsapi::Error;
use paymentsapi::{HeldMethod, HeldMethodState, MethodState, PaymentMethod, SavedMethods};
use paymentsevents::{MethodChange, MethodChanged, METHOD_CHANGED};
use sqlx::{PgConnection, PgPool};

use crate::border::{CardLabel, ProviderAccount};
use crate::facts::Taken;
use crate::registry::internal;
use crate::schedules;

/// The columns of [`MethodRow`] from `payments.methods m`. A card is good to the end of its month.
macro_rules! method_columns {
    () => {
        "m.id AS method_id, m.brand, m.last_four, m.expiry_month, m.expiry_year, m.state = 'expired' OR \
         make_date(m.expiry_year, m.expiry_month, 1) + interval '1 month' <= now() AT TIME ZONE 'UTC' AS expired"
    };
}
pub(crate) use method_columns;

const LIST_SQL: &str = concat!(
    "SELECT ",
    method_columns!(),
    ", (SELECT count(*) FROM payments.schedules s WHERE s.method_id = m.id AND s.state <> 'ended') AS schedules \
       FROM payments.methods m WHERE m.user_id = $1 AND m.state IN ('active', 'expired') ORDER BY m.created_at DESC, m.id"
);

const HELD_SQL: &str = concat!(
    "SELECT ",
    method_columns!(),
    ", m.user_id, m.provider, m.state IN ('active', 'expired') AS in_use FROM payments.methods m WHERE m.id = $1"
);

const REMOVE_SQL: &str = "SELECT * FROM payments.take_out($1, $2)";
const FORGET_SQL: &str = "SELECT * FROM payments.forget_person($1)";
const GONE_SQL: &str = "SELECT * FROM payments.method_gone($1, $2, $3, $4)";
const CARD_UPDATED_SQL: &str = "SELECT * FROM payments.card_updated($1, $2, $3, $4, $5, $6, $7, $8)";
const CUSTOMER_DELETED_SQL: &str = "SELECT * FROM payments.customer_deleted($1, $2, $3, $4)";
const EXPIRE_SQL: &str = "SELECT * FROM payments.expire_method($1)";

const EXPIRED_SQL: &str = "\
SELECT id FROM payments.methods WHERE state = 'active' AND (expiry_year, expiry_month) < \
       (extract(year FROM now() AT TIME ZONE 'UTC')::int, extract(month FROM now() AT TIME ZONE 'UTC')::int) \
 ORDER BY expiry_year, expiry_month LIMIT $1";

/// Whether nobody has to wait for the method `$4`: it is kept here, or no saving of ours can still bring it, one that was
/// given up included.
const KNOWN_OR_FOREIGN_SQL: &str = "\
SELECT EXISTS (SELECT 1 FROM payments.methods WHERE (provider, account, mode, method_ref) = ($1, $2, $3, $4)) \
    OR NOT EXISTS (SELECT 1 FROM payments.savings \
                    WHERE (provider, account, mode) = ($1, $2, $3) AND state IN ('starting', 'open', 'not_known'))";

/// Whether nobody has to wait for the customer `$4`: it is kept here, or no start of ours can still bring it.
const CUSTOMER_KNOWN_OR_FOREIGN_SQL: &str = "\
SELECT EXISTS (SELECT 1 FROM payments.customers WHERE (provider, account, mode, customer_ref) = ($1, $2, $3, $4)) \
    OR NOT EXISTS (SELECT 1 FROM payments.savings \
                    WHERE (provider, account, mode) = ($1, $2, $3) AND state = 'starting')";

const EXPIRE_BATCH: i64 = 100;

/// A method as it is shown; everything is empty where a join found none or its label was emptied.
#[derive(sqlx::FromRow)]
pub(crate) struct MethodRow {
    method_id: Option<String>,
    brand: Option<String>,
    last_four: Option<String>,
    expiry_month: Option<i16>,
    expiry_year: Option<i16>,
    expired: Option<bool>,
}

impl MethodRow {
    pub(crate) fn method(self) -> Option<PaymentMethod> {
        Some(PaymentMethod {
            id: self.method_id?,
            brand: self.brand?,
            last_four: self.last_four?,
            expiry_month: self.expiry_month?.try_into().ok()?,
            expiry_year: self.expiry_year?.try_into().ok()?,
            state: if self.expired? {
                MethodState::Expired
            } else {
                MethodState::Active
            },
            schedules: None,
        })
    }
}

#[derive(sqlx::FromRow)]
struct ListedRow {
    #[sqlx(flatten)]
    method: MethodRow,
    schedules: i64,
}

#[derive(sqlx::FromRow)]
struct HeldRow {
    #[sqlx(flatten)]
    method: MethodRow,
    user_id: String,
    provider: String,
    in_use: bool,
}

/// A method whose state changed just now, as the functions of `methods_schema` answer it.
#[derive(sqlx::FromRow)]
pub(crate) struct Gone {
    gone_id: String,
    gone_user: String,
    gone_provider: String,
}

pub(crate) fn is_uuid(id: &str) -> bool {
    id.len() == 36 && id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
}

/// Tells of each method, and of the schedules that use it, in the transaction that changed it. The caller holds the person's lock.
pub(crate) async fn tell(
    bus: &Bus,
    conn: &mut PgConnection,
    change: MethodChange,
    gone: Vec<Gone>,
) -> Result<(), bus::Error> {
    for method in gone {
        let changed = MethodChanged {
            method_id: method.gone_id,
            user_id: method.gone_user,
            change,
            provider: method.gone_provider,
        };
        bus.emit_tx(AnyTx::new(&mut *conn), &METHOD_CHANGED, &changed).await?;
        schedules::tell_of_method(bus, &mut *conn, change, &changed.method_id).await?;
    }
    Ok(())
}

/// The methods of the person, the newest first.
pub(crate) async fn list(pool: &PgPool, user: &str) -> Result<Vec<PaymentMethod>, Error> {
    let rows: Vec<ListedRow> = sqlx::query_as(LIST_SQL)
        .bind(user)
        .fetch_all(pool)
        .await
        .map_err(internal)?;
    let shown = rows.into_iter().filter_map(|row| {
        Some(PaymentMethod {
            schedules: Some(row.schedules),
            ..row.method.method()?
        })
    });
    Ok(shown.collect())
}

/// Takes a method of the person out of use at once; the provider is asked by `removals`. Again is no error.
pub(crate) async fn remove(pool: &PgPool, bus: &Bus, user: &str, method: &str) -> Result<(), Error> {
    let unknown = || Error::not_found("no such payment method");
    if !is_uuid(method) {
        return Err(unknown());
    }
    let mut tx = pool.begin().await.map_err(internal)?;
    let gone: Vec<Gone> = sqlx::query_as(REMOVE_SQL)
        .bind(user)
        .bind(method)
        .fetch_all(&mut *tx)
        .await
        .map_err(internal)?;
    if gone.is_empty() {
        let theirs = "SELECT EXISTS (SELECT 1 FROM payments.methods WHERE id = $1 AND user_id = $2)";
        let theirs: bool = sqlx::query_scalar(theirs)
            .bind(method)
            .bind(user)
            .fetch_one(&mut *tx)
            .await
            .map_err(internal)?;
        return if theirs { Ok(()) } else { Err(unknown()) };
    }
    tell(bus, &mut tx, MethodChange::Removed, gone)
        .await
        .map_err(internal)?;
    tx.commit().await.map_err(internal)
}

/// The account was deleted: its schedules end, its methods are out of use and everything of it at a provider waits to be removed there.
pub(crate) async fn forget_person(conn: &mut PgConnection, bus: &Bus, user: &str) -> Result<(), bus::Error> {
    // First, or each of them would be told that it lost its method.
    schedules::forget_person(&mut *conn, user).await?;
    let gone: Vec<Gone> = sqlx::query_as(FORGET_SQL)
        .bind(user)
        .fetch_all(&mut *conn)
        .await
        .map_err(bus::Error::transport)?;
    tell(bus, conn, MethodChange::Removed, gone).await
}

/// A webhook told that a method was removed at the provider, by us or by somebody there.
pub(crate) async fn gone_at_provider(
    conn: &mut PgConnection,
    bus: &Bus,
    provider: &str,
    account: &ProviderAccount,
    method_ref: &str,
) -> Result<Taken, Error> {
    let gone: Vec<Gone> = sqlx::query_as(GONE_SQL)
        .bind(provider)
        .bind(&account.id)
        .bind(account.mode.word())
        .bind(method_ref)
        .fetch_all(&mut *conn)
        .await
        .map_err(internal)?;
    tell(bus, conn, MethodChange::Removed, gone).await.map_err(internal)?;
    known_or_foreign(conn, KNOWN_OR_FOREIGN_SQL, provider, account, method_ref).await
}

async fn known_or_foreign(
    conn: &mut PgConnection,
    sql: &'static str,
    provider: &str,
    account: &ProviderAccount,
    reference: &str,
) -> Result<Taken, Error> {
    let done: bool = sqlx::query_scalar(sql)
        .bind(provider)
        .bind(&account.id)
        .bind(account.mode.word())
        .bind(reference)
        .fetch_one(conn)
        .await
        .map_err(internal)?;
    Ok(if done {
        Taken::Done
    } else {
        Taken::NotYet("a saving may still bring it".into())
    })
}

/// A webhook told that a customer was deleted at the provider, by us or by somebody there.
pub(crate) async fn customer_deleted(
    conn: &mut PgConnection,
    bus: &Bus,
    provider: &str,
    account: &ProviderAccount,
    customer_ref: &str,
) -> Result<Taken, Error> {
    // Asked first: afterwards the reference is given up.
    let taken = known_or_foreign(conn, CUSTOMER_KNOWN_OR_FOREIGN_SQL, provider, account, customer_ref).await?;
    let gone: Vec<Gone> = sqlx::query_as(CUSTOMER_DELETED_SQL)
        .bind(provider)
        .bind(&account.id)
        .bind(account.mode.word())
        .bind(customer_ref)
        .fetch_all(&mut *conn)
        .await
        .map_err(internal)?;
    tell(bus, conn, MethodChange::Removed, gone).await.map_err(internal)?;
    Ok(taken)
}

/// A webhook told what a card is shown by now. One that had run out and is good again is told as renewed.
pub(crate) async fn card_updated(
    conn: &mut PgConnection,
    bus: &Bus,
    provider: &str,
    account: &ProviderAccount,
    method_ref: &str,
    card: &CardLabel,
) -> Result<Taken, Error> {
    let renewed: Vec<Gone> = sqlx::query_as(CARD_UPDATED_SQL)
        .bind(provider)
        .bind(&account.id)
        .bind(account.mode.word())
        .bind(method_ref)
        .bind(&card.brand)
        .bind(&card.last_four)
        .bind(i16::from(card.expiry_month))
        .bind(card.expiry_year as i16)
        .fetch_all(&mut *conn)
        .await
        .map_err(internal)?;
    tell(bus, conn, MethodChange::Renewed, renewed)
        .await
        .map_err(internal)?;
    known_or_foreign(conn, KNOWN_OR_FOREIGN_SQL, provider, account, method_ref).await
}

/// Tells of the cards whose month has passed, each once; how many.
pub(crate) async fn expire_due(pool: &PgPool, bus: &Bus) -> Result<usize, Error> {
    let mut told = 0;
    loop {
        let due: Vec<String> = sqlx::query_scalar(EXPIRED_SQL)
            .bind(EXPIRE_BATCH)
            .fetch_all(pool)
            .await
            .map_err(internal)?;
        for method in &due {
            let mut tx = pool.begin().await.map_err(internal)?;
            let gone: Vec<Gone> = sqlx::query_as(EXPIRE_SQL)
                .bind(method)
                .fetch_all(&mut *tx)
                .await
                .map_err(internal)?;
            told += gone.len();
            tell(bus, &mut tx, MethodChange::Expired, gone)
                .await
                .map_err(internal)?;
            tx.commit().await.map_err(internal)?;
        }
        if due.len() < EXPIRE_BATCH as usize {
            return Ok(told);
        }
    }
}

/// The answers for the other modules.
pub(crate) struct Lookup {
    pub(crate) pool: PgPool,
}

#[async_trait]
impl SavedMethods for Lookup {
    async fn saved_method(&self, method_id: String) -> Result<Option<HeldMethod>, Error> {
        if !is_uuid(&method_id) {
            return Ok(None);
        }
        let row: Option<HeldRow> = sqlx::query_as(HELD_SQL)
            .bind(&method_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(internal)?;
        Ok(row.map(|row| HeldMethod {
            id: method_id,
            user_id: row.user_id,
            provider: row.provider,
            state: match (row.in_use, row.method.expired) {
                (false, _) => HeldMethodState::Removed,
                (true, Some(true)) => HeldMethodState::Expired,
                (true, _) => HeldMethodState::Active,
            },
            brand: row.method.brand,
            last_four: row.method.last_four,
        }))
    }
}

#[cfg(test)]
#[path = "methods_tests.rs"]
mod tests;

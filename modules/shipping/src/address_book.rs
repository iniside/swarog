//! The caller's address book. Every write holds the user's lock, which is what keeps the limit and
//! the single default true under two calls at once; the unique index `saved_addresses_default_idx`
//! refuses a second default as well.

use opsapi::{Error, Identity};
use shippingapi::{Address, AddressEntry, SavedAddress, MAX_ADDRESS_LABEL_BYTES, MAX_SAVED_ADDRESSES};
use sqlx::{PgConnection, Postgres, Transaction};

use crate::address::{check_address, optional};
use crate::service::{caller, internal, is_uuid_text, lock_live_user, Service};

const MY_ADDRESSES_SQL: &str = "\
SELECT id, label, recipient, line1, line2, postal_code, city, country, phone, is_default \
  FROM shipping.saved_addresses \
 WHERE user_id = $1 AND NOT EXISTS (SELECT 1 FROM shipping.purged_users WHERE user_id = $1) \
 ORDER BY is_default DESC, created_at, id";

const INSERT_SQL: &str = "\
INSERT INTO shipping.saved_addresses \
       (user_id, label, recipient, line1, line2, postal_code, city, country, phone, is_default) \
VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10) RETURNING id";

const UPDATE_SQL: &str = "\
UPDATE shipping.saved_addresses \
   SET label = $3, recipient = $4, line1 = $5, line2 = $6, postal_code = $7, city = $8, country = $9, \
       phone = $10, is_default = $11 \
 WHERE id = $1 AND user_id = $2";

const PROMOTE_OLDEST_SQL: &str = "\
UPDATE shipping.saved_addresses SET is_default = true \
 WHERE id = (SELECT id FROM shipping.saved_addresses WHERE user_id = $1 ORDER BY created_at, id LIMIT 1)";

#[derive(sqlx::FromRow)]
struct SavedRow {
    id: String,
    label: String,
    recipient: String,
    line1: String,
    line2: String,
    postal_code: String,
    city: String,
    country: String,
    phone: String,
    is_default: bool,
}

impl From<SavedRow> for SavedAddress {
    fn from(r: SavedRow) -> SavedAddress {
        SavedAddress {
            id: r.id,
            label: r.label,
            address: Address {
                recipient: r.recipient,
                line1: r.line1,
                line2: r.line2,
                postal_code: r.postal_code,
                city: r.city,
                country: r.country,
                phone: r.phone,
            },
            is_default: r.is_default,
        }
    }
}

fn check_entry(entry: &AddressEntry) -> Result<(), Error> {
    optional(&entry.label, "label", MAX_ADDRESS_LABEL_BYTES)?;
    check_address(&entry.address)
}

fn no_such_address() -> Error {
    Error::not_found("no such address")
}

/// Leaves the book without a default for the rest of the transaction: the caller sets the next one.
async fn clear_default(conn: &mut PgConnection, user: &str) -> Result<(), Error> {
    sqlx::query("UPDATE shipping.saved_addresses SET is_default = false WHERE user_id = $1 AND is_default")
        .bind(user)
        .execute(conn)
        .await
        .map_err(internal)?;
    Ok(())
}

impl Service {
    /// A transaction that holds the user's lock; a purged user gets `missing`.
    async fn open_book(&self, user: &str, missing: &str) -> Result<Transaction<'static, Postgres>, Error> {
        let mut tx = self.pool.begin().await.map_err(internal)?;
        if !lock_live_user(&mut tx, user).await.map_err(internal)? {
            return Err(Error::not_found(missing));
        }
        Ok(tx)
    }

    pub(crate) async fn my_addresses(&self, identity: Identity) -> Result<Vec<SavedAddress>, Error> {
        let user = caller(&identity, "list my addresses")?;
        let rows: Vec<SavedRow> = sqlx::query_as(MY_ADDRESSES_SQL)
            .bind(&user)
            .fetch_all(&self.pool)
            .await
            .map_err(internal)?;
        Ok(rows.into_iter().map(SavedAddress::from).collect())
    }

    pub(crate) async fn add_address(&self, identity: Identity, entry: AddressEntry) -> Result<SavedAddress, Error> {
        let user = caller(&identity, "save an address")?;
        check_entry(&entry)?;
        let mut tx = self.open_book(&user, "no such user").await?;
        let held: i64 = sqlx::query_scalar("SELECT count(*) FROM shipping.saved_addresses WHERE user_id = $1")
            .bind(&user)
            .fetch_one(&mut *tx)
            .await
            .map_err(internal)?;
        if held >= MAX_SAVED_ADDRESSES {
            return Err(Error::conflict(format!(
                "an address book holds at most {MAX_SAVED_ADDRESSES} addresses"
            )));
        }
        let is_default = entry.is_default || held == 0;
        if is_default {
            clear_default(&mut tx, &user).await?;
        }
        let a = &entry.address;
        let id: String = sqlx::query_scalar(INSERT_SQL)
            .bind(&user)
            .bind(&entry.label)
            .bind(&a.recipient)
            .bind(&a.line1)
            .bind(&a.line2)
            .bind(&a.postal_code)
            .bind(&a.city)
            .bind(&a.country)
            .bind(&a.phone)
            .bind(is_default)
            .fetch_one(&mut *tx)
            .await
            .map_err(internal)?;
        tx.commit().await.map_err(internal)?;
        Ok(SavedAddress {
            id,
            label: entry.label,
            address: entry.address,
            is_default,
        })
    }

    pub(crate) async fn update_address(
        &self,
        identity: Identity,
        address_id: String,
        entry: AddressEntry,
    ) -> Result<SavedAddress, Error> {
        let user = caller(&identity, "change an address")?;
        check_entry(&entry)?;
        if !is_uuid_text(&address_id) {
            return Err(no_such_address());
        }
        let mut tx = self.open_book(&user, "no such address").await?;
        let was_default: bool =
            sqlx::query_scalar("SELECT is_default FROM shipping.saved_addresses WHERE id = $1 AND user_id = $2")
                .bind(&address_id)
                .bind(&user)
                .fetch_optional(&mut *tx)
                .await
                .map_err(internal)?
                .ok_or_else(no_such_address)?;
        let is_default = entry.is_default || was_default;
        if is_default && !was_default {
            clear_default(&mut tx, &user).await?;
        }
        let a = &entry.address;
        sqlx::query(UPDATE_SQL)
            .bind(&address_id)
            .bind(&user)
            .bind(&entry.label)
            .bind(&a.recipient)
            .bind(&a.line1)
            .bind(&a.line2)
            .bind(&a.postal_code)
            .bind(&a.city)
            .bind(&a.country)
            .bind(&a.phone)
            .bind(is_default)
            .execute(&mut *tx)
            .await
            .map_err(internal)?;
        tx.commit().await.map_err(internal)?;
        Ok(SavedAddress {
            id: address_id,
            label: entry.label,
            address: entry.address,
            is_default,
        })
    }

    pub(crate) async fn delete_address(&self, identity: Identity, address_id: String) -> Result<(), Error> {
        let user = caller(&identity, "delete an address")?;
        if !is_uuid_text(&address_id) {
            return Err(no_such_address());
        }
        let mut tx = self.open_book(&user, "no such address").await?;
        let was_default: bool = sqlx::query_scalar(
            "DELETE FROM shipping.saved_addresses WHERE id = $1 AND user_id = $2 RETURNING is_default",
        )
        .bind(&address_id)
        .bind(&user)
        .fetch_optional(&mut *tx)
        .await
        .map_err(internal)?
        .ok_or_else(no_such_address)?;
        if was_default {
            sqlx::query(PROMOTE_OLDEST_SQL)
                .bind(&user)
                .execute(&mut *tx)
                .await
                .map_err(internal)?;
        }
        tx.commit().await.map_err(internal)
    }
}

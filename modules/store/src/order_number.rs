//! The readable number of an order, drawn in the checkout's transaction. Orders older than the numbers
//! have none.

use opsapi::Error;
use ring::rand::{SecureRandom, SystemRandom};
use sqlx::PgConnection;

use crate::service::internal;

pub(crate) const ORDER_NUMBER_TABLES_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS store.order_numbers (
	order_id text CONSTRAINT order_numbers_pkey PRIMARY KEY REFERENCES store.orders (id),
	number   text NOT NULL CONSTRAINT order_numbers_number_key UNIQUE CHECK (number ~ '^[2-9A-HJKMNP-Z]{8}$')
);
"#;

/// No 0 and O, no 1, I and L.
const ALPHABET: &[u8; 31] = b"23456789ABCDEFGHJKMNPQRSTUVWXYZ";
const LENGTH: usize = 8;
const ATTEMPTS: usize = 8;

// A taken number inserts no row instead of raising, which would abort the caller's transaction.
const INSERT_SQL: &str = "\
INSERT INTO store.order_numbers (order_id, number) VALUES ($1, $2) ON CONFLICT (number) DO NOTHING";

pub(crate) fn random_number() -> Result<String, Error> {
    let random = SystemRandom::new();
    let fair = u8::MAX - u8::MAX % ALPHABET.len() as u8;
    let mut number = String::with_capacity(LENGTH);
    let mut bytes = [0u8; LENGTH];
    while number.len() < LENGTH {
        random.fill(&mut bytes).map_err(|_| internal("no random bytes"))?;
        let drawn = bytes
            .iter()
            .filter(|b| **b < fair)
            .map(|b| char::from(ALPHABET[usize::from(*b) % ALPHABET.len()]));
        number.extend(drawn.take(LENGTH - number.len()));
    }
    Ok(number)
}

/// Gives the order the first number of `draw` that no order holds.
pub(crate) async fn assign_on(
    conn: &mut PgConnection,
    order_id: &str,
    mut draw: impl FnMut() -> Result<String, Error> + Send,
) -> Result<(), Error> {
    for _ in 0..ATTEMPTS {
        let written = sqlx::query(INSERT_SQL)
            .bind(order_id)
            .bind(draw()?)
            .execute(&mut *conn)
            .await
            .map_err(internal)?;
        if written.rows_affected() == 1 {
            return Ok(());
        }
    }
    Err(internal("no free order number"))
}

#[cfg(test)]
#[path = "order_number_tests.rs"]
mod tests;

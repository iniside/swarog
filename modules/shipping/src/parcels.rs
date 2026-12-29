//! The parcel of a shipped order: made with the shipment's number, and what the carrier told about it.

use opsapi::Error;
use sqlx::PgConnection;

use crate::carrier::{micros, Answer, ParcelState};
use crate::fulfil::backoff_secs;
use crate::service::internal;

const STORE_SQL: &str = "\
SELECT outcome, now_state, believed \
  FROM shipping.store_parcel_answer($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)";

const NO_ANSWER_SQL: &str = "\
UPDATE shipping.parcels \
   SET last_error = $3, last_error_at = now(), next_ask_at = now() + make_interval(secs => $4), updated_at = now() \
 WHERE id = $1 AND generation = $2 AND next_ask_at IS NOT NULL";

/// A parcel leased for one question. The lease is over when `generation` in the table is no longer this one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ClaimedParcel {
    pub(crate) id: String,
    pub(crate) order_id: String,
    pub(crate) tracking: String,
    /// Questions since the last answer, this one too.
    pub(crate) attempts: i32,
    pub(crate) generation: i32,
}

/// What became of an answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Stored {
    Kept {
        state: Option<ParcelState>,
        /// `false` when the number is of somebody else's parcel: its state says nothing about the order.
        believed: bool,
    },
    /// The parcel is replaced, ended or another worker's.
    Lost,
    UserGone,
    /// The order needs no more answers about this number.
    Closed,
}

/// Takes the lock of the order's user, which comes before the shipment's.
pub(crate) async fn lock_owner(conn: &mut PgConnection, order_id: &str) -> Result<(), sqlx::Error> {
    sqlx::query(
        "SELECT pg_advisory_xact_lock(hashtextextended('shipping.user/' || user_id, 0)) \
           FROM shipping.shipments WHERE order_id = $1",
    )
    .bind(order_id)
    .execute(conn)
    .await?;
    Ok(())
}

/// Takes the lock of the order's user, then the order's shipment.
pub(crate) async fn lock_shipment(conn: &mut PgConnection, order_id: &str) -> Result<(), sqlx::Error> {
    lock_owner(&mut *conn, order_id).await?;
    sqlx::query("SELECT 1 FROM shipping.shipments WHERE order_id = $1 FOR UPDATE")
        .bind(order_id)
        .execute(conn)
        .await?;
    Ok(())
}

/// Makes the parcel of an order as its shipment stands now, or answers the one it has; `None` for an order that gets
/// none. The caller holds the lock of the user and the shipment.
pub(crate) async fn make_parcel(
    conn: &mut PgConnection,
    order_id: &str,
    carrier: &str,
) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar("SELECT shipping.make_parcel($1, $2)")
        .bind(order_id)
        .bind(carrier)
        .fetch_one(conn)
        .await
}

/// Stores an answer of `Carrier::track`. The account and the shipment stay locked until the caller's transaction ends.
pub(crate) async fn store_answer(
    conn: &mut PgConnection,
    parcel: &ClaimedParcel,
    answer: Answer,
) -> Result<Stored, Error> {
    let known = answer.parcel.is_some();
    let told = answer.parcel.unwrap_or_default();
    let (mut keys, mut times, mut states) = (Vec::new(), Vec::new(), Vec::new());
    let (mut words, mut places) = (Vec::new(), Vec::new());
    for event in told.events {
        keys.push(event.key);
        times.push(micros(event.at).ok_or_else(|| Error::internal("shipping: an unchecked answer of a carrier"))?);
        states.push(event.state.map(ParcelState::text));
        words.push(event.word);
        places.push(event.place);
    }
    let (outcome, state, believed): (String, Option<String>, Option<bool>) = sqlx::query_as(STORE_SQL)
        .bind(&parcel.id)
        .bind(parcel.generation)
        .bind(known)
        .bind(answer.ask_again.as_secs_f64())
        .bind(told.estimate.and_then(micros))
        .bind(told.page.map(String::from))
        .bind(keys)
        .bind(times)
        .bind(states)
        .bind(words)
        .bind(places)
        .fetch_one(conn)
        .await
        .map_err(internal)?;
    match outcome.as_str() {
        "stored" => Ok(Stored::Kept {
            state: state
                .map(|s| ParcelState::parse(&s).ok_or_else(|| internal(format!("unknown parcel state {s:?}"))))
                .transpose()?,
            believed: believed == Some(true),
        }),
        "user_gone" => Ok(Stored::UserGone),
        "closed" => Ok(Stored::Closed),
        _ => Ok(Stored::Lost),
    }
}

/// Records that a question had no answer: what the carrier told before stays, and it is asked again after a pause.
pub(crate) async fn store_no_answer(conn: &mut PgConnection, parcel: &ClaimedParcel, error: &str) -> Result<(), Error> {
    sqlx::query(NO_ANSWER_SQL)
        .bind(&parcel.id)
        .bind(parcel.generation)
        .bind(error)
        .bind(backoff_secs(parcel.attempts))
        .execute(conn)
        .await
        .map_err(internal)?;
    Ok(())
}

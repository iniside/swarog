//! The parcel locker of an order: which one it may take, the address it brings and until when it can change. The
//! provider is asked before a transaction opens. `set_address` and `hand_out_order` lock the order's row in
//! `shipments` before either reads the locker or its mark, so the ERP is given the locker the order keeps.

use opsapi::{Error, Status};
use shippingapi::{
    Address, Locker, LOCKER_CODE_NEEDED, LOCKER_CODE_NOT_ALLOWED, LOCKER_FIXED, LOCKER_PHONE_NEEDED, LOCKER_UNKNOWN,
    MAX_ADDRESS_LINE_BYTES, MAX_LOCKER_CODE_BYTES,
};
use sqlx::PgConnection;
use storeapi::{Order, DELIVERY_KIND_LOCKER};

use crate::address::{check_address, required};
use crate::points::without_spaces;
use crate::service::{internal, is_uuid_text, Service};

pub(crate) const ORDER_LOCKERS_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS shipping.order_lockers (
	order_id text CONSTRAINT order_lockers_pkey PRIMARY KEY REFERENCES shipping.addresses (order_id) ON DELETE CASCADE,
	carrier  text NOT NULL,
	code     text NOT NULL CHECK (octet_length(code) BETWEEN 1 AND 64),
	name     text NOT NULL
);

-- A row once the ERP was given the address of an order to a locker: from then on the order keeps the locker.
CREATE TABLE IF NOT EXISTS shipping.handed_lockers (
	order_id  text        CONSTRAINT handed_lockers_pkey PRIMARY KEY
	                      REFERENCES shipping.order_lockers (order_id) ON DELETE CASCADE,
	handed_at timestamptz NOT NULL DEFAULT now()
);

-- What a process that knows no presents calls for `shipping.hand_out_order`. VOLATILE, so that each statement sees what was committed while the one
-- before it waited: a locker is read after the lock that a change of it holds. An order by courier takes no lock.
CREATE OR REPLACE FUNCTION shipping.hand_out_address(p_order text) RETURNS TABLE (
	recipient text, line1 text, line2 text, postal_code text, city text, country text, phone text, email text
) LANGUAGE plpgsql VOLATILE AS $fn$
BEGIN
	IF EXISTS (SELECT 1 FROM shipping.order_lockers l WHERE l.order_id = p_order) THEN
		PERFORM 1 FROM shipping.shipments s WHERE s.order_id = p_order FOR UPDATE;
		-- The key lock waits for a purge that deletes the row and then finds none.
		INSERT INTO shipping.handed_lockers (order_id)
		SELECT l.order_id FROM shipping.order_lockers l WHERE l.order_id = p_order FOR KEY SHARE
		ON CONFLICT DO NOTHING;
	END IF;
	RETURN QUERY
	SELECT a.recipient, a.line1, a.line2, a.postal_code, a.city, a.country, a.phone, e.email
	  FROM shipping.addresses a LEFT JOIN shipping.order_emails e ON e.order_id = a.order_id
	 WHERE a.order_id = p_order;
END
$fn$;
"#;

const KEPT_LOCKER_SQL: &str = "\
SELECT l.carrier, l.code, l.name, h.order_id IS NOT NULL, a.line1, a.line2, a.postal_code, a.city, a.country \
  FROM shipping.order_lockers l \
  JOIN shipping.addresses a ON a.order_id = l.order_id \
  LEFT JOIN shipping.handed_lockers h ON h.order_id = l.order_id \
 WHERE l.order_id = $1";

type KeptLocker = (String, String, String, bool, String, String, String, String, String);

pub(crate) fn refusal(status: Status, word: &str, text: &str) -> Error {
    Error::new(status, format!("{word}: {text}"))
}

fn code_needed() -> Error {
    refusal(
        Status::Invalid,
        LOCKER_CODE_NEEDED,
        "this order goes to a parcel locker, choose one",
    )
}

fn unknown_locker(text: &str) -> Error {
    refusal(Status::Invalid, LOCKER_UNKNOWN, text)
}

/// The code without its spaces; `None` for an absent or blank one.
pub(crate) fn checked_code(code: Option<&str>) -> Result<Option<String>, Error> {
    let code = code.map(without_spaces).filter(|c| !c.is_empty());
    match code {
        Some(c) if c.len() > MAX_LOCKER_CODE_BYTES => Err(unknown_locker("no parcel locker has a code this long")),
        code => Ok(code),
    }
}

fn kind(order: &Order) -> Option<&str> {
    order.delivery.as_ref().and_then(|d| d.kind.as_deref())
}

fn names_no_place(a: &Address) -> bool {
    [&a.line1, &a.line2, &a.postal_code, &a.city, &a.country]
        .iter()
        .all(|field| field.is_empty())
}

fn check_locker(locker: &Locker, address: &Address) -> Result<(), Error> {
    required(&locker.code, "code", MAX_LOCKER_CODE_BYTES)?;
    required(&locker.carrier, "carrier", MAX_ADDRESS_LINE_BYTES)?;
    required(&locker.name, "name", MAX_ADDRESS_LINE_BYTES)?;
    check_address(address)
}

/// The locker's address for the person in `who`. The second line is the code, then the locker's own second line
/// where both fit.
pub(crate) fn locker_address(who: Address, locker: &Locker) -> Result<Address, Error> {
    let both = format!("{}, {}", locker.code, locker.line2);
    let line2 = if locker.line2.trim().is_empty() || both.len() > MAX_ADDRESS_LINE_BYTES {
        locker.code.clone()
    } else {
        both
    };
    let address = Address {
        recipient: who.recipient,
        line1: locker.line1.clone(),
        line2,
        postal_code: locker.postal_code.clone(),
        city: locker.city.clone(),
        country: locker.country.clone(),
        phone: who.phone,
    };
    check_locker(locker, &address).map_err(|e| {
        tracing::warn!(error = %e.msg, "shipping: the source of parcel lockers gave a locker that no order can take");
        unknown_locker("this parcel locker cannot take an order, choose another")
    })?;
    Ok(address)
}

impl Service {
    /// The caller's own order as store has it now.
    pub(crate) async fn order_to_address(&self, user: &str, order_id: &str) -> Result<Order, Error> {
        let found = self.orders()?.find_order(order_id.to_owned()).await.map_err(|e| {
            // From a store that does not know the method; about the order it says nothing.
            if e.status == Status::NotFound {
                return Error::unavailable("the order cannot be checked now, try again");
            }
            e
        })?;
        found
            .filter(|o| o.user_id == user)
            .ok_or_else(|| Error::not_found("no such order"))
    }

    /// The locker the order takes; `None` for a delivery by courier.
    pub(crate) async fn locker_for(
        &self,
        order: &Order,
        code: Option<&str>,
        phone: &str,
    ) -> Result<Option<Locker>, Error> {
        match (kind(order), code) {
            (None, None) => Ok(None),
            (Some(DELIVERY_KIND_LOCKER), None) => Err(code_needed()),
            (Some(DELIVERY_KIND_LOCKER), Some(_)) if phone.trim().is_empty() => Err(refusal(
                Status::Invalid,
                LOCKER_PHONE_NEEDED,
                "a delivery to a parcel locker needs a phone number",
            )),
            (Some(DELIVERY_KIND_LOCKER), Some(code)) => {
                let found = self.points.find(code).await?;
                found
                    .map(Some)
                    .ok_or_else(|| unknown_locker("no parcel locker has this code"))
            }
            (_, Some(_)) => Err(refusal(
                Status::Invalid,
                LOCKER_CODE_NOT_ALLOWED,
                "this order does not go to a parcel locker",
            )),
            (Some(kind), None) => {
                tracing::warn!(
                    kind,
                    "shipping: an order has a kind of delivery this version does not know"
                );
                Err(Error::unavailable("this kind of delivery is not known here yet"))
            }
        }
    }

    /// Whether an address refused for naming no place, as one sent with a code does, lacked only the code. A store
    /// that does not answer leaves the refusal as it was.
    pub(crate) async fn lacks_code(&self, user: &str, order_id: &str, address: &Address) -> Option<Error> {
        if !names_no_place(address) || !is_uuid_text(order_id) {
            return None;
        }
        let order = self.order_to_address(user, order_id).await.ok()?;
        (kind(&order) == Some(DELIVERY_KIND_LOCKER)).then(code_needed)
    }
}

/// Decides about `locker` for an order that may have one, under the lock on its row in `shipments`. A `paid` order
/// and one handed to the ERP refuse another, and with the same one keep the address and the name they have.
pub(crate) async fn keep_locker(
    conn: &mut PgConnection,
    order_id: &str,
    paid: bool,
    locker: &mut Locker,
    address: &mut Address,
) -> Result<(), Error> {
    let kept: Option<KeptLocker> = sqlx::query_as(KEPT_LOCKER_SQL)
        .bind(order_id)
        .fetch_optional(conn)
        .await
        .map_err(internal)?;
    let Some((carrier, code, name, handed, line1, line2, postal_code, city, country)) = kept else {
        return Ok(());
    };
    if !paid && !handed {
        return Ok(());
    }
    if (&carrier, &code) != (&locker.carrier, &locker.code) {
        return Err(refusal(
            Status::Conflict,
            LOCKER_FIXED,
            "the parcel locker of this order can no longer be changed",
        ));
    }
    locker.name = name;
    address.line1 = line1;
    address.line2 = line2;
    address.postal_code = postal_code;
    address.city = city;
    address.country = country;
    Ok(())
}

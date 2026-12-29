//! The owner's read of one order's shipment.

use opsapi::{Error, Identity};
use shippingapi::{Address, OrderLocker, OrderParcel, OrderShipment};
use sqlx::types::Json;

use crate::service::{caller, internal, is_uuid_text, parse_status, Service};

macro_rules! ts {
    ($value:expr) => {
        concat!(
            "to_char((",
            $value,
            ") AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"')"
        )
    };
}

macro_rules! first_record {
    ($status:literal) => {
        concat!(
            "SELECT min(r.created_at) FROM shipping.status_records r WHERE r.order_id = s.order_id AND r.status = '",
            $status,
            "'"
        )
    };
}

// The keys are those of `OrderParcel`. An event without a state is known only by the carrier's word, which is for the
// operator.
macro_rules! parcel {
    () => {
        concat!(
            "CASE WHEN p.id IS NOT NULL THEN json_build_object(\
               'carrier', p.carrier, 'number', p.tracking, 'state', p.state, 'page_url', p.page_url, 'estimated_at', ",
            ts!("p.estimated_at"),
            ", 'answered_at', ",
            ts!("p.answered_at"),
            ", 'events', COALESCE((SELECT json_agg(json_build_object('state', e.state, 'place', e.place, 'at', ",
            ts!("e.happened_at"),
            ") ORDER BY e.happened_at DESC, e.seq DESC) \
                   FROM shipping.parcel_events e WHERE e.parcel_id = p.id AND e.state IS NOT NULL), '[]')) END"
        )
    };
}

// A refund cancels without a record, and a later tracking correction adds one: LEAST keeps the refund's time.
const MY_SHIPMENT_SQL: &str = concat!(
    "SELECT s.status, s.tracking, ",
    ts!(first_record!("shipped")),
    ", ",
    ts!(first_record!("delivered")),
    ", ",
    ts!(concat!(
        "CASE WHEN s.status = 'cancelled' THEN LEAST((",
        first_record!("cancelled"),
        "), f.refunded_at) END"
    )),
    ", a.recipient, a.line1, a.line2, a.postal_code, a.city, a.country, a.phone, l.carrier, l.code, l.name, ",
    parcel!(),
    " \
       FROM shipping.shipments s \
       JOIN shipping.addresses a ON a.order_id = s.order_id \
       LEFT JOIN shipping.order_lockers l ON l.order_id = s.order_id \
       LEFT JOIN shipping.order_facts f ON f.order_id = s.order_id \
       LEFT JOIN shipping.parcels p ON p.order_id = s.order_id AND p.replaced_at IS NULL \
                                   AND p.tracking = s.tracking AND p.doubted_at IS NULL \
      WHERE s.order_id = $1 AND s.user_id = $2"
);

type Row = (
    String,
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    String,
    String,
    String,
    String,
    String,
    String,
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<Json<OrderParcel>>,
);

impl Service {
    pub(crate) async fn get_my_shipment(&self, identity: Identity, order_id: String) -> Result<OrderShipment, Error> {
        let user = caller(&identity, "get my shipment")?;
        let missing = || Error::not_found("no shipment for this order");
        if !is_uuid_text(&order_id) {
            return Err(missing());
        }
        let row: Option<Row> = sqlx::query_as(MY_SHIPMENT_SQL)
            .bind(&order_id)
            .bind(&user)
            .fetch_optional(&self.pool)
            .await
            .map_err(internal)?;
        let (
            status,
            tracking,
            shipped_at,
            delivered_at,
            cancelled_at,
            recipient,
            line1,
            line2,
            postal_code,
            city,
            country,
            phone,
            carrier,
            code,
            name,
            parcel,
        ) = row.ok_or_else(missing)?;
        Ok(OrderShipment {
            order_id,
            status: parse_status(&status)?,
            tracking,
            shipped_at,
            delivered_at,
            cancelled_at,
            address: Address {
                recipient,
                line1,
                line2,
                postal_code,
                city,
                country,
                phone,
            },
            locker: carrier
                .zip(code)
                .zip(name)
                .map(|((carrier, code), name)| OrderLocker { carrier, code, name }),
            parcel: parcel.map(|Json(parcel)| parcel),
        })
    }
}

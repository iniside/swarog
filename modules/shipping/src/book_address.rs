//! The address of an order whose owner is not there, copied from their address book (`Shipments`).

use opsapi::{Error, Status};
use shippingapi::BookAddressAnswer;
use storeapi::{OrderState, DELIVERY_KIND_LOCKER};

use crate::address::{check_language, checked_email, AddressSource, Written};
use crate::service::{is_uuid_text, Service};

impl Service {
    pub(crate) async fn set_address_from_book(
        &self,
        order_id: String,
        user_id: String,
        address_id: String,
        email: String,
        language: String,
    ) -> Result<BookAddressAnswer, Error> {
        let email = checked_email(Some(email))?.ok_or_else(|| Error::invalid("email must not be blank"))?;
        check_language(Some(&language))?;
        if !is_uuid_text(&order_id) {
            return Ok(BookAddressAnswer::NoSuchOrder);
        }
        let order = match self.order_to_address(&user_id, &order_id).await {
            Err(e) if e.status == Status::NotFound => return Ok(BookAddressAnswer::NoSuchOrder),
            found => found?,
        };
        match order.state {
            OrderState::Pending | OrderState::Paid => {}
            OrderState::Fulfilled => return Ok(BookAddressAnswer::OrderSent),
            OrderState::Cancelled | OrderState::Refunded | OrderState::Chargeback => {
                return Ok(BookAddressAnswer::OrderGivenUp)
            }
        }
        if order.delivery.as_ref().and_then(|d| d.kind.as_deref()) == Some(DELIVERY_KIND_LOCKER) {
            return Ok(BookAddressAnswer::NotToAnAddress);
        }
        // What is left to refuse is a kind of delivery this version does not know.
        self.locker_for(&order, None, "").await?;
        if !is_uuid_text(&address_id) {
            return Ok(BookAddressAnswer::AddressGone);
        }
        let paid = order.paid_at.is_some();
        let source = AddressSource::Book(&address_id);
        let written = self
            .write_order_address(&user_id, &order_id, paid, source, Some(email), Some(language))
            .await?;
        Ok(match written {
            Written::Stored { .. } => BookAddressAnswer::Set,
            Written::AccountDeleted => BookAddressAnswer::AccountDeleted,
            Written::Refunded => BookAddressAnswer::OrderGivenUp,
            Written::Kept(status) if status == "cancelled" => BookAddressAnswer::OrderGivenUp,
            Written::Kept(_) => BookAddressAnswer::OrderSent,
            Written::AddressGone => BookAddressAnswer::AddressGone,
            Written::AddressUnusable => BookAddressAnswer::AddressUnusable,
        })
    }
}

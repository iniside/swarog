//! What the customer reads about the parcel of a shipped order.

use serde::{Deserialize, Serialize};

/// Where a parcel is, in the shop's own words. On the wire as [`ParcelState::text`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ParcelState {
    /// The carrier knows the number and has no parcel yet.
    Registered,
    Accepted,
    InTransit,
    OutForDelivery,
    ReadyToCollect,
    Delivered,
    AttemptFailed,
    Returning,
    Returned,
}

impl ParcelState {
    pub const ALL: [ParcelState; 9] = [
        ParcelState::Registered,
        ParcelState::Accepted,
        ParcelState::InTransit,
        ParcelState::OutForDelivery,
        ParcelState::ReadyToCollect,
        ParcelState::Delivered,
        ParcelState::AttemptFailed,
        ParcelState::Returning,
        ParcelState::Returned,
    ];

    pub fn text(self) -> &'static str {
        match self {
            ParcelState::Registered => "registered",
            ParcelState::Accepted => "accepted",
            ParcelState::InTransit => "in_transit",
            ParcelState::OutForDelivery => "out_for_delivery",
            ParcelState::ReadyToCollect => "ready_to_collect",
            ParcelState::Delivered => "delivered",
            ParcelState::AttemptFailed => "attempt_failed",
            ParcelState::Returning => "returning",
            ParcelState::Returned => "returned",
        }
    }

    pub fn parse(text: &str) -> Option<ParcelState> {
        ParcelState::ALL.into_iter().find(|state| state.text() == text)
    }
}

/// The parcel of an order as its carrier last told of it. Each time is RFC 3339 in UTC.
///
/// The state can be old: a carrier that is away, or that the shop no longer asks, leaves the last one it told, so a
/// reader shows it with `answered_at`. It can also differ from the shipment's status, which alone says whether the
/// order is delivered.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderParcel {
    /// The carrier's name as the customer reads it.
    pub carrier: String,
    /// The tracking number, that of the shipment.
    pub number: String,
    /// Absent until the carrier told one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<ParcelState>,
    /// When the carrier expects to deliver it, absent when it did not say; it can be past.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub estimated_at: Option<String>,
    /// When the carrier last answered, absent before its first answer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answered_at: Option<String>,
    /// The carrier's own page of the parcel, an `https` address.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_url: Option<String>,
    /// What happened to it, the newest first. An event the shop has no word for is left out.
    #[serde(default)]
    pub events: Vec<OrderParcelEvent>,
}

/// One thing that happened to a parcel. `place` is empty when the carrier named none.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderParcelEvent {
    pub state: ParcelState,
    pub place: String,
    /// The carrier's time of it, RFC 3339 in UTC.
    pub at: String,
}

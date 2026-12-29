//! The VAT inside the gross amounts of a quote or an order.

use serde::{Deserialize, Serialize};

/// The gross amounts of one VAT rate, summed: `net` is counted from that sum, rounded half up, and `vat`
/// is `gross` less `net`. `rate_bp` is in basis points: 2300 is 23 %, and 0 is a known rate.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VatOfRate {
    pub rate_bp: u32,
    pub net: i64,
    pub vat: i64,
    pub gross: i64,
}

/// The net amount and the VAT of a whole document, in minor units of its currency. `rates` has each rate
/// once, the highest first; `net`, `vat` and `gross` are their sums, and `gross` is the total of the
/// document. A delivery or an extra that costs nothing is in no rate.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VatBreakdown {
    pub net: i64,
    pub vat: i64,
    pub gross: i64,
    pub rates: Vec<VatOfRate>,
}

#[cfg(test)]
#[path = "vat_tests.rs"]
mod tests;

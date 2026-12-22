use std::collections::{BTreeSet, HashMap};

use super::words::known;
use super::{Call, Row};
use crate::adapter::{ErpDetails, ErpError};

/// A sales tax of a product.
pub(super) struct Tax {
    active: bool,
    kind: Option<String>,
    /// Percent for a percentage tax; `None` when Odoo holds no number.
    amount: Option<f64>,
    included: bool,
}

impl Tax {
    fn read(row: &Row) -> Result<Tax, ErpError> {
        const MODEL: &str = "account.tax";
        Ok(Tax {
            active: known(row, "active", MODEL)?.as_bool() == Some(true),
            kind: known(row, "amount_type", MODEL)?.as_str().map(str::to_owned),
            amount: known(row, "amount", MODEL)?.as_f64(),
            included: known(row, "price_include", MODEL)?.as_bool() == Some(true),
        })
    }

    fn is(&self, kind: &str) -> bool {
        self.kind.as_deref() == Some(kind)
    }
}

/// Sets the VAT rate when exactly one active tax applies, a percentage included in the price, and
/// notes a tax Odoo would add to the paid price.
pub(super) fn apply(taxes: &[&Tax], details: &mut ErpDetails) {
    let active: Vec<&Tax> = taxes.iter().copied().filter(|t| t.active).collect();
    // A group's own flag says nothing about its parts, so the note for it is conditional.
    if active.iter().any(|t| t.is("group")) {
        details.notes.push(
            "the sales tax is a group: Odoo adds each part not included in the price on top of its orders".into(),
        );
    }
    let mut excluded = active.iter().filter(|t| !t.is("group") && !t.included);
    if excluded.clone().any(|t| t.amount.is_none_or(|a| a > 0.0)) {
        details
            .notes
            .push("a sales tax is not included in the price: Odoo adds it on top of its orders".into());
    }
    if excluded.any(|t| t.amount.is_some_and(|a| a < 0.0)) {
        details
            .notes
            .push("a negative sales tax is not included in the price: Odoo takes it off its orders".into());
    }
    let [tax] = active[..] else { return };
    if !tax.is("percent") || !tax.included {
        return;
    }
    match tax.amount.and_then(basis_points) {
        Some(rate) => details.vat_rate_bp = Some(rate),
        None => details
            .notes
            .push("VAT rate left out: it is not a whole number of basis points".into()),
    }
}

/// Odoo keeps four decimals of a percentage, so a real fraction of a basis point is at least 0.01.
fn basis_points(percent: f64) -> Option<u32> {
    let points = percent * 100.0;
    let whole = points.round();
    ((points - whole).abs() < 0.001 && (0.0..=f64::from(u32::MAX)).contains(&whole)).then_some(whole as u32)
}

impl Call<'_> {
    pub(super) async fn taxes(&self, ids: &BTreeSet<i64>) -> Result<HashMap<i64, Tax>, ErpError> {
        self.records(
            "account.tax",
            ids,
            &["active", "amount_type", "amount", "price_include"],
            None,
        )
        .await?
        .into_iter()
        .map(|(id, row)| Ok((id, Tax::read(&row)?)))
        .collect()
    }
}

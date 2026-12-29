//! Which extras a customer can add to a product, and why one asked for with a cart line cannot be had.

use serde::Deserialize;
use storeapi::{
    CartLine, ExtraRefusal, LineExtra, LocalText, EXTRA_NOT_FOR_PRODUCT, EXTRA_NOT_OFFERED, EXTRA_OTHER_CURRENCY,
    EXTRA_TEXT_WRONG, EXTRA_TWICE,
};
use unicode_normalization::UnicodeNormalization;

use crate::delivery::check_key;

/// Whether `store.extra_offers e` is for `store.products p` with `store.product_details d`, on or off and in any
/// currency. An offer without an ERP product is not for goods of the ERP: its order could not name the extra.
macro_rules! extra_applies {
    () => {
        "((e.erp_ref IS NOT NULL OR p.source <> 'erp') AND CASE e.applies_to \
            WHEN 'all' THEN true \
            WHEN 'categories' THEN EXISTS (SELECT 1 FROM store.extra_offer_categories ec \
                                            WHERE ec.offer_key = e.key AND ec.category_id = d.category_id) \
            WHEN 'products' THEN EXISTS (SELECT 1 FROM store.extra_offer_products ep \
                                          WHERE ep.offer_key = e.key AND ep.product_id = p.id) \
            ELSE false END)"
    };
}

/// The offers `e` that `$which` picks, as [`ExtraOffer`]s by price and key, for `store.products p` with
/// `store.product_details d`.
macro_rules! extra_offers_json {
    ($($which:expr),+) => {
        concat!(
            "(SELECT COALESCE(json_agg(json_build_object( \
                'key', e.key, 'names', json_build_object('pl', e.name_pl, 'en', e.name_en), \
                'description', json_build_object('pl', e.text_pl, 'en', e.text_en), 'price', e.price, \
                'currency', e.currency, 'vat_rate_bp', e.vat_rate_bp, 'erp_ref', e.erp_ref, 'text_max', e.text_max, \
                'no_return', e.no_return, 'active', e.active, 'applies', ",
            $crate::extra_offers::extras_for::extra_applies!(),
            ") ORDER BY e.price, e.key), '[]') FROM store.extra_offers e WHERE ",
            $($which),+,
            ")"
        )
    };
}

pub(crate) use {extra_applies, extra_offers_json};

/// An offer beside one product.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(crate) struct ExtraOffer {
    pub(crate) key: String,
    pub(crate) names: LocalText,
    pub(crate) description: LocalText,
    /// For one piece, in `currency`.
    pub(crate) price: i64,
    pub(crate) currency: String,
    pub(crate) vat_rate_bp: i32,
    pub(crate) erp_ref: Option<String>,
    /// The most characters of the customer's text; `None` takes no text.
    pub(crate) text_max: Option<u32>,
    pub(crate) no_return: bool,
    active: bool,
    /// Whether it is for the product.
    applies: bool,
}

/// The extras asked for with one line: those it can have and those it cannot, each in the order asked.
#[derive(Debug, Default)]
pub(crate) struct JudgedExtras<'a> {
    pub(crate) had: Vec<&'a ExtraOffer>,
    pub(crate) refused: Vec<ExtraRefusal>,
}

/// The keys the lines name that an offer can have.
pub(crate) fn asked_keys(lines: &[CartLine]) -> Vec<&str> {
    let keys = lines.iter().flat_map(|l| &l.extras).map(|e| e.key.as_str());
    keys.filter(|key| check_key(key).is_ok()).collect()
}

/// Judges the `asked` extras of a line. `offers` has every offer they name, and `currency` is that of the product. A
/// missing text is not judged.
pub(crate) fn judge<'a>(asked: &[LineExtra], offers: &'a [ExtraOffer], currency: &str) -> JudgedExtras<'a> {
    let mut judged = JudgedExtras::default();
    for (at, extra) in asked.iter().enumerate() {
        let offer = offers.iter().find(|o| o.active && o.key == extra.key);
        let reason = match offer {
            _ if asked[..at].iter().any(|before| before.key == extra.key) => EXTRA_TWICE,
            None => EXTRA_NOT_OFFERED,
            Some(o) if !o.applies => EXTRA_NOT_FOR_PRODUCT,
            Some(o) if o.currency != currency => EXTRA_OTHER_CURRENCY,
            Some(o) if !text_fits(extra.text.as_deref(), o.text_max) => EXTRA_TEXT_WRONG,
            Some(o) => {
                judged.had.push(o);
                continue;
            }
        };
        judged.refused.push(ExtraRefusal {
            key: extra.key.clone(),
            reason: reason.into(),
        });
    }
    judged
}

/// The text as it is judged, kept and compared: without the spaces around it, an accent typed as a character of its own
/// joined with its letter. A blank one is no text.
pub(crate) fn written(text: Option<&str>) -> Option<String> {
    let text: String = text?.trim().nfc().collect();
    (!text.is_empty()).then_some(text)
}

/// Whether an extra that takes `text_max` characters takes the text.
fn text_fits(text: Option<&str>, text_max: Option<u32>) -> bool {
    written(text).is_none_or(|text| {
        let within = |most: u32| text.chars().count() <= most as usize && text.chars().all(is_simple);
        text_max.is_some_and(within)
    })
}

fn is_simple(c: char) -> bool {
    // Unicode also calls letters some fillers that show nothing and some symbols drawn as emoji or in circles.
    let no_letter = matches!(c, '\u{115f}' | '\u{1160}' | '\u{3164}' | '\u{ffa0}'
        | '\u{2100}'..='\u{2bff}' | '\u{1f000}'..='\u{1faff}');
    (c.is_alphabetic() && !no_letter && !invisiblechars::is_invisible(c))
        || c.is_ascii_digit()
        || " .,:;!?'\"()-/&+–—’‘”“„…".contains(c)
}

#[cfg(test)]
#[path = "extras_for_tests.rs"]
mod tests;

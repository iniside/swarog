//! The VAT of a quote and of an order: counted per rate on the whole document, from the gross amounts, which are
//! the prices. The rates of an order are kept with it.

use std::collections::BTreeMap;

use storeapi::{VatBreakdown, VatOfRate};

/// A method without a row has no known rate.
pub(crate) const METHOD_VAT_TABLES_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS store.delivery_method_vat_rates (
	method_key text    CONSTRAINT delivery_method_vat_rates_pkey PRIMARY KEY
		REFERENCES store.delivery_methods (key) ON DELETE CASCADE,
	rate_bp    integer NOT NULL CHECK (rate_bp BETWEEN 0 AND 10000)
);
"#;

/// `store.save_delivery_method_of_kind` that also gives the method the rate `p_vat_rate_bp`; null takes it away.
pub(crate) const METHOD_VAT_FUNCTIONS_DDL: &str = r#"
CREATE OR REPLACE FUNCTION store.save_delivery_method_with_vat(
	p_key text, p_expected bigint, p_kind text, p_name_pl text, p_name_en text, p_price bigint, p_currency text,
	p_free_from bigint, p_estimated_days integer, p_erp_ref text, p_active boolean, p_by text, p_most bigint,
	p_vat_rate_bp integer
) RETURNS TABLE (outcome text, current_revision bigint)
LANGUAGE plpgsql VOLATILE AS $fn$
DECLARE
	v_outcome  text;
	v_revision bigint;
BEGIN
	SELECT s.outcome, s.current_revision INTO v_outcome, v_revision
	  FROM store.save_delivery_method_of_kind(p_key, p_expected, p_kind, p_name_pl, p_name_en, p_price, p_currency,
	                                          p_free_from, p_estimated_days, p_erp_ref, p_active, p_by, p_most) s;
	IF v_outcome = 'saved' THEN
		IF p_vat_rate_bp IS NULL THEN
			DELETE FROM store.delivery_method_vat_rates r WHERE r.method_key = p_key;
		ELSE
			INSERT INTO store.delivery_method_vat_rates AS r (method_key, rate_bp) VALUES (p_key, p_vat_rate_bp)
			ON CONFLICT (method_key) DO UPDATE SET rate_bp = EXCLUDED.rate_bp;
		END IF;
	END IF;
	RETURN QUERY SELECT v_outcome, v_revision;
END
$fn$;
"#;

/// The rates when the order was made. A line or a delivery without a row had no known rate.
pub(crate) const ORDER_VAT_TABLES_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS store.order_line_vat_rates (
	order_id text    NOT NULL,
	idx      integer NOT NULL,
	rate_bp  integer NOT NULL CHECK (rate_bp BETWEEN 0 AND 10000),
	CONSTRAINT order_line_vat_rates_pkey PRIMARY KEY (order_id, idx),
	CONSTRAINT order_line_vat_rates_line_fkey FOREIGN KEY (order_id, idx) REFERENCES store.order_lines (order_id, idx)
);

CREATE TABLE IF NOT EXISTS store.order_delivery_vat_rates (
	order_id text    CONSTRAINT order_delivery_vat_rates_pkey PRIMARY KEY
		REFERENCES store.order_deliveries (order_id) ON DELETE CASCADE,
	rate_bp  integer NOT NULL CHECK (rate_bp BETWEEN 0 AND 10000)
);
"#;

/// A gross amount with its rate in basis points, `None` when that is not known.
pub(crate) type Taxed = (Option<i32>, i64);

/// The net amount in `gross`, rounded half up.
pub(crate) fn net_of(gross: i64, rate_bp: i32) -> i64 {
    let whole = 10_000 + i64::from(rate_bp);
    (gross * 10_000 + whole / 2) / whole
}

/// The net amount of a delivery; one that costs nothing needs no rate.
pub(crate) fn net_of_delivery((rate_bp, price): Taxed) -> Option<i64> {
    if price == 0 {
        return Some(0);
    }
    rate_bp.map(|rate| net_of(price, rate))
}

/// The VAT of a document of these `lines` and its delivery. `None` when the rate of a line, or of a delivery
/// that costs something, is not known.
pub(crate) fn breakdown(lines: impl IntoIterator<Item = Taxed>, delivery: Option<Taxed>) -> Option<VatBreakdown> {
    let mut by_rate: BTreeMap<i32, i64> = BTreeMap::new();
    for (rate, gross) in lines.into_iter().chain(delivery.filter(|(_, price)| *price > 0)) {
        *by_rate.entry(rate?).or_default() += gross;
    }
    let of_rate = |(rate, gross): (i32, i64)| {
        let net = net_of(gross, rate);
        VatOfRate {
            rate_bp: rate.max(0) as u32,
            net,
            vat: gross - net,
            gross,
        }
    };
    let rates: Vec<VatOfRate> = by_rate.into_iter().rev().map(of_rate).collect();
    Some(VatBreakdown {
        net: rates.iter().map(|r| r.net).sum(),
        vat: rates.iter().map(|r| r.vat).sum(),
        gross: rates.iter().map(|r| r.gross).sum(),
        rates,
    })
}

/// What of a document has no known rate: the positions of its lines, and whether its delivery has none.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Unrated {
    pub(crate) lines: Vec<usize>,
    pub(crate) delivery: bool,
}

/// `None` when every rate that [`breakdown`] needs is known.
pub(crate) fn unrated(lines: &[Taxed], delivery: Option<Taxed>) -> Option<Unrated> {
    let of_lines = lines.iter().enumerate().filter(|(_, (rate, _))| rate.is_none());
    let unrated = Unrated {
        lines: of_lines.map(|(at, _)| at).collect(),
        delivery: delivery.is_some_and(|(rate, price)| price > 0 && rate.is_none()),
    };
    (unrated.delivery || !unrated.lines.is_empty()).then_some(unrated)
}

#[cfg(test)]
#[path = "vat_tests.rs"]
pub(crate) mod tests;

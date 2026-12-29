//! The payouts of the pretended provider. One is made when somebody asks ([`pretend`]): of the pretended payments
//! and refunds no payout has yet, its own and those handed over from a checkout that runs on a pretended provider of
//! its own. It is told by the ordinary webhook, so it is read like any other payout.
//!
//! - `fake_payouts`: one sum per currency of what a request took, final from the start.
//! - `fake_payout_lines`: what it is made of. `mark` names the payment or refund by its reference, under a unique key,
//!   so each is paid out once; NULL for a line that is none of them.

use lifecycle::Ddl;
use opsapi::Error;
use serde::{Deserialize, Serialize};

use crate::border::{HeldPayout, PayoutLine, PayoutLineKind, PayoutList, PayoutPage, ProviderError};
use crate::fake::FAKE;
use crate::pretended::Pretended;
use crate::registry::{internal, Registry};

/// The payments and refunds one request can hand over. As many of the provider's own are taken with them.
pub(crate) const MAX_HANDED: usize = 200;
const MAX_REF_BYTES: usize = 255;
/// Far under what would overflow the sum of a payout.
const MAX_AMOUNT: i64 = 1_000_000_000_000;

/// Payouts or lines on one page.
pub(crate) const PAGE: usize = 50;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(not(test), expect(dead_code, reason = "no call hands anything over yet"))]
pub(crate) enum HandedKind {
    Payment,
    Refund,
}

/// A payment or refund made at a pretended provider outside this module.
#[derive(Clone, Debug, Serialize)]
pub(crate) struct Handed {
    pub kind: HandedKind,
    pub payment_ref: String,
    /// Names the refund; needed for one.
    pub refund_ref: Option<String>,
    /// Above 0, also for a refund.
    pub amount: i64,
    pub currency: String,
}

impl Handed {
    fn check(&self) -> Result<(), Error> {
        let is_ref = |r: &str| !r.is_empty() && r.len() <= MAX_REF_BYTES && !r.contains('\0');
        let named = match self.kind {
            HandedKind::Payment => true,
            HandedKind::Refund => self.refund_ref.as_deref().is_some_and(is_ref),
        };
        let currency = self.currency.len() == 3 && self.currency.bytes().all(|b| b.is_ascii_uppercase());
        match named && is_ref(&self.payment_ref) && currency && (1..=MAX_AMOUNT).contains(&self.amount) {
            true => Ok(()),
            false => Err(Error::invalid("payments: not a payment or refund that can be paid out")),
        }
    }
}

/// Makes a pretended payout; the references of the payouts made, none when nothing is left to pay out. What was paid
/// out before is left out, so a repeat pays nothing twice. `stray` adds a line of a payment nobody made.
/// `Unavailable` when the pretended provider is not armed.
pub(crate) async fn pretend(registry: &Registry, handed: &[Handed], stray: bool) -> Result<Vec<String>, Error> {
    if handed.len() > MAX_HANDED {
        return Err(Error::invalid(format!(
            "payments: more than {MAX_HANDED} payments and refunds at once"
        )));
    }
    handed.iter().try_for_each(Handed::check)?;
    if registry.armed(FAKE).await?.is_none() {
        return Err(Error::unavailable(format!(
            "{}: the pretended provider is not armed",
            paymentsapi::NO_PROVIDER
        )));
    }
    let handed = serde_json::to_string(handed).map_err(internal)?;
    let made: String = sqlx::query_scalar("SELECT payments.fake_pay_out($1::jsonb, $2)::text")
        .bind(handed)
        .bind(stray)
        .fetch_one(&registry.pool)
        .await
        .map_err(internal)?;
    serde_json::from_str(&made).map_err(internal)
}

#[derive(Deserialize)]
struct Listed {
    seq: i64,
    #[serde(flatten)]
    held: HeldPayout,
}

#[derive(Deserialize)]
struct Line {
    seq: i64,
    r#ref: String,
    kind: LineKind,
    amount: i64,
    fee: i64,
    own_amount: i64,
    currency: String,
    payment_ref: String,
    refund_ref: Option<String>,
    charge_id: Option<String>,
    made_at: i64,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum LineKind {
    Payment,
    Refund,
}

impl From<Line> for PayoutLine {
    fn from(l: Line) -> PayoutLine {
        let (kind, provider_kind) = match l.kind {
            LineKind::Payment => (PayoutLineKind::Payment, "pretended payment"),
            LineKind::Refund => (PayoutLineKind::Refund, "pretended refund"),
        };
        PayoutLine {
            line_ref: l.r#ref,
            kind,
            provider_kind: provider_kind.to_owned(),
            amount: l.amount,
            fee: l.fee,
            net: l.amount - l.fee,
            own_amount: Some(l.own_amount),
            own_currency: Some(l.currency),
            payment_ref: Some(l.payment_ref),
            refund_ref: l.refund_ref,
            charge_id: l.charge_id,
            made_at: l.made_at,
        }
    }
}

fn place(after: Option<&str>) -> Result<i64, ProviderError> {
    let place = after.map_or(Ok(0), str::parse::<i64>);
    place.map_err(|_| ProviderError::Refused("no such page".into()))
}

/// The first [`PAGE`] of `rows`, which hold one more when this page is not the last, and where the next one starts.
fn page<T>(mut rows: Vec<T>, seq: impl Fn(&T) -> i64) -> (Vec<T>, Option<String>) {
    let more = rows.len() > PAGE;
    rows.truncate(PAGE);
    let next = rows.last().filter(|_| more).map(|row| seq(row).to_string());
    (rows, next)
}

impl Pretended {
    pub(crate) async fn payouts_since(&self, since: i64, after: Option<&str>) -> Result<PayoutList, ProviderError> {
        let question = sqlx::query_scalar(
            "SELECT COALESCE(jsonb_agg(to_jsonb(p) ORDER BY seq), '[]')::text FROM ( \
               SELECT seq, ref AS payout_ref, net, currency, extract(epoch FROM created_at)::bigint AS arrives_at, \
                      'ready' AS state \
                 FROM payments.fake_payouts WHERE created_at >= to_timestamp($1::bigint) AND seq > $2 \
                ORDER BY seq LIMIT $3) p",
        )
        .bind(since)
        .bind(place(after)?)
        .bind(PAGE as i64 + 1);
        let (rows, next) = page(self.list::<Listed>(question).await?, |p| p.seq);
        Ok(PayoutList {
            payouts: rows.into_iter().map(|p| p.held).collect(),
            next,
        })
    }

    pub(crate) async fn lines_of(&self, payout_ref: &str, after: Option<&str>) -> Result<PayoutPage, ProviderError> {
        let held = sqlx::query_scalar("SELECT 'held' FROM payments.fake_payouts WHERE ref = $1").bind(payout_ref);
        if self.ask(held).await?.is_none() {
            return Err(ProviderError::Refused("no such payout".into()));
        }
        let question = sqlx::query_scalar(
            "SELECT COALESCE(jsonb_agg(to_jsonb(l) ORDER BY seq), '[]')::text FROM ( \
               SELECT l.seq, l.ref, l.kind, l.amount, l.fee, l.own_amount, p.currency, l.payment_ref, l.refund_ref, \
                      l.charge_id, extract(epoch FROM l.made_at)::bigint AS made_at \
                 FROM payments.fake_payout_lines l JOIN payments.fake_payouts p ON p.ref = l.payout_ref \
                WHERE l.payout_ref = $1 AND l.seq > $2 ORDER BY l.seq LIMIT $3) l",
        )
        .bind(payout_ref)
        .bind(place(after)?)
        .bind(PAGE as i64 + 1);
        let (rows, next) = page(self.list::<Line>(question).await?, |l| l.seq);
        Ok(PayoutPage {
            lines: rows.into_iter().map(PayoutLine::from).collect(),
            next,
        })
    }
}

const TABLES_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS payments.fake_payouts (
	ref        text        CONSTRAINT fake_payouts_pkey PRIMARY KEY DEFAULT 'ppo_' || gen_random_uuid()::text,
	seq        bigint      NOT NULL GENERATED ALWAYS AS IDENTITY,
	currency   text        NOT NULL,
	net        bigint      NOT NULL,
	created_at timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS payments.fake_payout_lines (
	ref         text        CONSTRAINT fake_payout_lines_pkey PRIMARY KEY DEFAULT 'ppln_' || gen_random_uuid()::text,
	seq         bigint      NOT NULL GENERATED ALWAYS AS IDENTITY,
	payout_ref  text        NOT NULL,
	mark        text        CONSTRAINT fake_payout_lines_mark_key UNIQUE,
	kind        text        NOT NULL,
	amount      bigint      NOT NULL,
	fee         bigint      NOT NULL,
	own_amount  bigint      NOT NULL,
	payment_ref text        NOT NULL,
	refund_ref  text,
	charge_id   text,
	made_at     timestamptz NOT NULL DEFAULT now()
);
"#;

/// The pretended fee is 15 in 1000 of a payment, rounded down. The line of nobody's payment is 1000 in minor units.
const FUNCTIONS_DDL: &str = r#"
CREATE OR REPLACE FUNCTION payments.fake_pay_out(p_handed jsonb, p_stray boolean) RETURNS jsonb
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	v_items    jsonb;
	v_made     jsonb := '[]';
	v_stray    boolean := p_stray;
	v_currency text;
	v_payout   payments.fake_payouts;
BEGIN
	-- One request at a time, so the next one sees what this one took.
	PERFORM pg_advisory_xact_lock(hashtextextended('payments.fake/payout', 0));
	WITH own AS (
		SELECT * FROM (
			SELECT 'payment/' || p.ref AS mark, 'payment' AS kind, p.ref AS payment_ref, NULL::text AS refund_ref,
			       p.charge_id, p.amount, p.currency, p.created_at AS made_at
			  FROM payments.fake_payments p WHERE p.state = 'succeeded'
			UNION ALL
			SELECT 'refund/' || r.ref, 'refund', r.payment_ref, r.ref, p.charge_id, r.amount, r.currency, r.created_at
			  FROM payments.fake_refunds r JOIN payments.fake_payments p ON p.ref = r.payment_ref
			 WHERE r.state = 'made'
		) o WHERE NOT EXISTS (SELECT FROM payments.fake_payout_lines l WHERE l.mark = o.mark)
		 ORDER BY o.made_at, o.mark LIMIT 200
	), handed AS (
		SELECT h.kind || '/' || CASE h.kind WHEN 'refund' THEN h.refund_ref ELSE h.payment_ref END AS mark, h.kind,
		       h.payment_ref, h.refund_ref, NULL::text AS charge_id, h.amount, h.currency, now() AS made_at
		  FROM jsonb_to_recordset(p_handed)
		    AS h (kind text, payment_ref text, refund_ref text, amount bigint, currency text)
	), fresh AS (
		SELECT DISTINCT ON (a.mark) * FROM (SELECT * FROM own UNION ALL SELECT * FROM handed) a
		 WHERE NOT EXISTS (SELECT FROM payments.fake_payout_lines l WHERE l.mark = a.mark)
		 ORDER BY a.mark, a.charge_id NULLS LAST
	)
	SELECT COALESCE(jsonb_agg(to_jsonb(x)), '[]') INTO v_items FROM (
		SELECT mark, kind, payment_ref, refund_ref, charge_id, currency, made_at, amount AS own_amount,
		       CASE kind WHEN 'payment' THEN amount ELSE -amount END AS amount,
		       CASE kind WHEN 'payment' THEN floor(amount::numeric * 15 / 1000)::bigint ELSE 0 END AS fee
		  FROM fresh
	) x;
	FOR v_currency IN SELECT DISTINCT i.currency FROM jsonb_to_recordset(v_items) AS i (currency text) ORDER BY 1 LOOP
		INSERT INTO payments.fake_payouts (currency, net)
		SELECT v_currency, sum(i.amount - i.fee) + CASE WHEN v_stray THEN 1000 ELSE 0 END
		  FROM jsonb_to_recordset(v_items) AS i (currency text, amount bigint, fee bigint)
		 WHERE i.currency = v_currency
		RETURNING * INTO v_payout;
		INSERT INTO payments.fake_payout_lines
		       (payout_ref, mark, kind, amount, fee, own_amount, payment_ref, refund_ref, charge_id, made_at)
		SELECT v_payout.ref, i.mark, i.kind, i.amount, i.fee, i.own_amount, i.payment_ref, i.refund_ref, i.charge_id,
		       i.made_at
		  FROM jsonb_to_recordset(v_items)
		    AS i (mark text, kind text, amount bigint, fee bigint, own_amount bigint, payment_ref text,
		          refund_ref text, charge_id text, currency text, made_at timestamptz)
		 WHERE i.currency = v_currency
		 ORDER BY i.made_at, i.mark;
		IF v_stray THEN
			INSERT INTO payments.fake_payout_lines (payout_ref, kind, amount, fee, own_amount, payment_ref)
			VALUES (v_payout.ref, 'payment', 1000, 0, 1000, 'ppay_nobody_' || gen_random_uuid()::text);
			v_stray := false;
		END IF;
		PERFORM payments.fake_tell('payout', jsonb_build_object(
			'payout_ref', v_payout.ref, 'net', v_payout.net, 'currency', v_payout.currency,
			'arrives_at', extract(epoch FROM v_payout.created_at)::bigint, 'state', 'ready'));
		v_made := v_made || to_jsonb(v_payout.ref);
	END LOOP;
	RETURN v_made;
END
$$;
"#;

pub(crate) fn with_tables(ddl: Ddl) -> Ddl {
    ddl.sql(TABLES_DDL).sql(FUNCTIONS_DDL).index(
        "payments.fake_payout_lines_payout_idx",
        "CREATE INDEX fake_payout_lines_payout_idx ON payments.fake_payout_lines (payout_ref, seq)",
    )
}

#[cfg(test)]
#[path = "fake_payouts_tests.rs"]
mod tests;

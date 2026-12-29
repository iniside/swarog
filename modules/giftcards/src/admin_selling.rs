//! What of gift cards is sold, on the page Gift cards: the switch, the amounts to choose from and the limits of a free one.

use super::*;
use crate::selling::{Sold, SMALLEST_CHARGE};

pub(crate) const SELLING: &str = "cards.selling";
pub(crate) const CHANGE_SELLING: &str = "change-gift-card-selling";

pub(crate) const FIELD_AMOUNTS: &str = "amounts";
pub(crate) const FIELD_SMALLEST: &str = "smallest";
pub(crate) const FIELD_LARGEST: &str = "largest";

const MAX_AMOUNTS: usize = 12;

const WHAT_SELLING_DOES: &str = "Customers with a verified email address buy a card for somebody, who gets its code by mail \
    on a chosen day at 9:00 in Warsaw. It needs gift cards that are on and a payment provider. Switched off, nothing new is \
    bought; what was paid before is still sent.";

const SELLING_SQL: &str = "\
SELECT s.value::text, COALESCE(s.version, 0), s.updated_by, \
       to_char(s.updated_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI'), \
       (SELECT count(*) FROM giftcards.purchases p WHERE p.state = 'stranded') \
  FROM (SELECT 1) one LEFT JOIN giftcards.settings s ON s.name = 'selling'";

const FIRST_SELLING_SQL: &str = "\
INSERT INTO giftcards.settings (name, value, updated_by) \
SELECT 'selling', $1::jsonb, $2 WHERE $3 = 0::bigint ON CONFLICT (name) DO NOTHING";

const NEXT_SELLING_SQL: &str = "\
UPDATE giftcards.settings SET value = $1::jsonb, updated_by = $2, version = version + 1, updated_at = now() \
 WHERE name = 'selling' AND version = $3";

struct Stored {
    sold: Sold,
    version: i64,
    by: Option<String>,
    at: Option<String>,
    stranded: i64,
}

/// An amount as the form takes it, such as `50.00`.
fn typed(amount: i64) -> String {
    format!("{}.{:02}", amount / 100, amount % 100)
}

/// An amount of the form that can be sold.
fn sellable(raw: &str) -> Option<i64> {
    minor_units(raw).filter(|a| (SMALLEST_CHARGE + 1..=MAX_AMOUNT).contains(a))
}

fn form_of(sold: &Sold, version: i64) -> FormSpec {
    let kind = FieldKind::Bool;
    let optional = |key: &str, label: &str, kind: FieldKind, default: String, help: &str| Field {
        required: false,
        default: Some(default),
        ..field(key, label, kind, help)
    };
    let limit = |amount: Option<i64>| amount.map_or(String::new(), typed);
    let amounts: Vec<String> = sold.amounts.iter().copied().map(typed).collect();
    let enabled = encode_field(&kind, &FieldValue::Bool(sold.enabled));
    let fields = vec![
        optional(FIELD_ENABLED, "Gift cards are sold", kind, enabled, ""),
        optional(
            FIELD_AMOUNTS,
            "Amounts to choose from",
            FieldKind::String,
            amounts.join(", "),
            "In PLN with commas between them, such as 50, 100, 200. Can be empty when a free amount is sold.",
        ),
        optional(
            FIELD_SMALLEST,
            "Smallest free amount",
            FieldKind::String,
            limit(sold.smallest),
            "Both limits empty: only the amounts above are sold.",
        ),
        optional(
            FIELD_LARGEST,
            "Largest free amount",
            FieldKind::String,
            limit(sold.largest),
            "",
        ),
    ];
    FormSpec {
        revision: Some(version.max(0) as u64),
        ..form(fields, "Save", WHAT_SELLING_DOES)
    }
}

pub(super) fn action() -> ActionDecl {
    let point = ActionPoint::PanelTool(SELLING.to_owned());
    form_action(
        CHANGE_SELLING,
        point,
        "Change selling…",
        "edit",
        form_of(&Sold::default(), 0),
    )
}

/// What the form asks for, or what is wrong with it.
fn asked(req: &InvokeCall) -> Result<Sold, FieldsWrong> {
    let range = || {
        let (above, most) = (
            money(SMALLEST_CHARGE.into(), CURRENCY, false),
            money(MAX_AMOUNT.into(), CURRENCY, false),
        );
        format!("above {above}, at most {most}, with at most two decimals")
    };
    let enabled = match entered(req, FIELD_ENABLED) {
        "true" => true,
        "" | "false" => false,
        _ => return Err(wrong(FIELD_ENABLED, "must be true or false")),
    };
    let listed = entered(req, FIELD_AMOUNTS);
    let mut amounts = match listed.split(',').map(sellable).collect::<Option<Vec<i64>>>() {
        _ if listed.is_empty() => Vec::new(),
        Some(amounts) => amounts,
        None => return Err(wrong(FIELD_AMOUNTS, format!("each must be {}", range()))),
    };
    amounts.sort_unstable();
    amounts.dedup();
    if amounts.len() > MAX_AMOUNTS {
        return Err(wrong(FIELD_AMOUNTS, format!("at most {MAX_AMOUNTS}")));
    }
    let limit = |key: &str| match entered(req, key) {
        "" => Ok(None),
        raw => sellable(raw)
            .map(Some)
            .ok_or_else(|| wrong(key, format!("must be {}", range()))),
    };
    let (smallest, largest) = (limit(FIELD_SMALLEST)?, limit(FIELD_LARGEST)?);
    if smallest.is_some() != largest.is_some() || smallest > largest {
        return Err(wrong(
            FIELD_LARGEST,
            "give both limits or none, the largest not below the smallest",
        ));
    }
    if enabled && amounts.is_empty() && smallest.is_none() {
        return Err(wrong(FIELD_AMOUNTS, "give amounts or the limits of a free one"));
    }
    Ok(Sold {
        enabled,
        amounts,
        smallest,
        largest,
    })
}

impl GiftcardsAdmin {
    async fn sold(&self) -> Result<Stored, Error> {
        type Row = (Option<String>, i64, Option<String>, Option<String>, i64);
        let (sold, version, by, at, stranded): Row = sqlx::query_as(SELLING_SQL)
            .fetch_one(&self.pool)
            .await
            .map_err(unavailable)?;
        let sold = sold.map(|sold| serde_json::from_str(&sold).map_err(crate::reading::broken));
        Ok(Stored {
            sold: sold.transpose()?.unwrap_or_default(),
            version,
            by,
            at,
            stranded,
        })
    }

    pub(super) async fn selling_form(&self) -> Result<FormSpec, Error> {
        let stored = self.sold().await?;
        Ok(form_of(&stored.sold, stored.version))
    }

    pub(super) async fn selling(&self) -> Result<PanelBody, Error> {
        let Stored {
            sold, by, at, stranded, ..
        } = self.sold().await?;
        let shown = |amount: i64| money(amount.into(), CURRENCY, false);
        let amounts: Vec<String> = sold.amounts.iter().copied().map(shown).collect();
        let free = sold.smallest.zip(sold.largest);
        let state = match sold.enabled {
            true => badge("on", Some(Tone::Ok)),
            false => badge("off", None),
        };
        let changed = at.zip(by).map_or(text(CellKind::Dim, "never"), |(at, by)| Cell {
            more: vec![text(CellKind::Text, by)],
            ..text(CellKind::Time, at)
        });
        let or_none = |shown: String| match shown.is_empty() {
            true => text(CellKind::Dim, "none"),
            false => text(CellKind::Text, shown),
        };
        let mut body = properties(vec![
            ("Selling", state),
            ("Amounts", or_none(amounts.join(", "))),
            (
                "Free amount",
                or_none(free.map_or(String::new(), |(from, to)| format!("{} to {}", shown(from), shown(to)))),
            ),
            ("Changed (UTC)", changed),
        ]);
        body.banner = (stranded > 0).then(|| Banner {
            tone: Tone::Warn,
            text: format!(
                "{stranded} paid and never sent, as the buyer's account was deleted before the day. That money has to go back."
            ),
        });
        body.foot = Some(WHAT_SELLING_DOES.to_owned());
        Ok(body)
    }

    pub(super) async fn save_selling(&self, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        let seen = seen(req)?;
        let sold = match asked(req) {
            Ok(sold) => sold,
            Err(wrong) => return Ok(InvokeOutcome::FieldErrors(wrong)),
        };
        let value = serde_json::to_string(&sold).map_err(crate::reading::broken)?;
        let statement = if seen == 0 { FIRST_SELLING_SQL } else { NEXT_SELLING_SQL };
        let written = sqlx::query(statement)
            .bind(value)
            .bind(&req.operator)
            .bind(seen)
            .execute(&self.pool)
            .await
            .map_err(unavailable)?;
        if written.rows_affected() == 0 {
            return Ok(InvokeOutcome::Conflict {
                current_revision: self.sold().await?.version.max(0) as u64,
            });
        }
        let state = if sold.enabled { "on" } else { "off" };
        Ok(done(format!("Saved, selling is {state}"), None))
    }
}

#[cfg(test)]
#[path = "admin_selling_tests.rs"]
mod tests;

//! The extras of a paid order's lines, such as an engraving. The paid event says what was sold, which is kept
//! beside the job and apart from its lines; store says the name and the customer's text when the order is sent,
//! so `erp` keeps no text.

use serde::{Deserialize, Serialize};
use storeapi::{LocalText, Order};
use storeevents::Line;

use crate::adapter::OrderLine;
use crate::worker::BY_HAND;

/// `place` is where the extra's line stands among the lines of the sales order: right after the goods it was
/// sold with. `line_index` is the store's index of that line.
pub(crate) const EXTRAS_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS erp.order_job_extras (
	order_id   text    NOT NULL REFERENCES erp.order_jobs (order_id),
	place      integer NOT NULL,
	line_index bigint  NOT NULL,
	extra_key  text    NOT NULL,
	quantity   bigint  NOT NULL,
	unit_price bigint  NOT NULL,
	erp_ref    text,
	has_text   boolean NOT NULL,
	CONSTRAINT order_job_extras_pkey PRIMARY KEY (order_id, place)
);
"#;

/// One row of `erp.order_job_extras`, its fields named as the columns.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct JobExtra {
    pub(crate) place: u32,
    pub(crate) line_index: u32,
    pub(crate) extra_key: String,
    pub(crate) quantity: i64,
    pub(crate) unit_price: i64,
    pub(crate) erp_ref: Option<String>,
    pub(crate) has_text: bool,
}

/// The extras of `lines`, which are the lines the job keeps, in their order.
pub(crate) fn of_lines<'a>(lines: impl Iterator<Item = &'a Line>) -> Vec<JobExtra> {
    let mut extras = Vec::new();
    let mut place = 0;
    for line in lines {
        place += 1;
        for extra in &line.extras {
            extras.push(JobExtra {
                place,
                line_index: line.index,
                extra_key: extra.key.clone(),
                quantity: line.quantity,
                unit_price: extra.unit_price,
                erp_ref: extra.erp_ref.clone(),
                has_text: extra.has_text,
            });
            place += 1;
        }
    }
    extras
}

/// Puts a line for each extra, a free one too, among the goods in `lines`. Otherwise why the job parks.
pub(crate) fn add_lines(extras: &[JobExtra], lines: &mut Vec<OrderLine>) -> Result<(), String> {
    for extra in extras {
        let Some(erp_ref) = &extra.erp_ref else {
            return Err(format!(
                "the extra {:?} was sold and names no ERP product; {BY_HAND}",
                extra.extra_key
            ));
        };
        let place = extra.place as usize;
        if place > lines.len() {
            return Err(format!("the extra {:?} belongs to no line of the job", extra.extra_key));
        }
        lines.insert(
            place,
            OrderLine {
                external_ref: erp_ref.clone(),
                quantity: extra.quantity,
                unit_price: extra.unit_price,
                description: None,
            },
        );
    }
    Ok(())
}

/// Writes the name of each extra and the text sold with it on its line. Otherwise what `order` did not tell: the
/// job then waits, so no sales order leaves without a text that was paid for.
pub(crate) fn describe(extras: &[JobExtra], order: &Order, lines: &mut [OrderLine]) -> Result<(), String> {
    for extra in extras {
        let key = &extra.extra_key;
        let told = order
            .lines
            .iter()
            .filter(|l| l.index == extra.line_index)
            .flat_map(|l| &l.extras)
            .find(|e| e.key == *key)
            .ok_or_else(|| format!("the store did not name the extra {key:?} of line {}", extra.line_index))?;
        let text = told.text.as_deref().map(str::trim).filter(|t| !t.is_empty());
        if extra.has_text && text.is_none() {
            return Err(format!(
                "the store did not tell the text of the extra {key:?} of line {}",
                extra.line_index
            ));
        }
        let line = lines
            .get_mut(extra.place as usize)
            .ok_or_else(|| format!("the extra {key:?} has no line"))?;
        let name = name(&told.names).unwrap_or(key);
        line.description = Some(match text {
            Some(text) => format!("{name}: {text}"),
            None => name.to_owned(),
        });
    }
    Ok(())
}

fn name(names: &LocalText) -> Option<&str> {
    [&names.pl, &names.en]
        .into_iter()
        .flatten()
        .map(|n| n.trim())
        .find(|n| !n.is_empty())
}

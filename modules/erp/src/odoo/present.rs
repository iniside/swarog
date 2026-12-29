//! What a customer wrote, on the sales orders in Odoo: the present, as the note of the pickings, and the texts of the
//! extras, as the names of their lines. The note of a picking is printed on the Picking Operations sheet and on no
//! document of the customer; the note of a sales order would be on the order and its invoice.

use std::collections::BTreeMap;

use serde_json::{json, Value};
use shippingapi::Present;

use super::{done, int, split_refs, text, unexpected, Call};
use crate::adapter::ErpError;

/// Starts the note, and tells it from what a person wrote there.
pub(super) const PRESENT_MARK: &str = "This order is a present.";

fn escaped(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('\n', "<br/>")
}

fn note(present: &Present) -> String {
    let mut parts = vec![PRESENT_MARK.to_owned()];
    if present.hide_prices {
        parts.push("No prices in the parcel.".to_owned());
    }
    if let Some(day) = &present.wished_day {
        parts.push(format!("Wished day, not a promise: {}", escaped(day)));
    }
    if !present.message.is_empty() {
        parts.push(format!("Message for the recipient:<br/>{}", escaped(&present.message)));
    }
    format!("<p>{}</p>", parts.join("<br/>"))
}

/// Keeps a refusal for the end and goes on; any other failure ends the call.
fn keep_refusal(answer: Result<(), ErpError>, refused: &mut Option<ErpError>) -> Result<(), ErpError> {
    match answer {
        Err(e @ ErpError::Rejected(_)) => {
            refused.get_or_insert(e);
            Ok(())
        }
        other => other,
    }
}

impl Call<'_> {
    async fn write(&self, model: &str, ids: &[i64], vals: Value) -> Result<(), ErpError> {
        let answer = self.call(model, "write", json!({"ids": ids, "vals": vals})).await?;
        done(&answer, &format!("{model}.write"))
    }

    pub(super) async fn note_present(&self, order: i64, present: &Present) -> Result<(), ErpError> {
        let name = self
            .search_read(
                "sale.order",
                json!({"domain": [["id", "=", order]], "fields": ["name"]}),
            )
            .await?
            .first()
            .and_then(|row| text(row, "name"))
            .ok_or_else(|| unexpected("sale.order.search_read"))?;
        let pickings = self
            .search_read(
                "stock.picking",
                json!({
                    "domain": [["origin", "=", name], ["state", "!=", "cancel"]],
                    "fields": ["id", "state", "note"],
                }),
            )
            .await?;
        if pickings.is_empty() {
            return Err(ErpError::Rejected(format!(
                "odoo: the order is a present and sales order {name} has no delivery to say so on; make one, then try again"
            )));
        }
        for picking in &pickings {
            let held = text(picking, "note").unwrap_or_default();
            if text(picking, "state").as_deref() == Some("done") || held.contains(PRESENT_MARK) {
                continue;
            }
            let id = int(picking, "id").ok_or_else(|| unexpected("stock.picking.search_read"))?;
            let vals = json!({"note": format!("{held}{}", note(present))});
            self.write("stock.picking", &[id], vals).await?;
        }
        Ok(())
    }

    pub(super) async fn clear_order_texts(&self, references: &[String], text_refs: &[String]) -> Result<(), ErpError> {
        let orders = self
            .search_read(
                "sale.order",
                json!({"domain": [["client_order_ref", "in", references]], "fields": ["id", "name"]}),
            )
            .await?;
        if orders.is_empty() {
            return Ok(());
        }
        let ids: Vec<i64> = orders.iter().filter_map(|r| int(r, "id")).collect();
        let names: Vec<String> = orders.iter().filter_map(|r| text(r, "name")).collect();
        let mut refused = None;
        let noted = self
            .search_read(
                "stock.picking",
                json!({"domain": [["origin", "in", names], ["note", "ilike", PRESENT_MARK]], "fields": ["id"]}),
            )
            .await?;
        let noted: Vec<i64> = noted.iter().filter_map(|r| int(r, "id")).collect();
        if !noted.is_empty() {
            let cleared = self.write("stock.picking", &noted, json!({"note": false})).await;
            keep_refusal(cleared, &mut refused)?;
        }
        for ((order, _), (name, lines)) in self.lines_with_texts(&ids, text_refs).await? {
            let cleared = self.write("sale.order.line", &lines, json!({"name": name})).await;
            let cleared = cleared.map_err(|e| match e {
                ErpError::Rejected(m) => ErpError::Rejected(format!("{m} (sale.order {order})")),
                e => e,
            });
            keep_refusal(cleared, &mut refused)?;
        }
        refused.map_or(Ok(()), Err)
    }

    /// The lines whose name is not their product's, by order and product, with the product's name: Odoo refuses a
    /// whole write for one locked order.
    async fn lines_with_texts(
        &self,
        orders: &[i64],
        text_refs: &[String],
    ) -> Result<BTreeMap<(i64, i64), (String, Vec<i64>)>, ErpError> {
        let mut found: BTreeMap<(i64, i64), (String, Vec<i64>)> = BTreeMap::new();
        if text_refs.is_empty() {
            return Ok(found);
        }
        let (codes, ids) = split_refs(text_refs.iter().map(String::as_str));
        let lines = self
            .search_read(
                "sale.order.line",
                json!({
                    "domain": [["order_id", "in", orders],
                               "|", ["product_id.default_code", "in", codes], ["product_id", "in", ids]],
                    "fields": ["id", "name", "order_id", "product_id"],
                }),
            )
            .await?;
        for line in &lines {
            let named = |key: &str| {
                let pair = line.get(key)?;
                Some((pair.get(0)?.as_i64()?, pair.get(1)?.as_str()?.trim().to_owned()))
            };
            let (id, (order, _), (product, name)) = int(line, "id")
                .zip(named("order_id"))
                .zip(named("product_id"))
                .map(|((id, order), product)| (id, order, product))
                .ok_or_else(|| unexpected("sale.order.line.search_read"))?;
            if text(line, "name").as_deref() != Some(name.as_str()) {
                found
                    .entry((order, product))
                    .or_insert_with(|| (name, Vec::new()))
                    .1
                    .push(id);
            }
        }
        Ok(found)
    }
}

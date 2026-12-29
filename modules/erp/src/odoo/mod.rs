//! The Odoo 19 adapter over JSON-2, with the calls the step 0 spike recorded
//! (`docs/research/2026-12-20-0805-odoo-spike-summary.md`).

mod client;
mod details;
mod pictures;
mod present;
mod taxes;
mod words;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tokio::time::Instant;

use async_trait::async_trait;
use serde_json::{json, Map, Value};
use shippingapi::Present;
use sqlx::PgPool;

use crate::adapter::{
    wrong_currency, DonePicking, ErpAdapter, ErpDetails, ErpError, ErpMedia, ErpProduct, NewSalesOrder, SalesOrder,
    SalesOrderState, ANONYMIZED_NAME,
};
use crate::config::{OdooSettings, ODOO_PROVIDER, ODOO_URL_ENV, PROVIDER_ENV, SECRETS_KEK_ENV};
use crate::secrets::{load_secret, ODOO_API_KEY};
use crate::worker::{BY_HAND, CALL_TIMEOUT};

pub(crate) use client::{ApiKey, Json2, TargetError};

/// A product without a `default_code` is keyed by its Odoo id under this prefix.
const ID_REF_PREFIX: &str = "odoo-";
/// The `ref` of the partners made for one store user.
const PARTNER_REF_PREFIX: &str = "swarog:";
const CALL_BUDGET: Duration = Duration::from_secs(CALL_TIMEOUT.as_secs() - 1);
/// How far back `done_pickings` looks: a sync outage longer than this misses the shipped
/// transition of the pickings done in the gap.
const PICKING_WINDOW: Duration = Duration::from_secs(30 * 24 * 3600);

type Row = Map<String, Value>;

pub(crate) struct OdooErp {
    rpc: Json2,
    budget: Duration,
}

struct Call<'a> {
    rpc: &'a Json2,
    deadline: Instant,
}

/// The Odoo adapter for `settings`, with the API key stored sealed in `erp.secrets`.
pub(crate) async fn connect(pool: &PgPool, settings: OdooSettings) -> anyhow::Result<OdooErp> {
    let key = load_secret(pool, &settings.kek, ODOO_API_KEY).await?.ok_or_else(|| {
        anyhow::anyhow!(
            "erp: {PROVIDER_ENV}={ODOO_PROVIDER} needs the Odoo API key stored sealed under {SECRETS_KEK_ENV}; \
             none is stored (pipe it to `erpctl set-odoo-key` before the first start)"
        )
    })?;
    Ok(OdooErp::new(Json2::new(
        settings.base,
        settings.database,
        settings.allowlist,
        ApiKey::new(key),
    )))
}

/// The products the shop sells.
fn storable() -> Value {
    json!([["is_storable", "=", true]])
}

fn unexpected(what: &str) -> ErpError {
    ErpError::Unavailable(format!("odoo {what}: unexpected answer"))
}

fn rows(v: Value, what: &str) -> Result<Vec<Row>, ErpError> {
    let Value::Array(items) = v else {
        return Err(unexpected(what));
    };
    items
        .into_iter()
        .map(|item| match item {
            Value::Object(row) => Ok(row),
            _ => Err(unexpected(what)),
        })
        .collect()
}

fn int(row: &Row, key: &str) -> Option<i64> {
    row.get(key).and_then(Value::as_i64)
}

/// A char field; Odoo answers `false` for an empty one.
fn text(row: &Row, key: &str) -> Option<String> {
    row.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn num(row: &Row, key: &str) -> f64 {
    row.get(key).and_then(Value::as_f64).unwrap_or(0.0)
}

/// A many2one field, `[id, display name]`.
fn many2one(row: &Row, key: &str) -> Option<i64> {
    row.get(key).and_then(|v| v.get(0)).and_then(Value::as_i64)
}

fn created_id(v: &Value, what: &str) -> Result<i64, ErpError> {
    v.as_i64()
        .or_else(|| v.get(0).and_then(Value::as_i64))
        .ok_or_else(|| unexpected(what))
}

fn record_id(id: &str) -> Result<i64, ErpError> {
    id.parse()
        .map_err(|_| ErpError::Rejected(format!("odoo: {id:?} is not an Odoo record id")))
}

fn done(v: &Value, what: &str) -> Result<(), ErpError> {
    match v {
        Value::Bool(true) => Ok(()),
        _ => Err(ErpError::Rejected(format!("odoo {what}: answered an action, not true"))),
    }
}

fn level(free_qty: f64, virtual_available: f64) -> i64 {
    free_qty.min(virtual_available).max(0.0).floor() as i64
}

fn external_ref(row: &Row) -> Option<String> {
    text(row, "default_code").or_else(|| int(row, "id").map(|id| format!("{ID_REF_PREFIX}{id}")))
}

/// The internal references among `refs`, and the Odoo ids of the products keyed by those.
fn split_refs<'a>(refs: impl Iterator<Item = &'a str>) -> (Vec<&'a str>, Vec<i64>) {
    let (mut codes, mut ids) = (Vec::new(), Vec::new());
    for r in refs {
        match r.strip_prefix(ID_REF_PREFIX).and_then(|id| id.parse().ok()) {
            Some(id) => ids.push(id),
            None => codes.push(r),
        }
    }
    (codes, ids)
}

fn customer_ref(customer: &str) -> String {
    format!("{PARTNER_REF_PREFIX}{customer}")
}

fn partner_ref(customer: &str, order: &str) -> String {
    format!("{}/{order}", customer_ref(customer))
}

fn like_escaped(s: &str) -> String {
    s.chars()
        .flat_map(|c| match c {
            '\\' | '%' | '_' => vec!['\\', c],
            c => vec![c],
        })
        .collect()
}

fn or_false(s: &str) -> Value {
    if s.is_empty() {
        Value::Bool(false)
    } else {
        Value::String(s.to_owned())
    }
}

/// `YYYY-MM-DD HH:MM:SS` in UTC, the form an Odoo datetime domain takes.
fn odoo_datetime(at: SystemTime) -> String {
    let secs = at.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs() as i64;
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02}",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

impl OdooErp {
    pub(crate) fn new(rpc: Json2) -> OdooErp {
        OdooErp {
            rpc,
            budget: CALL_BUDGET,
        }
    }

    pub(crate) fn reload(&self, key: String) {
        self.rpc.set_key(ApiKey::new(key));
    }

    #[cfg(test)]
    pub(crate) fn with_budget(self, budget: Duration) -> OdooErp {
        OdooErp { budget, ..self }
    }

    fn begin(&self) -> Call<'_> {
        Call {
            rpc: &self.rpc,
            deadline: Instant::now() + self.budget,
        }
    }

    /// Fails when the base URL is refused; a failed lookup only warns, since the next call looks
    /// it up again.
    pub(crate) async fn check(&self) -> anyhow::Result<()> {
        match self.rpc.target(self.rpc.base()).await {
            Ok(_) => Ok(()),
            Err(TargetError::Lookup(m)) => {
                tracing::warn!(error = %m, "erp: the Odoo host does not resolve now");
                Ok(())
            }
            Err(TargetError::Refused(m)) => anyhow::bail!("erp: {ODOO_URL_ENV} is refused: {m}"),
        }
    }
}

impl Call<'_> {
    async fn call(&self, model: &str, method: &str, body: Value) -> Result<Value, ErpError> {
        self.rpc.call(self.deadline, model, method, body).await
    }

    async fn search_read(&self, model: &str, body: Value) -> Result<Vec<Row>, ErpError> {
        let answer = self.call(model, "search_read", body).await?;
        rows(answer, &format!("{model}.search_read"))
    }

    /// Each currency's code and decimal places.
    async fn currencies(&self, ids: &BTreeSet<i64>) -> Result<HashMap<i64, (String, u32)>, ErpError> {
        let found = self
            .search_read(
                "res.currency",
                json!({"domain": [["id", "in", ids]], "fields": ["name", "decimal_places"]}),
            )
            .await?;
        found
            .iter()
            .map(|row| {
                let id = int(row, "id").ok_or_else(|| unexpected("res.currency.search_read"))?;
                let name = text(row, "name").ok_or_else(|| unexpected("res.currency.search_read"))?;
                let places = int(row, "decimal_places").unwrap_or(2).clamp(0, 6) as u32;
                Ok((id, (name, places)))
            })
            .collect()
    }

    async fn shipped(&self, name: &str) -> Result<bool, ErpError> {
        let done = self
            .search_read(
                "stock.picking",
                json!({
                    "domain": [["origin", "=", name], ["picking_type_code", "=", "outgoing"], ["state", "=", "done"]],
                    "fields": ["id"],
                    "limit": 1,
                }),
            )
            .await?;
        Ok(!done.is_empty())
    }
}

#[async_trait]
impl ErpAdapter for OdooErp {
    async fn find_sales_order(&self, reference: &str) -> Result<Option<SalesOrder>, ErpError> {
        let rpc = self.begin();
        let found = rpc
            .search_read(
                "sale.order",
                json!({
                    "domain": [["client_order_ref", "=", reference]],
                    "fields": ["id", "name", "state", "currency_id"],
                    "order": "id",
                }),
            )
            .await?;
        let Some(row) = found
            .iter()
            .find(|r| text(r, "state").as_deref() != Some("cancel"))
            .or(found.first())
        else {
            return Ok(None);
        };
        let id = int(row, "id").ok_or_else(|| unexpected("sale.order.search_read"))?;
        let state = match text(row, "state").as_deref() {
            Some("sale" | "done") => SalesOrderState::Confirmed,
            Some("cancel") => SalesOrderState::Cancelled,
            _ => SalesOrderState::Draft,
        };
        let shipped = match (state, text(row, "name")) {
            (SalesOrderState::Confirmed, Some(name)) => rpc.shipped(&name).await?,
            _ => false,
        };
        let currency = match (state, many2one(row, "currency_id")) {
            (SalesOrderState::Draft, Some(currency_id)) => rpc
                .currencies(&BTreeSet::from([currency_id]))
                .await?
                .remove(&currency_id)
                .map(|(name, _)| name),
            _ => None,
        };
        Ok(Some(SalesOrder {
            id: id.to_string(),
            state,
            shipped,
            currency,
        }))
    }

    async fn create_sales_order(&self, order: &NewSalesOrder) -> Result<String, ErpError> {
        if let Some(company) = &order.company {
            return Err(ErpError::Rejected(format!(
                "odoo: the order is for the company {}, and orders for companies are not sent to Odoo yet; {BY_HAND}",
                company.id
            )));
        }
        let rpc = self.begin();
        let (codes, ids) = split_refs(order.lines.iter().map(|l| l.external_ref.as_str()));
        let products = rpc
            .search_read(
                "product.product",
                json!({
                    "domain": ["|", ["default_code", "in", codes], ["id", "in", ids]],
                    "fields": ["id", "default_code", "currency_id"],
                }),
            )
            .await?;
        let mut by_ref = HashMap::new();
        let mut currency_ids = BTreeSet::new();
        for row in &products {
            let id = int(row, "id").ok_or_else(|| unexpected("product.product.search_read"))?;
            currency_ids.extend(many2one(row, "currency_id"));
            if let Some(code) = text(row, "default_code") {
                by_ref.insert(code, id);
            }
            by_ref.insert(format!("{ID_REF_PREFIX}{id}"), id);
        }
        let currencies = rpc.currencies(&currency_ids).await?;
        let mut places = None;
        for (name, p) in currencies.values() {
            if *name != order.currency {
                return Err(ErpError::Rejected(format!(
                    "odoo: the ERP sells in {name}, the order is in {}",
                    order.currency
                )));
            }
            places = Some(*p);
        }
        // Odoo prices a sales order in its pricelist's currency and takes the partner's (else the
        // company's) default pricelist when none is given, so the order names a pricelist in the
        // paid currency, the first one in Odoo's own pricelist order. The pricelist record rule keeps
        // the search to the API user's companies and the company-less pricelists.
        let pricelist = rpc
            .search_read(
                "product.pricelist",
                json!({
                    "domain": [["currency_id.name", "=", order.currency]],
                    "fields": ["id", "currency_id"],
                    "order": "sequence, id",
                    "limit": 1,
                }),
            )
            .await?;
        let (pricelist, pricelist_currency) = match pricelist.first() {
            Some(row) => (
                int(row, "id").ok_or_else(|| unexpected("product.pricelist.search_read"))?,
                many2one(row, "currency_id").ok_or_else(|| unexpected("product.pricelist.search_read"))?,
            ),
            None => {
                return Err(ErpError::Rejected(format!(
                    "odoo: the ERP has no active pricelist in {}",
                    order.currency
                )))
            }
        };
        let scale = 10f64.powi(places.unwrap_or(2) as i32);
        let mut lines = Vec::with_capacity(order.lines.len());
        for line in &order.lines {
            let product = by_ref.get(&line.external_ref).ok_or_else(|| {
                ErpError::Rejected(format!("odoo: product {:?} is not in the ERP", line.external_ref))
            })?;
            let mut vals = json!({
                "product_id": product,
                "product_uom_qty": line.quantity,
                "price_unit": line.unit_price as f64 / scale,
            });
            // Without a `name` Odoo writes the product's own on the line.
            if let Some(description) = &line.description {
                vals["name"] = json!(description);
            }
            lines.push(json!([0, 0, vals]));
        }
        let country = rpc
            .search_read(
                "res.country",
                json!({"domain": [["code", "=", order.address.country]], "fields": ["id"], "limit": 1}),
            )
            .await?
            .first()
            .and_then(|row| int(row, "id"))
            .ok_or_else(|| {
                ErpError::Rejected(format!("odoo: country {:?} is not in the ERP", order.address.country))
            })?;
        let a = &order.address;
        let reference = partner_ref(&order.customer, &order.reference);
        let vals = json!({
            "name": a.recipient,
            "street": a.line1,
            "street2": or_false(&a.line2),
            "zip": a.postal_code,
            "city": a.city,
            "country_id": country,
            "phone": or_false(&a.phone),
            "email": or_false(order.email.as_deref().unwrap_or_default()),
            "ref": reference,
        });
        let found = rpc
            .search_read(
                "res.partner",
                json!({
                    "domain": [["ref", "=", reference]],
                    "fields": ["id"],
                    "order": "id",
                    "limit": 1,
                    "context": {"active_test": false},
                }),
            )
            .await?;
        let partner = match found.first() {
            Some(row) => {
                let id = int(row, "id").ok_or_else(|| unexpected("res.partner.search_read"))?;
                let answer = rpc
                    .call(
                        "res.partner",
                        "write",
                        json!({"ids": [id], "vals": vals, "context": {"active_test": false}}),
                    )
                    .await?;
                done(&answer, "res.partner.write")?;
                id
            }
            None => {
                let created = rpc.call("res.partner", "create", json!({"vals_list": [vals]})).await?;
                created_id(&created, "res.partner.create")?
            }
        };
        let created = rpc
            .call(
                "sale.order",
                "create",
                json!({"vals_list": [{
                    "partner_id": partner,
                    "pricelist_id": pricelist,
                    "client_order_ref": order.reference,
                    "order_line": lines,
                }]}),
            )
            .await?;
        let id = created_id(&created, "sale.order.create")?;
        let currency = rpc
            .search_read(
                "sale.order",
                json!({"domain": [["id", "=", id]], "fields": ["currency_id"]}),
            )
            .await?
            .first()
            .and_then(|row| many2one(row, "currency_id"));
        if currency != Some(pricelist_currency) {
            // A draft in the wrong currency must not be confirmed by a later run: cancelled, the
            // order job parks on it until the operator acts.
            let cancelled = rpc
                .call(
                    "sale.order",
                    "action_cancel",
                    json!({"ids": [id], "context": {"disable_cancel_warning": true}}),
                )
                .await
                .and_then(|answer| done(&answer, "sale.order.action_cancel"));
            return Err(ErpError::Rejected(format!(
                "odoo: {}",
                wrong_currency(&id.to_string(), &order.currency, cancelled.is_ok())
            )));
        }
        Ok(id.to_string())
    }

    async fn confirm_sales_order(&self, id: &str) -> Result<(), ErpError> {
        let rpc = self.begin();
        let answer = rpc
            .call("sale.order", "action_confirm", json!({"ids": [record_id(id)?]}))
            .await?;
        done(&answer, "sale.order.action_confirm")
    }

    async fn note_present(&self, id: &str, present: &Present) -> Result<(), ErpError> {
        self.begin().note_present(record_id(id)?, present).await
    }

    async fn cancel_sales_order(&self, id: &str) -> Result<(), ErpError> {
        let rpc = self.begin();
        let answer = rpc
            .call(
                "sale.order",
                "action_cancel",
                json!({"ids": [record_id(id)?], "context": {"disable_cancel_warning": true}}),
            )
            .await?;
        done(&answer, "sale.order.action_cancel")
    }

    async fn list_products(&self) -> Result<Vec<ErpProduct>, ErpError> {
        let rpc = self.begin();
        let found = rpc
            .search_read(
                "product.product",
                json!({
                    "domain": storable(),
                    "fields": ["id", "default_code", "name", "description_sale", "lst_price",
                               "free_qty", "virtual_available", "currency_id", "sale_ok"],
                    "order": "id",
                }),
            )
            .await?;
        let currencies = rpc
            .currencies(&found.iter().filter_map(|r| many2one(r, "currency_id")).collect())
            .await?;
        found
            .iter()
            .map(|row| {
                let id = int(row, "id").ok_or_else(|| unexpected("product.product.search_read"))?;
                let external_ref = external_ref(row).ok_or_else(|| unexpected("product.product.search_read"))?;
                let (currency, places) = many2one(row, "currency_id")
                    .and_then(|id| currencies.get(&id))
                    .cloned()
                    .unwrap_or_default();
                Ok(ErpProduct {
                    id: id.to_string(),
                    external_ref,
                    title: text(row, "name").unwrap_or_default(),
                    description: text(row, "description_sale").unwrap_or_default(),
                    // The variant's price with its extras; `list_price` is the template's.
                    price: row
                        .get("lst_price")
                        .and_then(Value::as_f64)
                        .map(|price| (price * 10f64.powi(places as i32)).round() as i64),
                    currency,
                    active: row.get("sale_ok").and_then(Value::as_bool).unwrap_or(false),
                    level: level(num(row, "free_qty"), num(row, "virtual_available")),
                    details: ErpDetails::default(),
                })
            })
            .collect()
    }

    async fn product_details(&self, products: &[ErpProduct]) -> Result<BTreeMap<String, ErpDetails>, ErpError> {
        self.begin().product_details(products).await
    }

    async fn product_media(&self) -> Result<BTreeMap<String, Vec<ErpMedia>>, ErpError> {
        self.begin().product_media().await
    }

    async fn media_file(&self, key: &str) -> Result<Vec<u8>, ErpError> {
        self.begin().media_file(key).await
    }

    async fn done_pickings(&self) -> Result<Vec<DonePicking>, ErpError> {
        let rpc = self.begin();
        let since = odoo_datetime(SystemTime::now() - PICKING_WINDOW);
        let pickings = rpc
            .search_read(
                "stock.picking",
                json!({
                    "domain": [["picking_type_code", "=", "outgoing"], ["state", "=", "done"], ["date_done", ">=", since]],
                    "fields": ["id", "origin"],
                    "order": "id",
                }),
            )
            .await?;
        let origins: BTreeSet<String> = pickings.iter().filter_map(|r| text(r, "origin")).collect();
        if origins.is_empty() {
            return Ok(Vec::new());
        }
        let orders = rpc
            .search_read(
                "sale.order",
                json!({
                    "domain": [["name", "in", origins], ["client_order_ref", "!=", false]],
                    "fields": ["name", "client_order_ref"],
                }),
            )
            .await?;
        let reference: HashMap<String, String> = orders
            .iter()
            .filter_map(|r| Some((text(r, "name")?, text(r, "client_order_ref")?)))
            .collect();
        Ok(pickings
            .iter()
            .filter_map(|row| {
                Some(DonePicking {
                    picking_id: int(row, "id")?.to_string(),
                    reference: reference.get(&text(row, "origin")?)?.clone(),
                    tracking: String::new(),
                })
            })
            .collect())
    }

    async fn anonymize_customer(&self, customer: &str) -> Result<(), ErpError> {
        let rpc = self.begin();
        let partners = rpc
            .search_read(
                "res.partner",
                json!({
                    "domain": [["ref", "=like", format!("{}/%", like_escaped(&customer_ref(customer)))]],
                    "fields": ["id"],
                    "context": {"active_test": false},
                }),
            )
            .await?;
        let ids: Vec<i64> = partners.iter().filter_map(|r| int(r, "id")).collect();
        if ids.is_empty() {
            return Ok(());
        }
        let answer = rpc
            .call(
                "res.partner",
                "write",
                json!({
                    "ids": ids,
                    "vals": {"name": ANONYMIZED_NAME, "street": false, "street2": false, "zip": false,
                             "city": false, "phone": false, "email": false},
                    "context": {"active_test": false},
                }),
            )
            .await?;
        done(&answer, "res.partner.write")
    }

    async fn clear_order_texts(&self, references: &[String], text_refs: &[String]) -> Result<(), ErpError> {
        self.begin().clear_order_texts(references, text_refs).await
    }
}

#[cfg(test)]
pub(crate) mod double;
#[cfg(test)]
mod present_tests;
#[cfg(test)]
mod tests;

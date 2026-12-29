//! The Delivery methods page: the table of every method and the forms that add and edit one.

use controlplane::{encode_field, FieldValue};
use storeapi::{MAX_DELIVERY_DAYS, MAX_DELIVERY_KEY_BYTES, MAX_DELIVERY_NAME_BYTES, MAX_VAT_RATE_BP};

use super::*;
use crate::delivery::{check_key, Kind, MethodSaved, MethodSettings};

pub(super) const DELIVERY_PAGE: &str = "delivery";
pub(crate) const DELIVERY: &str = "delivery.methods";
pub(crate) const NEW_DELIVERY: &str = "new-delivery-method";
pub(crate) const EDIT_DELIVERY: &str = "edit-delivery-method";

const FIELD_KEY: &str = "key";
const FIELD_KIND: &str = "kind";

const DELIVERY_NOTE: &str =
    "Customers can choose the methods that are on. Switch the first one on only after every store \
                             and erp process runs a release that puts the delivery price into the ERP order.";
const EDIT_NOTE: &str = "An edit changes no order already made.";
const LOCKER_WARNING: &str =
    "Before a locker method is switched on, every store, shipping and gateway process and the shop page must run this \
     version, and lockers must be searchable.";

const METHODS_SQL: &str = "\
SELECT m.key, m.name_pl, m.name_en, m.price, m.currency, m.free_from, m.estimated_days, m.erp_ref, m.active, \
       m.revision, m.updated_by, to_char(m.updated_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI'), k.kind, \
       v.rate_bp \
  FROM store.delivery_methods m LEFT JOIN store.delivery_method_kinds k ON k.method_key = m.key \
  LEFT JOIN store.delivery_method_vat_rates v ON v.method_key = m.key \
 WHERE $1::text IS NULL OR m.key = $1 ORDER BY m.active DESC, m.currency, m.price, m.key";

type MethodRow = (
    String,
    String,
    String,
    i64,
    String,
    Option<i64>,
    i32,
    Option<String>,
    bool,
    i64,
    String,
    String,
    Option<String>,
    Option<i32>,
);

struct StoredMethod {
    key: String,
    /// As the table keeps it.
    kind: Option<String>,
    settings: MethodSettings,
    revision: u64,
    updated_by: String,
    updated_at: String,
}

fn stored(r: MethodRow) -> StoredMethod {
    let (
        key,
        name_pl,
        name_en,
        price,
        currency,
        free_from,
        days,
        erp_ref,
        active,
        revision,
        updated_by,
        updated_at,
        kind,
        vat_rate_bp,
    ) = r;
    StoredMethod {
        key,
        kind,
        settings: MethodSettings {
            name_pl,
            name_en,
            price,
            currency,
            free_from,
            estimated_days: days.into(),
            erp_ref,
            active,
            vat_rate_bp: vat_rate_bp.map(i64::from),
        },
        revision: revision.max(0) as u64,
        updated_by,
        updated_at,
    }
}

pub(super) fn delivery_actions() -> [ActionDecl; 2] {
    [
        ActionDecl {
            emphasis: Emphasis::Primary,
            when_empty: true,
            ..action(
                NEW_DELIVERY,
                ActionPoint::PanelTool(DELIVERY.to_string()),
                "New delivery method…",
                "plus",
                10,
                Then::Form(method_form(None)),
            )
        },
        ActionDecl {
            prepare: true,
            ..action(
                EDIT_DELIVERY,
                ActionPoint::TableRow(DELIVERY.to_string()),
                "Edit delivery method…",
                "edit",
                10,
                Then::Form(method_form(None)),
            )
        },
    ]
}

fn method_form(current: Option<&StoredMethod>) -> FormSpec {
    let now = current.map(|m| &m.settings);
    let line = |key: &str, label: &str, value: Option<String>| Field {
        mono: false,
        default: value,
        ..string_field(key, label)
    };
    let int = |key: &str, label: &str, value: Option<i64>| Field {
        kind: FieldKind::Int,
        ..line(key, label, value.map(|v| v.to_string()))
    };
    let name_help = format!("At most {MAX_DELIVERY_NAME_BYTES} bytes; a Polish letter such as ż takes two.");
    let mut fields = Vec::new();
    if current.is_none() {
        fields.push(Field {
            help: Some(format!(
                "Orders keep it, so it never changes: at most {MAX_DELIVERY_KEY_BYTES} lowercase letters, digits and hyphens."
            )),
            placeholder: Some("courier".to_string()),
            ..string_field(FIELD_KEY, "Key")
        });
        fields.push(Field {
            kind: FieldKind::Enum(Kind::ALL.map(|k| k.word().to_string()).to_vec()),
            help: Some(format!(
                "What the method delivers to: the customer's address, or a parcel locker the customer picks. It never \
                 changes. {LOCKER_WARNING}"
            )),
            ..line(FIELD_KIND, "Kind", Some(Kind::Courier.word().to_string()))
        });
    }
    fields.extend([
        Field {
            help: Some(name_help.clone()),
            ..line("name_pl", "Name (Polish)", now.map(|m| m.name_pl.clone()))
        },
        Field {
            help: Some(name_help),
            ..line("name_en", "Name (English)", now.map(|m| m.name_en.clone()))
        },
        Field {
            help: Some("In minor units, tax included: 1900 is 19.00.".to_string()),
            ..int("price", "Price", now.map(|m| m.price))
        },
        Field {
            required: false,
            help: Some(format!(
                "Of the price, in hundredths of a percent, 0 to {MAX_VAT_RATE_BP}: 2300 is 23 %. Empty is not known: a \
                 customer who pays for this delivery then sees no VAT amounts."
            )),
            ..int("vat_rate_bp", "VAT rate", now.and_then(|m| m.vat_rate_bp))
        },
        Field {
            mono: true,
            ..line(
                "currency",
                "Currency",
                Some(now.map_or_else(|| "PLN".to_string(), |m| m.currency.clone())),
            )
        },
        Field {
            required: false,
            help: Some(
                "In minor units. Delivery costs nothing when the products sum to at least this; empty is never free."
                    .to_string(),
            ),
            ..int("free_from", "Free from", now.and_then(|m| m.free_from))
        },
        Field {
            help: Some(format!("From the payment to the door, 0 to {MAX_DELIVERY_DAYS}.")),
            ..int("estimated_days", "Estimated days", now.map(|m| m.estimated_days))
        },
        Field {
            required: false,
            mono: true,
            help: Some(
                "Reference of the ERP product the delivery is sold as. A method with a price needs one to be on. While a \
                 method names a product, on or off, the shop does not show or sell it as goods."
                    .to_string(),
            ),
            ..line("erp_ref", "ERP product", now.and_then(|m| m.erp_ref.clone()))
        },
        Field {
            kind: FieldKind::Bool,
            required: false,
            help: Some("Customers can choose a method that is on.".to_string()),
            ..line(
                "active",
                "On",
                Some(encode_field(
                    &FieldKind::Bool,
                    &FieldValue::Bool(now.is_some_and(|m| m.active)),
                )),
            )
        },
    ]);
    FormSpec {
        title: current.map(|m| format!("Delivery method: {}", m.key)),
        revision: current.map(|m| m.revision),
        note: current.map(edit_note),
        ..form(fields, if current.is_some() { "Save method" } else { "Add method" })
    }
}

fn edit_note(m: &StoredMethod) -> String {
    match Kind::of_kept(m.kind.as_deref()) {
        Some(Kind::Courier) => EDIT_NOTE.to_string(),
        Some(Kind::Locker) => format!("{EDIT_NOTE} {LOCKER_WARNING}"),
        None => format!("{EDIT_NOTE} This version does not know the kind of the method and never offers it."),
    }
}

/// The settings a submitted form holds, or what is wrong with its fields.
fn settings_of(input: &BTreeMap<String, String>) -> Result<MethodSettings, BTreeMap<String, String>> {
    let entered = |key: &str| input.get(key).map(|v| v.trim()).filter(|v| !v.is_empty());
    let text = |key: &str| entered(key).unwrap_or_default().to_string();
    let mut errors = BTreeMap::new();
    let mut int = |key: &str| match entered(key).map(str::parse::<i64>) {
        None => None,
        Some(Ok(n)) => Some(n),
        Some(Err(_)) => {
            errors.insert(key.to_string(), "must be a whole number".to_string());
            None
        }
    };
    let (price, free_from, days) = (int("price"), int("free_from"), int("estimated_days"));
    let vat_rate_bp = int("vat_rate_bp");
    for (key, value) in [("price", price), ("estimated_days", days)] {
        if value.is_none() {
            errors
                .entry(key.to_string())
                .or_insert_with(|| "must not be empty".to_string());
        }
    }
    let active = match entered("active") {
        None | Some("false") => false,
        Some("true") => true,
        Some(_) => {
            errors.insert("active".to_string(), "must be true or false".to_string());
            false
        }
    };
    let settings = MethodSettings {
        name_pl: text("name_pl"),
        name_en: text("name_en"),
        price: price.unwrap_or_default(),
        currency: text("currency"),
        free_from,
        estimated_days: days.unwrap_or_default(),
        erp_ref: entered("erp_ref").map(str::to_string),
        active,
        vat_rate_bp,
    };
    for (column, problem) in settings.problems() {
        errors.entry(column.to_string()).or_insert(problem);
    }
    if errors.is_empty() {
        Ok(settings)
    } else {
        Err(errors)
    }
}

fn method_item(item: Option<&str>) -> Result<&str, Error> {
    item.filter(|key| check_key(key).is_ok())
        .ok_or_else(|| Error::invalid("store: this action needs a delivery method"))
}

fn saved_message(key: &str, m: &MethodSettings) -> String {
    let state = if m.active { "on" } else { "off" };
    format!("Delivery method {key} saved: {}, {state}", money(m.price, &m.currency))
}

impl StoreAdmin {
    async fn methods(&self, key: Option<&str>) -> Result<Vec<StoredMethod>, Error> {
        let rows: Vec<MethodRow> = sqlx::query_as(METHODS_SQL)
            .bind(key)
            .fetch_all(&self.svc.pool)
            .await
            .map_err(internal)?;
        Ok(rows.into_iter().map(stored).collect())
    }

    pub(super) async fn delivery_methods(&self) -> Result<PanelBody, Error> {
        let rows: Vec<Row> = self.methods(None).await?.into_iter().map(method_row).collect();
        let total = rows.len();
        let mut body = PanelBody::new(Primitive::DataTable(DataTable {
            columns: vec![
                column("method", "Method", CellKind::Text, Align::Left),
                column("kind", "Kind", CellKind::Text, Align::Left),
                column("state", "State", CellKind::Badge, Align::Left),
                column("price", "Price", CellKind::Text, Align::Right),
                column("free_from", "Free from", CellKind::Text, Align::Right),
                column("days", "Days", CellKind::Number, Align::Right),
                column("erp_ref", "ERP product", CellKind::Mono, Align::Left),
                column("edited", "Edited", CellKind::Time, Align::Left),
            ],
            rows,
            page: PageInfo {
                next_cursor: None,
                size: total as u32,
                total: Some(total as u64),
            },
            filters: Vec::new(),
            search_placeholder: None,
            selectable: false,
            list_columns_for: None,
            list_columns_at: 0,
            item_noun: Some(Noun::new("method", "methods")),
        }));
        body.banner = Some(Banner {
            tone: Tone::Info,
            text: DELIVERY_NOTE.to_string(),
        });
        Ok(body)
    }

    pub(super) async fn delivery_form(&self, item: Option<&str>) -> Result<FormSpec, Error> {
        let found = self.methods(Some(method_item(item)?)).await?;
        let method = found
            .first()
            .ok_or_else(|| Error::not_found("store: no such delivery method"))?;
        Ok(method_form(Some(method)))
    }

    pub(super) async fn new_delivery(&self, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        let key = req.input.get(FIELD_KEY).map(|k| k.trim()).unwrap_or_default();
        let kind = req.input.get(FIELD_KIND).and_then(|k| Kind::of_word(k.trim()));
        let settings = settings_of(&req.input);
        let (kind, settings) = match (check_key(key), kind, settings) {
            (Ok(()), Some(kind), Ok(settings)) => (kind, settings),
            (key, kind, settings) => {
                let mut errors = settings.err().unwrap_or_default();
                if let Err(e) = key {
                    errors.insert(FIELD_KEY.to_string(), e.msg);
                }
                if kind.is_none() {
                    errors.insert(FIELD_KIND.to_string(), "must be courier or locker".to_string());
                }
                return Ok(InvokeOutcome::FieldErrors(errors));
            }
        };
        let hides = self.hides_goods(settings.erp_ref.as_deref()).await?;
        match self
            .svc
            .add_delivery_method(key, kind, &settings, &req.operator)
            .await?
        {
            MethodSaved::Saved => Ok(done(saved_message(key, &settings) + &hides)),
            _ => Ok(InvokeOutcome::FieldErrors(BTreeMap::from([(
                FIELD_KEY.to_string(),
                "a delivery method with this key exists".to_string(),
            )]))),
        }
    }

    pub(super) async fn edit_delivery(&self, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        let key = method_item(req.item.as_deref())?;
        let expected = req
            .expected_revision
            .ok_or_else(|| Error::invalid("store: the form carries no revision"))?;
        let settings = match settings_of(&req.input) {
            Ok(settings) => settings,
            Err(errors) => return Ok(InvokeOutcome::FieldErrors(errors)),
        };
        let hides = self.hides_goods(settings.erp_ref.as_deref()).await?;
        let saved = self
            .svc
            .save_delivery_method(key, Some(expected), &settings, &req.operator)
            .await?;
        match saved {
            MethodSaved::Stale(current_revision) => Ok(InvokeOutcome::Conflict { current_revision }),
            _ => Ok(done(saved_message(key, &settings) + &hides)),
        }
    }
}

pub(super) fn vat_label(rate_bp: i64) -> String {
    format!("VAT {}.{:02} %", rate_bp / 100, rate_bp % 100)
}

fn method_row(m: StoredMethod) -> Row {
    let s = m.settings;
    let kind = match Kind::of_kept(m.kind.as_deref()) {
        Some(kind) => text(CellKind::Text, kind.word()),
        None => toned(CellKind::Badge, m.kind.unwrap_or_default(), Some(Tone::Warn)),
    };
    let erp = match s.erp_ref {
        Some(reference) => text(CellKind::Mono, reference),
        None if s.price > 0 => toned(CellKind::Badge, "none", Some(Tone::Warn)),
        None => dash(),
    };
    Row {
        entity: None,
        cells: vec![
            Cell {
                more: vec![
                    text(CellKind::Text, format!("EN {}", s.name_en)),
                    text(CellKind::Mono, m.key.clone()),
                ],
                ..text(CellKind::Text, format!("PL {}", s.name_pl))
            },
            kind,
            if s.active {
                toned(CellKind::Badge, "on", Some(Tone::Ok))
            } else {
                text(CellKind::Badge, "off")
            },
            Cell {
                more: Vec::from_iter(s.vat_rate_bp.map(|rate| text(CellKind::Text, vat_label(rate)))),
                ..text(CellKind::Text, money(s.price, &s.currency))
            },
            s.free_from
                .map_or_else(dash, |from| text(CellKind::Text, money(from, &s.currency))),
            text(CellKind::Number, s.estimated_days.to_string()),
            erp,
            Cell {
                more: vec![text(CellKind::Text, m.updated_by)],
                ..text(CellKind::Time, m.updated_at)
            },
        ],
        highlight: false,
        item: Some(m.key),
        actions: vec![EDIT_DELIVERY.to_string()],
    }
}

#[cfg(test)]
#[path = "admin_delivery_tests.rs"]
mod tests;

//! The Extras page: the table of every extra an operator offers with a product and the forms that add and edit one.

use std::collections::BTreeSet;

use controlplane::{encode_field, FieldValue};
use storeapi::{MAX_CATEGORY_REF_BYTES, MAX_DELIVERY_KEY_BYTES, MAX_VAT_RATE_BP};

use super::delivery::vat_label;
use super::promo::{each_names_one, list_limit, named_list, words, ProductLists};
use super::*;
use crate::catalog::on_sale;
use crate::delivery::check_key;
use crate::extra_offers::{
    AppliesTo, ExtraSaved, ExtraSettings, MAX_ENGRAVED_CHARS, MAX_EXTRA_CATEGORIES, MAX_EXTRA_NAME_BYTES,
    MAX_EXTRA_PRODUCTS, MAX_EXTRA_TEXT_BYTES, SWITCH_CLOSED, SWITCH_IS_OPEN,
};

pub(super) const EXTRAS_PAGE: &str = "extras";
pub(crate) const EXTRAS: &str = "extras.table";
pub(crate) const NEW_EXTRA: &str = "new-extra";
pub(crate) const EDIT_EXTRA: &str = "edit-extra";

const FIELD_KEY: &str = "key";
const FIELD_ERP: &str = "erp_ref";
const FIELD_APPLIES: &str = "applies_to";
const FIELD_CATEGORIES: &str = "categories";
const FIELD_ADD_PRODUCTS: &str = "add_products";
const FIELD_ADD_FAMILIES: &str = "add_families";
const FIELD_REMOVE_PRODUCTS: &str = "remove_products";
const FIELD_ACTIVE: &str = "active";
const EVERY_PRODUCT: &str = "every product";
const NAMED_CATEGORIES: &str = "named categories";
const NAMED_PRODUCTS: &str = "named products";

const EXTRAS_NOTE: &str = "An extra is something done to a piece of a product for a price, such as an engraving or a \
                           gift wrap. A customer adds it to the product in the cart.";
const EDIT_NOTE: &str = "An edit changes no order already made. An extra is never deleted: switch it off.";
const ERP_NEEDED: &str = "the shop sells products of an ERP, so every extra needs an ERP product, a free one too";

/// The form shows every category by its reference or id, and what it shows can be saved again.
const _: () = assert!(MAX_EXTRA_CATEGORIES * (MAX_CATEGORY_REF_BYTES + 2) <= controlplane::MAX_INPUT_VALUE_BYTES);

const ON_SALE_SQL: &str = concat!(
    "SELECT p.title FROM store.products p JOIN store.offers o ON o.product_id = p.id \
      WHERE p.source = 'erp' AND p.external_ref = $1 AND ",
    on_sale!()
);

const OFFERS_SQL: &str = "\
SELECT e.key, e.name_pl, e.name_en, e.text_pl, e.text_en, e.price, e.currency, e.vat_rate_bp, e.erp_ref, e.text_max, \
       e.no_return, e.applies_to, e.active, e.revision, e.updated_by, \
       to_char(e.updated_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') AS updated_at, \
       (SELECT count(*) FROM store.extra_offer_categories c WHERE c.offer_key = e.key) \
       + (SELECT count(*) FROM store.extra_offer_products n WHERE n.offer_key = e.key) AS named \
  FROM store.extra_offers e \
 WHERE $1::text IS NULL OR e.key = $1 ORDER BY e.active DESC, e.currency, e.price, e.key";

/// The categories or the products an offer names, as `(id, word)`. A category's word is its reference, or its id when
/// another category answers to that reference.
const NAMED_SQL: &str = "\
SELECT c.id, CASE WHEN EXISTS (SELECT 1 FROM store.categories x \
                                WHERE x.id <> c.id AND c.reference IN (x.id, x.reference, x.name_pl, x.name_en)) \
                  THEN c.id ELSE c.reference END, COALESCE(c.name_en, c.name_pl, c.reference) \
  FROM store.extra_offer_categories n JOIN store.categories c ON c.id = n.category_id WHERE n.offer_key = $1 \
 UNION ALL \
SELECT n.product_id, COALESCE(p.external_ref, n.product_id), '' \
  FROM store.extra_offer_products n LEFT JOIN store.products p ON p.id = n.product_id WHERE n.offer_key = $1 \
 ORDER BY 2, 1";

/// Each typed word with the categories it is the id, the reference or a name of.
const CATEGORIES_BY_WORD_SQL: &str = "\
SELECT w.word, c.id FROM unnest($1::text[]) AS w(word) \
  JOIN store.categories c ON w.word IN (c.id, c.reference, c.name_pl, c.name_en)";

#[derive(sqlx::FromRow)]
struct OfferRow {
    key: String,
    name_pl: String,
    name_en: String,
    text_pl: String,
    text_en: String,
    price: i64,
    currency: String,
    vat_rate_bp: i32,
    erp_ref: Option<String>,
    text_max: Option<i32>,
    no_return: bool,
    applies_to: String,
    active: bool,
    revision: i64,
    updated_by: String,
    updated_at: String,
    named: i64,
}

/// A stored offer with what it names: `(id, word, name)` of its categories or `(id, reference)` of its products.
struct Current {
    row: OfferRow,
    categories: Vec<(String, String, String)>,
    products: Vec<(String, String)>,
}

/// The word of the form for a stored `applies_to`.
fn applies_word(stored: &str) -> &'static str {
    match stored {
        "categories" => NAMED_CATEGORIES,
        "products" => NAMED_PRODUCTS,
        _ => EVERY_PRODUCT,
    }
}

pub(super) fn extras_nav() -> NavEntry {
    NavEntry {
        section: SECTION.to_string(),
        id: EXTRAS_PAGE.to_string(),
        label: "Extras".to_string(),
        icon: "box".to_string(),
        order: 26,
        page: EXTRAS_PAGE.to_string(),
        counter: None,
    }
}

pub(super) fn extras_page() -> PageDecl {
    PageDecl {
        id: EXTRAS_PAGE.to_string(),
        title: "Extras".to_string(),
        subtitle: "What a customer can add to a product for a price: an engraving, a gift wrap.".to_string(),
        head_actions: Vec::new(),
        tiles: Vec::new(),
        layout: Layout::Stack(vec![EXTRAS.to_string()]),
        params: Vec::new(),
    }
}

pub(super) fn extras_contribution() -> ContributionDecl {
    ContributionDecl {
        cache_ttl_s: None,
        ..contribution(EXTRAS, Point::Page(EXTRAS_PAGE.to_string()), 10, "Extras")
    }
}

pub(super) fn extra_actions() -> [ActionDecl; 2] {
    [
        ActionDecl {
            emphasis: Emphasis::Primary,
            when_empty: true,
            ..action(
                NEW_EXTRA,
                ActionPoint::PanelTool(EXTRAS.to_string()),
                "New extra…",
                "plus",
                10,
                Then::Form(extra_form(None)),
            )
        },
        ActionDecl {
            prepare: true,
            ..action(
                EDIT_EXTRA,
                ActionPoint::TableRow(EXTRAS.to_string()),
                "Edit extra…",
                "edit",
                10,
                Then::Form(extra_form(None)),
            )
        },
    ]
}

/// What the page says over its table, with the reason while the switch is closed.
fn page_note() -> String {
    if SWITCH_IS_OPEN {
        return EXTRAS_NOTE.to_string();
    }
    format!("{EXTRAS_NOTE} You can set extras up now, but {SWITCH_CLOSED}.")
}

fn extra_form(current: Option<&Current>) -> FormSpec {
    let now = current.map(|c| &c.row);
    let line = |key: &str, label: &str, value: Option<String>, help: String| Field {
        mono: false,
        default: value,
        help: Some(help),
        ..string_field(key, label)
    };
    let int = |field: Field| Field {
        kind: FieldKind::Int,
        ..field
    };
    let list = |key: &str, label: &str, value: Option<String>, help: String| Field {
        kind: FieldKind::Text,
        mono: true,
        required: false,
        ..line(key, label, value, help)
    };
    let flag = |key: &str, label: &str, on: bool, help: String| {
        let kind = FieldKind::Bool;
        Field {
            required: false,
            default: Some(encode_field(&kind, &FieldValue::Bool(on))),
            kind,
            ..line(key, label, None, help)
        }
    };
    let bytes = |most: usize| format!("At most {most} bytes; a Polish letter such as ż takes two.");

    let mut fields = Vec::new();
    if current.is_none() {
        fields.push(Field {
            help: Some(format!(
                "Orders keep it, so it never changes: at most {MAX_DELIVERY_KEY_BYTES} lowercase letters, digits and hyphens."
            )),
            placeholder: Some("engraving".to_string()),
            ..string_field(FIELD_KEY, "Key")
        });
    }
    fields.extend([
        line(
            "name_pl",
            "Name (Polish)",
            now.map(|e| e.name_pl.clone()),
            bytes(MAX_EXTRA_NAME_BYTES),
        ),
        line(
            "name_en",
            "Name (English)",
            now.map(|e| e.name_en.clone()),
            bytes(MAX_EXTRA_NAME_BYTES),
        ),
        line(
            "text_pl",
            "Description (Polish)",
            now.map(|e| e.text_pl.clone()),
            format!("One short line for the customer. {}", bytes(MAX_EXTRA_TEXT_BYTES)),
        ),
        line(
            "text_en",
            "Description (English)",
            now.map(|e| e.text_en.clone()),
            format!("One short line for the customer. {}", bytes(MAX_EXTRA_TEXT_BYTES)),
        ),
        int(line(
            "price",
            "Price",
            now.map(|e| e.price.to_string()),
            "For one piece, in minor units, tax included: 1900 is 19.00. Two wrapped knives are two wraps.".to_string(),
        )),
        int(line(
            "vat_rate_bp",
            "VAT rate",
            now.map(|e| e.vat_rate_bp.to_string()),
            format!("Of the price, in hundredths of a percent, 0 to {MAX_VAT_RATE_BP}: 2300 is 23 %."),
        )),
        Field {
            mono: true,
            ..line(
                "currency",
                "Currency",
                Some(now.map_or_else(|| "PLN".to_string(), |e| e.currency.clone())),
                "The extra is offered with products in this currency.".to_string(),
            )
        },
        Field {
            required: false,
            mono: true,
            ..line(
                FIELD_ERP,
                "ERP product",
                now.and_then(|e| e.erp_ref.clone()),
                "Reference of the ERP product the extra is sold as. Every extra needs one while the shop sells products \
                 of an ERP, a free one too. While an extra names a product, on or off, the shop does not show or sell it \
                 as goods."
                    .to_string(),
            )
        },
        Field {
            required: false,
            ..int(line(
                "text_max",
                "Longest text",
                now.and_then(|e| e.text_max).map(|n| n.to_string()),
                format!(
                    "How many characters the customer can write, such as the words to engrave: 1 to \
                     {MAX_ENGRAVED_CHARS}. Empty is an extra without a text."
                ),
            ))
        },
        flag(
            "no_return",
            "Takes away the right to return",
            now.is_some_and(|e| e.no_return),
            "A customer can then send the piece back only when it is damaged, wrong or not as described.".to_string(),
        ),
        Field {
            kind: FieldKind::Enum([EVERY_PRODUCT, NAMED_CATEGORIES, NAMED_PRODUCTS].map(str::to_string).to_vec()),
            ..line(
                FIELD_APPLIES,
                "Applies to",
                Some(applies_word(now.map_or("all", |e| &e.applies_to)).to_string()),
                "Fill in only the lists of what you choose here.".to_string(),
            )
        },
        list(
            FIELD_CATEGORIES,
            "Categories",
            current
                .filter(|c| !c.categories.is_empty())
                .map(|c| c.categories.iter().map(|(_, word, _)| word.as_str()).collect::<Vec<_>>().join("\n")),
            format!(
                "All of them, one per line: a category's reference, id or name, at most {MAX_EXTRA_CATEGORIES}. A \
                 product that joins a category later is covered."
            ),
        ),
        list(
            FIELD_ADD_PRODUCTS,
            "Add products",
            None,
            format!(
                "One per line, a product's reference or id. An extra names at most {MAX_EXTRA_PRODUCTS}. {}",
                list_limit()
            ),
        ),
        list(
            FIELD_ADD_FAMILIES,
            "Add all variants of families",
            None,
            "One per line, a family's reference or id. Adds the variants it has now; one that joins later is not covered."
                .to_string(),
        ),
    ]);
    if current.is_some_and(|c| !c.products.is_empty()) {
        fields.push(list(
            FIELD_REMOVE_PRODUCTS,
            "Remove products",
            None,
            "One per line, a reference or id from the list above.".to_string(),
        ));
    }
    fields.push(Field {
        readonly: !SWITCH_IS_OPEN,
        ..flag(
            FIELD_ACTIVE,
            "On",
            now.is_some_and(|e| e.active),
            if SWITCH_IS_OPEN {
                "Customers can add an extra that is on.".to_string()
            } else {
                format!("Closed: {SWITCH_CLOSED}.")
            },
        )
    });

    let note = current.map(|c| {
        let mut note = EDIT_NOTE.to_string();
        if !c.categories.is_empty() {
            let names: Vec<&str> = c.categories.iter().map(|(_, _, name)| name.as_str()).collect();
            note.push_str(&format!(" Categories ({}): {}.", names.len(), names.join(", ")));
        }
        if !c.products.is_empty() {
            note.push_str(&format!(
                " Products ({}): {}.",
                c.products.len(),
                named_list(&c.products)
            ));
        }
        note
    });
    FormSpec {
        title: now.map(|e| format!("Extra: {}", e.key)),
        revision: now.map(|e| e.revision.max(0) as u64),
        note,
        ..form(fields, if current.is_some() { "Save extra" } else { "Add extra" })
    }
}

/// What a submitted form holds, the products and categories aside, or what is wrong with its fields.
fn settings_of(input: &BTreeMap<String, String>, errors: &mut BTreeMap<String, String>) -> ExtraSettings {
    let entered = |key: &str| input.get(key).map(|v| v.trim()).filter(|v| !v.is_empty());
    let text = |key: &str| entered(key).unwrap_or_default().to_string();
    let mut int = |key: &str, required: bool| match entered(key).map(str::parse::<i64>) {
        Some(Ok(n)) => Some(n),
        None if !required => None,
        other => {
            let why = if other.is_none() {
                "must not be empty"
            } else {
                "must be a whole number"
            };
            errors.insert(key.to_string(), why.to_string());
            None
        }
    };
    let (price, vat_rate_bp) = (int("price", true), int("vat_rate_bp", true));
    let text_max = int("text_max", false);
    let mut flag = |key: &str| match entered(key) {
        None | Some("false") => false,
        Some("true") => true,
        Some(_) => {
            errors.insert(key.to_string(), "must be true or false".to_string());
            false
        }
    };
    let (no_return, active) = (flag("no_return"), flag(FIELD_ACTIVE));
    if active && !SWITCH_IS_OPEN {
        errors.insert(FIELD_ACTIVE.to_string(), SWITCH_CLOSED.to_string());
    }
    ExtraSettings {
        name_pl: text("name_pl"),
        name_en: text("name_en"),
        text_pl: text("text_pl"),
        text_en: text("text_en"),
        price: price.unwrap_or_default(),
        currency: text("currency"),
        vat_rate_bp: vat_rate_bp.unwrap_or_default(),
        erp_ref: entered(FIELD_ERP).map(str::to_string),
        text_max,
        no_return,
        applies_to: AppliesTo::All,
        active,
    }
}

fn extra_item(item: Option<&str>) -> Result<&str, Error> {
    item.filter(|key| check_key(key).is_ok())
        .ok_or_else(|| Error::invalid("store: this action needs an extra"))
}

fn saved_message(key: &str, e: &ExtraSettings) -> String {
    let state = if e.active { "on" } else { "off" };
    format!("Extra {key} saved: {}, {state}", money(e.price, &e.currency))
}

fn field_error(field: &str, problem: &str) -> InvokeOutcome {
    InvokeOutcome::FieldErrors(BTreeMap::from([(field.to_string(), problem.to_string())]))
}

impl StoreAdmin {
    /// What to add to the message of a save that makes `erp_ref` the ERP product of an extra or a delivery method: that
    /// it hides goods the shop sells until then. It is asked before the save.
    pub(super) async fn hides_goods(&self, erp_ref: Option<&str>) -> Result<String, Error> {
        let Some(erp_ref) = erp_ref else {
            return Ok(String::new());
        };
        let title: Option<String> = sqlx::query_scalar(ON_SALE_SQL)
            .bind(erp_ref)
            .fetch_optional(&self.svc.pool)
            .await
            .map_err(internal)?;
        Ok(title.map_or_else(String::new, |title| {
            format!(". The shop sold {title} ({erp_ref}) as goods until now: it is hidden from customers while this names it")
        }))
    }

    async fn offers(&self, key: Option<&str>) -> Result<Vec<OfferRow>, Error> {
        sqlx::query_as(OFFERS_SQL)
            .bind(key)
            .fetch_all(&self.svc.pool)
            .await
            .map_err(internal)
    }

    async fn current_extra(&self, key: &str) -> Result<Current, Error> {
        let row = self.offers(Some(key)).await?.pop();
        let row = row.ok_or_else(|| Error::not_found("store: no such extra"))?;
        let mut current = Current {
            categories: Vec::new(),
            products: Vec::new(),
            row,
        };
        if current.row.named > 0 {
            let named: Vec<(String, String, String)> = sqlx::query_as(NAMED_SQL)
                .bind(key)
                .fetch_all(&self.svc.pool)
                .await
                .map_err(internal)?;
            if current.row.applies_to == "categories" {
                current.categories = named;
            } else {
                current.products = named.into_iter().map(|(id, shown, _)| (id, shown)).collect();
            }
        }
        Ok(current)
    }

    pub(super) async fn extras(&self) -> Result<PanelBody, Error> {
        let rows: Vec<Row> = self.offers(None).await?.into_iter().map(extra_row).collect();
        // The portal draws no banner over an empty table, and before the first extra the note matters most.
        if rows.is_empty() {
            return Ok(PanelBody::new(Primitive::Empty {
                title: "No extras yet".to_string(),
                detail: page_note(),
            }));
        }
        let total = rows.len();
        let mut body = PanelBody::new(Primitive::DataTable(DataTable {
            columns: vec![
                column("extra", "Extra", CellKind::Text, Align::Left),
                column("state", "State", CellKind::Badge, Align::Left),
                column("price", "Price of a piece", CellKind::Text, Align::Right),
                column("text", "Customer's text", CellKind::Text, Align::Left),
                column("applies", "Applies to", CellKind::Text, Align::Left),
                column("return", "Return", CellKind::Badge, Align::Left),
                column("erp_ref", "ERP product", CellKind::Mono, Align::Left),
                column("edited", "Edited (UTC)", CellKind::Time, Align::Left),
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
            item_noun: Some(Noun::new("extra", "extras")),
        }));
        body.banner = Some(Banner {
            tone: if SWITCH_IS_OPEN { Tone::Info } else { Tone::Warn },
            text: page_note(),
        });
        Ok(body)
    }

    pub(super) async fn edit_extra_form(&self, item: Option<&str>) -> Result<FormSpec, Error> {
        let current = self.current_extra(extra_item(item)?).await?;
        Ok(extra_form(Some(&current)))
    }

    /// What the submitted form makes the extra apply to; `products` are those named before it.
    async fn applies_to(
        &self,
        input: &BTreeMap<String, String>,
        products: &[(String, String)],
        errors: &mut BTreeMap<String, String>,
    ) -> Result<AppliesTo, Error> {
        let categories = words(input, FIELD_CATEGORIES);
        let lists = [FIELD_ADD_PRODUCTS, FIELD_ADD_FAMILIES, FIELD_REMOVE_PRODUCTS].map(|key| words(input, key));
        let (some_category, some_product) = (!categories.is_empty(), lists.iter().any(|l| !l.is_empty()));
        let chosen = input.get(FIELD_APPLIES).map(|v| v.trim()).unwrap_or_default();
        // A list that the choice does not use would be dropped, and the extra would cover something else.
        let unused = match chosen {
            EVERY_PRODUCT => some_category || some_product,
            NAMED_CATEGORIES => some_product,
            NAMED_PRODUCTS => some_category,
            _ => {
                errors.insert(
                    FIELD_APPLIES.to_string(),
                    "choose what the extra applies to".to_string(),
                );
                return Ok(AppliesTo::All);
            }
        };
        if unused {
            errors.insert(
                FIELD_APPLIES.to_string(),
                "empty the lists that this choice does not use, or choose another".to_string(),
            );
            return Ok(AppliesTo::All);
        }
        if chosen == NAMED_CATEGORIES {
            let found: Vec<(String, String)> = sqlx::query_as(CATEGORIES_BY_WORD_SQL)
                .bind(&categories)
                .fetch_all(&self.svc.pool)
                .await
                .map_err(internal)?;
            if let Err(problem) = each_names_one(&categories, &found, "category") {
                errors.insert(FIELD_CATEGORIES.to_string(), problem);
            }
            let ids: BTreeSet<String> = found.into_iter().map(|(_, id)| id).collect();
            return Ok(AppliesTo::Categories(ids.into_iter().collect()));
        }
        if chosen == NAMED_PRODUCTS {
            let [add_products, add_families, remove] = &lists;
            let lists = ProductLists {
                remove: (FIELD_REMOVE_PRODUCTS, remove),
                add_products: (FIELD_ADD_PRODUCTS, add_products),
                add_families: (FIELD_ADD_FAMILIES, add_families),
            };
            let ids = self.listed_products(lists, products, errors).await?;
            return Ok(AppliesTo::Products(ids.into_iter().collect()));
        }
        Ok(AppliesTo::All)
    }

    /// Saves the submitted form over the offer as it is at `expected`, with the `products` it names there.
    async fn save_extra_form(
        &self,
        req: &InvokeCall,
        key: &str,
        expected: Option<u64>,
        products: &[(String, String)],
        mut errors: BTreeMap<String, String>,
    ) -> Result<InvokeOutcome, Error> {
        let mut settings = settings_of(&req.input, &mut errors);
        settings.applies_to = self.applies_to(&req.input, products, &mut errors).await?;
        // A list that was refused leaves the products short, so what the rule says about them waits.
        let list_refused = errors.contains_key(FIELD_ADD_FAMILIES) || errors.contains_key(FIELD_REMOVE_PRODUCTS);
        for (field, problem) in settings.problems() {
            if field != FIELD_ADD_PRODUCTS || !list_refused {
                errors.entry(field.to_string()).or_insert(problem);
            }
        }
        if !errors.is_empty() {
            return Ok(InvokeOutcome::FieldErrors(errors));
        }
        let hides = self.hides_goods(settings.erp_ref.as_deref()).await?;
        let saved = self
            .svc
            .save_extra_offer(key, expected, &settings, &req.operator)
            .await?;
        Ok(match saved {
            ExtraSaved::Saved => done(saved_message(key, &settings) + &hides),
            ExtraSaved::Stale(current_revision) => InvokeOutcome::Conflict { current_revision },
            ExtraSaved::Taken => field_error(FIELD_KEY, "an extra with this key exists"),
            ExtraSaved::NoErpProduct => field_error(FIELD_ERP, ERP_NEEDED),
        })
    }

    pub(super) async fn new_extra(&self, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        let key = req.input.get(FIELD_KEY).map(|k| k.trim()).unwrap_or_default();
        let mut errors = BTreeMap::new();
        if let Err(e) = check_key(key) {
            errors.insert(FIELD_KEY.to_string(), e.msg);
        }
        self.save_extra_form(req, key, None, &[], errors).await
    }

    pub(super) async fn edit_extra(&self, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        let key = extra_item(req.item.as_deref())?;
        let expected = req
            .expected_revision
            .ok_or_else(|| Error::invalid("store: the form carries no revision"))?;
        let current = self.current_extra(key).await?;
        let at = current.row.revision.max(0) as u64;
        // The lists to add and remove are read against this revision's products.
        if at != expected {
            return Ok(InvokeOutcome::Conflict { current_revision: at });
        }
        self.save_extra_form(req, key, Some(expected), &current.products, BTreeMap::new())
            .await
    }
}

fn extra_row(e: OfferRow) -> Row {
    let counted = |one: &str, many: &str| match e.named {
        1 => format!("1 {one}"),
        n => format!("{n} {many}"),
    };
    let applies = match applies_word(&e.applies_to) {
        NAMED_CATEGORIES => counted("category", "categories"),
        NAMED_PRODUCTS => counted("product", "products"),
        every => every.to_string(),
    };
    Row {
        entity: None,
        cells: vec![
            Cell {
                more: vec![
                    text(CellKind::Text, format!("EN {}", e.name_en)),
                    text(CellKind::Mono, e.key.clone()),
                ],
                ..text(CellKind::Text, format!("PL {}", e.name_pl))
            },
            if e.active {
                toned(CellKind::Badge, "on", Some(Tone::Ok))
            } else {
                text(CellKind::Badge, "off")
            },
            Cell {
                more: vec![text(CellKind::Text, vat_label(e.vat_rate_bp.into()))],
                ..text(CellKind::Text, money(e.price, &e.currency))
            },
            e.text_max
                .map_or_else(dash, |n| text(CellKind::Text, format!("up to {n} characters"))),
            text(CellKind::Text, applies),
            if e.no_return {
                toned(CellKind::Badge, "only when faulty", Some(Tone::Warn))
            } else {
                text(CellKind::Badge, "as usual")
            },
            e.erp_ref.map_or_else(dash, |reference| text(CellKind::Mono, reference)),
            Cell {
                more: vec![text(CellKind::Text, e.updated_by)],
                ..text(CellKind::Time, e.updated_at)
            },
        ],
        highlight: false,
        item: Some(e.key),
        actions: vec![EDIT_EXTRA.to_string()],
    }
}

#[cfg(test)]
#[path = "admin_extras_tests.rs"]
mod tests;

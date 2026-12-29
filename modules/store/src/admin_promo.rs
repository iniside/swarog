//! The Promo codes page: the list of codes and the forms that add and edit one.

use std::collections::BTreeSet;

use controlplane::{encode_field, FieldValue};

use super::*;
use crate::promo_codes::{code_of, CodeSaved, CodeSettings, CODE_BYTES, MAX_CODE_PRODUCTS};
use crate::promo_rule::SmallestSum;
use crate::rfc3339::is_rfc3339;

pub(super) const PROMO_PAGE: &str = "promo-codes";
pub(crate) const PROMO: &str = "promo.codes";
pub(crate) const NEW_PROMO: &str = "new-promo-code";
pub(crate) const EDIT_PROMO: &str = "edit-promo-code";

const FIELD_CODE: &str = "code";
const FIELD_APPLIES: &str = "applies_to";
const FIELD_ADD_PRODUCTS: &str = "add_products";
const FIELD_ADD_FAMILIES: &str = "add_families";
const FIELD_REMOVE_PRODUCTS: &str = "remove_products";
const ALL_PRODUCTS: &str = "all products";
const NAMED_PRODUCTS: &str = "named products";

/// Where the count of a code's uses stops, or at its limit when that is higher, so a list read stays bounded.
const USES_COUNTED: i64 = 100_000;

const PROMO_NOTE: &str =
    "A code is no secret: anyone who knows it can type it, so its dates and limits are the guard. Switch the first \
     code on only after every gateway and store process runs a release that takes codes, and switch every code off \
     before going back to an older one.";
const EDIT_NOTE: &str = "An edit changes no order already made.";

const CODES_SQL: &str = "\
SELECT c.code, c.percent, to_char(c.starts_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI:SS') AS starts_at, \
       to_char(c.ends_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI:SS') AS ends_at, \
       c.max_uses, c.once_per_account, c.smallest_sum, c.currency, c.all_products, c.active, c.revision, \
       c.updated_by, to_char(c.updated_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') AS updated_at, \
       COALESCE(now() < c.starts_at, false) AS not_started, COALESCE(now() >= c.ends_at, false) AS ended, \
       (SELECT count(*) FROM (SELECT 1 FROM store.promo_code_uses(c.code) LIMIT GREATEST($4, c.max_uses)) u) AS uses, \
       (SELECT count(*) FROM store.promo_code_products n WHERE n.code = c.code) AS named \
  FROM store.promo_codes c \
 WHERE ($1::text IS NULL OR c.code ILIKE $1) AND ($2::text IS NULL OR c.code > $2) \
   AND ($3::text IS NULL OR c.code = $3) \
 ORDER BY c.code LIMIT $5";

const NAMED_SQL: &str = "\
SELECT n.product_id, COALESCE(p.external_ref, n.product_id) \
  FROM store.promo_code_products n LEFT JOIN store.products p ON p.id = n.product_id \
 WHERE n.code = $1 ORDER BY 2, 1 LIMIT $2";

/// Each typed word with the products it is the id or the reference of.
const PRODUCTS_BY_WORD_SQL: &str = "\
SELECT p.id, p.id FROM store.products p WHERE p.id = ANY ($1) \
 UNION \
SELECT p.external_ref, p.id FROM store.products p WHERE p.external_ref = ANY ($1)";

/// Each typed word with the families it is the id or the reference of, and their variants now.
const VARIANTS_BY_WORD_SQL: &str = "\
SELECT w.word, f.id, m.product_id \
  FROM unnest($1::text[]) AS w(word) \
  JOIN store.families f ON f.id = w.word OR f.reference = w.word \
  JOIN store.family_members m ON m.family_id = f.id";

#[derive(sqlx::FromRow)]
struct CodeRow {
    code: String,
    percent: i32,
    starts_at: Option<String>,
    ends_at: Option<String>,
    max_uses: Option<i64>,
    once_per_account: bool,
    smallest_sum: Option<i64>,
    currency: Option<String>,
    all_products: bool,
    active: bool,
    revision: i64,
    updated_by: String,
    updated_at: String,
    not_started: bool,
    ended: bool,
    uses: i64,
    named: i64,
}

/// A stored code with the products it names, as `(id, reference)`.
struct Current {
    row: CodeRow,
    named: Vec<(String, String)>,
}

pub(super) fn promo_actions() -> [ActionDecl; 2] {
    [
        ActionDecl {
            emphasis: Emphasis::Primary,
            when_empty: true,
            ..action(
                NEW_PROMO,
                ActionPoint::PanelTool(PROMO.to_string()),
                "New promo code…",
                "plus",
                10,
                Then::Form(code_form(None)),
            )
        },
        ActionDecl {
            prepare: true,
            ..action(
                EDIT_PROMO,
                ActionPoint::TableRow(PROMO.to_string()),
                "Edit promo code…",
                "edit",
                10,
                Then::Form(code_form(None)),
            )
        },
    ]
}

/// A stored time as the form and the table write it: without its seconds when they are zero.
pub(super) fn shown_time(at: &str) -> String {
    at.strip_suffix(":00")
        .filter(|s| s.len() == 16)
        .unwrap_or(at)
        .to_string()
}

/// The RFC 3339 form of a typed UTC time, `None` when it is not one.
pub(super) fn utc_time(typed: &str) -> Option<String> {
    if !typed.is_ascii() || !matches!(typed.len(), 16 | 19) {
        return None;
    }
    let (date, time) = typed.split_at(10);
    let time = time.strip_prefix([' ', 'T'])?;
    let seconds = if time.len() == 5 { ":00" } else { "" };
    let at = format!("{date}T{time}{seconds}Z");
    is_rfc3339(&at).then_some(at)
}

fn uses_text(uses: i64, max: Option<i64>) -> String {
    let counted = if max.is_none() && uses >= USES_COUNTED {
        format!("{}+", thousands(USES_COUNTED))
    } else {
        thousands(uses)
    };
    match max {
        Some(max) => format!("{counted} of {}", thousands(max)),
        None => counted,
    }
}

/// What one list field of the form holds: an id is 36 bytes and a textarea ends its line with CR LF.
pub(super) fn list_limit() -> String {
    let bytes = controlplane::MAX_INPUT_VALUE_BYTES;
    let ids = bytes / 38;
    format!("A field takes {bytes} bytes in one save, about {ids} product ids; put the rest in further saves.")
}

/// The references of the named products; one that several of them share is followed by the id.
pub(super) fn named_list(named: &[(String, String)]) -> String {
    let mut seen: BTreeMap<&str, usize> = BTreeMap::new();
    for (_, shown) in named {
        *seen.entry(shown).or_default() += 1;
    }
    let shown: Vec<String> = named
        .iter()
        .map(|(id, shown)| match seen[shown.as_str()] {
            1 => shown.clone(),
            _ => format!("{shown} (id {id})"),
        })
        .collect();
    shown.join(", ")
}

fn code_form(current: Option<&Current>) -> FormSpec {
    let now = current.map(|c| &c.row);
    let line = |key: &str, label: &str, value: Option<String>| Field {
        mono: false,
        default: value,
        ..string_field(key, label)
    };
    let optional = |key: &str, label: &str, value: Option<String>, help: String| Field {
        required: false,
        help: Some(help),
        ..line(key, label, value)
    };
    let int = |field: Field| Field {
        kind: FieldKind::Int,
        ..field
    };
    let flag = |key: &str, label: &str, on: bool, help: &str| {
        let kind = FieldKind::Bool;
        Field {
            required: false,
            help: Some(help.to_string()),
            default: Some(encode_field(&kind, &FieldValue::Bool(on))),
            kind,
            ..string_field(key, label)
        }
    };
    let time = |key: &str, label: &str, value: Option<&str>, empty: &str| Field {
        mono: true,
        placeholder: Some("2027-01-31 23:00".to_string()),
        ..optional(
            key,
            label,
            value.map(shown_time),
            format!("Date and time in UTC, YYYY-MM-DD HH:MM; {empty}"),
        )
    };
    let list = |key: &str, label: &str, help: &str| Field {
        kind: FieldKind::Text,
        mono: true,
        ..optional(key, label, None, format!("{help} {}", list_limit()))
    };

    let mut fields = Vec::new();
    if current.is_none() {
        let (least, most) = (CODE_BYTES.start(), CODE_BYTES.end());
        fields.push(Field {
            help: Some(format!(
                "What the customer types, in any case: {least} to {most} letters, digits and hyphens. It is never renamed or reused."
            )),
            placeholder: Some("SPRING-10".to_string()),
            ..string_field(FIELD_CODE, "Code")
        });
    }
    fields.extend([
        int(Field {
            help: Some("Taken off the price of each piece, 1 to 90.".to_string()),
            ..line("percent", "Percentage", now.map(|c| c.percent.to_string()))
        }),
        time(
            "starts_at",
            "Starts (UTC)",
            now.and_then(|c| c.starts_at.as_deref()),
            "empty starts at once.",
        ),
        time(
            "ends_at",
            "Ends (UTC)",
            now.and_then(|c| c.ends_at.as_deref()),
            "the code is in force until just before it; empty never ends.",
        ),
        int(optional(
            "max_uses",
            "Limit of uses",
            now.and_then(|c| c.max_uses).map(|n| n.to_string()),
            "Orders that are not cancelled, over all customers; empty is no limit.".to_string(),
        )),
        flag(
            "once_per_account",
            "Once per account",
            now.is_some_and(|c| c.once_per_account),
            "A guest is a new account at every visit, so the limit of uses is the real guard.",
        ),
        int(optional(
            "smallest_sum",
            "Smallest sum",
            now.and_then(|c| c.smallest_sum).map(|n| n.to_string()),
            "In minor units, tax included: 1900 is 19.00. The products the code applies to, at list prices; empty is no smallest sum.".to_string(),
        )),
        Field {
            mono: true,
            ..optional(
                "currency",
                "Currency of the smallest sum",
                Some(now.and_then(|c| c.currency.clone()).unwrap_or_else(|| "PLN".to_string())),
                "Read only with a smallest sum.".to_string(),
            )
        },
        Field {
            kind: FieldKind::Enum(vec![ALL_PRODUCTS.to_string(), NAMED_PRODUCTS.to_string()]),
            ..line(
                FIELD_APPLIES,
                "Applies to",
                Some(if now.is_none_or(|c| c.all_products) { ALL_PRODUCTS } else { NAMED_PRODUCTS }.to_string()),
            )
        },
        list(
            FIELD_ADD_PRODUCTS,
            "Add products",
            "One per line, a product's reference or id. For named products only.",
        ),
        list(
            FIELD_ADD_FAMILIES,
            "Add all variants of families",
            "One per line, a family's reference or id. Adds the variants it has now; one that joins later is not covered.",
        ),
    ]);
    if current.is_some_and(|c| !c.named.is_empty()) {
        fields.push(list(
            FIELD_REMOVE_PRODUCTS,
            "Remove products",
            "One per line, a reference or id from the list above.",
        ));
    }
    fields.push(flag(
        "active",
        "On",
        now.is_some_and(|c| c.active),
        "Customers can use a code that is on, within its dates and limits.",
    ));

    let note = current.map(|c| {
        let mut note = format!("{EDIT_NOTE} Uses so far: {}.", uses_text(c.row.uses, c.row.max_uses));
        if !c.named.is_empty() {
            note.push_str(&format!(
                " Named products ({}): {}.",
                c.named.len(),
                named_list(&c.named)
            ));
        }
        note
    });
    FormSpec {
        title: now.map(|c| format!("Promo code: {}", c.code)),
        revision: now.map(|c| c.revision.max(0) as u64),
        note,
        ..form(fields, if current.is_some() { "Save code" } else { "Add code" })
    }
}

/// What a submitted form holds beside the products, or what is wrong with its fields.
struct Entered {
    settings: CodeSettings,
    named: bool,
    add_products: Vec<String>,
    add_families: Vec<String>,
    remove_products: Vec<String>,
}

pub(super) fn words(input: &BTreeMap<String, String>, key: &str) -> Vec<String> {
    let typed = input.get(key).map(String::as_str).unwrap_or_default();
    let set: BTreeSet<&str> = typed.lines().map(str::trim).filter(|w| !w.is_empty()).collect();
    set.into_iter().map(str::to_string).collect()
}

fn entered_of(input: &BTreeMap<String, String>, errors: &mut BTreeMap<String, String>) -> Entered {
    let entered = |key: &str| input.get(key).map(|v| v.trim()).filter(|v| !v.is_empty());
    let mut int = |key: &str| match entered(key).map(str::parse::<i64>) {
        None => None,
        Some(Ok(n)) => Some(n),
        Some(Err(_)) => {
            errors.insert(key.to_string(), "must be a whole number".to_string());
            None
        }
    };
    let (percent, max_uses, smallest) = (int("percent"), int("max_uses"), int("smallest_sum"));
    if percent.is_none() {
        errors
            .entry("percent".to_string())
            .or_insert_with(|| "must not be empty".to_string());
    }
    let mut time = |key: &str| {
        let typed = entered(key)?;
        let at = utc_time(typed);
        if at.is_none() {
            errors.insert(key.to_string(), "must be a date and time, YYYY-MM-DD HH:MM".to_string());
        }
        at
    };
    let (starts_at, ends_at) = (time("starts_at"), time("ends_at"));
    let mut flag = |key: &str| match entered(key) {
        None | Some("false") => false,
        Some("true") => true,
        Some(_) => {
            errors.insert(key.to_string(), "must be true or false".to_string());
            false
        }
    };
    let (once_per_account, active) = (flag("once_per_account"), flag("active"));
    let named = match entered(FIELD_APPLIES) {
        Some(NAMED_PRODUCTS) => true,
        Some(ALL_PRODUCTS) => false,
        _ => {
            errors.insert(FIELD_APPLIES.to_string(), "choose what the code applies to".to_string());
            false
        }
    };
    let add_products = words(input, FIELD_ADD_PRODUCTS);
    let add_families = words(input, FIELD_ADD_FAMILIES);
    // A list typed for a code for all products would be dropped, and the code would cover everything.
    let remove_products = words(input, FIELD_REMOVE_PRODUCTS);
    let listed = [&add_products, &add_families, &remove_products];
    if !named && listed.iter().any(|list| !list.is_empty()) {
        errors.insert(
            FIELD_APPLIES.to_string(),
            "choose named products, or empty the lists of products to add and remove".to_string(),
        );
    }
    Entered {
        settings: CodeSettings {
            percent: percent.unwrap_or_default(),
            starts_at,
            ends_at,
            max_uses,
            once_per_account,
            smallest_sum: smallest.map(|amount| SmallestSum {
                amount,
                currency: entered("currency").unwrap_or_default().to_string(),
            }),
            products: None,
            active,
        },
        named,
        add_products,
        add_families,
        remove_products,
    }
}

/// The one thing each word means, or what is wrong with the first word that does not name exactly one.
pub(super) fn each_names_one(typed: &[String], found: &[(String, String)], what: &str) -> Result<(), String> {
    for word in typed {
        let ids: BTreeSet<&str> = found
            .iter()
            .filter(|(w, _)| w == word)
            .map(|(_, id)| id.as_str())
            .collect();
        match ids.len() {
            1 => {}
            0 => return Err(format!("no {what} {word}")),
            _ => {
                let ids: Vec<&str> = ids.into_iter().collect();
                return Err(format!(
                    "{word} names more than one {what}; use an id: {}",
                    ids.join(", ")
                ));
            }
        }
    }
    Ok(())
}

fn code_item(item: Option<&str>) -> Result<String, Error> {
    item.and_then(code_of)
        .ok_or_else(|| Error::invalid("store: this action needs a promo code"))
}

fn saved_message(code: &str, settings: &CodeSettings) -> String {
    let state = if settings.active { "on" } else { "off" };
    format!("Promo code {code} saved: {}% off, {state}", settings.percent)
}

/// What a form's three product lists make of `current`, the named products as `(id, reference)`; a list
/// with a word that names nothing is reported on its field and changes nothing.
pub(super) struct ProductLists<'a> {
    pub(super) remove: (&'a str, &'a [String]),
    pub(super) add_products: (&'a str, &'a [String]),
    pub(super) add_families: (&'a str, &'a [String]),
}

impl StoreAdmin {
    /// The ids of the products named after the lists of a form, over those named before it.
    pub(super) async fn listed_products(
        &self,
        lists: ProductLists<'_>,
        current: &[(String, String)],
        errors: &mut BTreeMap<String, String>,
    ) -> Result<BTreeSet<String>, Error> {
        let mut ids: BTreeSet<String> = current.iter().map(|(id, _)| id.clone()).collect();
        let by_word: Vec<(String, String)> = current
            .iter()
            .flat_map(|(id, shown)| [(id.clone(), id.clone()), (shown.clone(), id.clone())])
            .collect();
        let (remove_field, remove) = lists.remove;
        match each_names_one(remove, &by_word, "named product") {
            Ok(()) => {
                for (word, id) in &by_word {
                    if remove.contains(word) {
                        ids.remove(id);
                    }
                }
            }
            Err(problem) => {
                errors.insert(remove_field.to_string(), problem);
            }
        }
        let (field, typed) = lists.add_products;
        if !typed.is_empty() {
            let found: Vec<(String, String)> = sqlx::query_as(PRODUCTS_BY_WORD_SQL)
                .bind(typed)
                .fetch_all(&self.svc.pool)
                .await
                .map_err(internal)?;
            match each_names_one(typed, &found, "product") {
                Ok(()) => ids.extend(found.into_iter().map(|(_, id)| id)),
                Err(problem) => {
                    errors.insert(field.to_string(), problem);
                }
            }
        }
        let (field, typed) = lists.add_families;
        if !typed.is_empty() {
            let found: Vec<(String, String, String)> = sqlx::query_as(VARIANTS_BY_WORD_SQL)
                .bind(typed)
                .fetch_all(&self.svc.pool)
                .await
                .map_err(internal)?;
            let families: Vec<(String, String)> = found.iter().map(|(w, f, _)| (w.clone(), f.clone())).collect();
            match each_names_one(typed, &families, "family with variants") {
                Ok(()) => ids.extend(found.into_iter().map(|(_, _, id)| id)),
                Err(problem) => {
                    errors.insert(field.to_string(), problem);
                }
            }
        }
        Ok(ids)
    }
}

impl StoreAdmin {
    async fn codes(
        &self,
        needle: Option<&str>,
        after: Option<&str>,
        code: Option<&str>,
        limit: usize,
    ) -> Result<Vec<CodeRow>, Error> {
        sqlx::query_as(CODES_SQL)
            .bind(needle)
            .bind(after)
            .bind(code)
            .bind(USES_COUNTED)
            .bind(limit as i64)
            .fetch_all(&self.svc.pool)
            .await
            .map_err(internal)
    }

    async fn current_code(&self, code: &str) -> Result<Current, Error> {
        let row = self.codes(None, None, Some(code), 1).await?.pop();
        let row = row.ok_or_else(|| Error::not_found("store: no such promo code"))?;
        let named = if row.all_products {
            Vec::new()
        } else {
            sqlx::query_as(NAMED_SQL)
                .bind(code)
                .bind(MAX_CODE_PRODUCTS as i64)
                .fetch_all(&self.svc.pool)
                .await
                .map_err(internal)?
        };
        Ok(Current { row, named })
    }

    pub(super) async fn promo_codes(&self, req: &PanelQuery) -> Result<PanelBody, Error> {
        let needle = search(req);
        let mut rows = self
            .codes(needle.as_deref(), req.cursor.as_deref(), None, PAGE_SIZE + 1)
            .await?;
        let next_cursor = if rows.len() > PAGE_SIZE {
            rows.truncate(PAGE_SIZE);
            rows.last().map(|r| r.code.clone())
        } else {
            None
        };
        let total = match needle {
            Some(_) => None,
            None => {
                let n: i64 = sqlx::query_scalar("SELECT count(*) FROM store.promo_codes")
                    .fetch_one(&self.svc.pool)
                    .await
                    .map_err(internal)?;
                Some(n.max(0) as u64)
            }
        };
        // The portal draws no banner over an empty table, and before the first code the warning matters most.
        if total == Some(0) {
            return Ok(PanelBody::new(Primitive::Empty {
                title: "No promo codes yet".to_string(),
                detail: PROMO_NOTE.to_string(),
            }));
        }
        let table = DataTable {
            columns: vec![
                column("code", "Code", CellKind::Mono, Align::Left),
                column("state", "State", CellKind::Badge, Align::Left),
                column("percent", "Off", CellKind::Text, Align::Right),
                column("window", "From and until (UTC)", CellKind::Time, Align::Left),
                column("uses", "Uses", CellKind::Text, Align::Right),
                column("smallest", "Smallest sum", CellKind::Text, Align::Right),
                column("products", "Applies to", CellKind::Text, Align::Left),
                column("edited", "Edited (UTC)", CellKind::Time, Align::Left),
            ],
            rows: rows.into_iter().map(code_row).collect(),
            page: PageInfo {
                next_cursor,
                size: PAGE_SIZE as u32,
                total,
            },
            filters: Vec::new(),
            search_placeholder: Some("Code".to_string()),
            selectable: false,
            list_columns_for: None,
            list_columns_at: 0,
            item_noun: Some(Noun::new("code", "codes")),
        };
        let mut body = PanelBody::new(Primitive::DataTable(table));
        body.banner = Some(Banner {
            tone: Tone::Warn,
            text: PROMO_NOTE.to_string(),
        });
        Ok(body)
    }

    pub(super) async fn promo_form(&self, item: Option<&str>) -> Result<FormSpec, Error> {
        let current = self.current_code(&code_item(item)?).await?;
        Ok(code_form(Some(&current)))
    }

    /// The ids of the products the code names after this form, or `None` for a code for all of them.
    async fn named_products(
        &self,
        entered: &Entered,
        current: &[(String, String)],
        errors: &mut BTreeMap<String, String>,
    ) -> Result<Option<Vec<String>>, Error> {
        if !entered.named {
            return Ok(None);
        }
        let lists = ProductLists {
            remove: (FIELD_REMOVE_PRODUCTS, &entered.remove_products),
            add_products: (FIELD_ADD_PRODUCTS, &entered.add_products),
            add_families: (FIELD_ADD_FAMILIES, &entered.add_families),
        };
        let ids = self.listed_products(lists, current, errors).await?;
        Ok(Some(ids.into_iter().collect()))
    }

    /// Saves the submitted form over `current`, the code as it is at `expected`.
    async fn save_form(
        &self,
        req: &InvokeCall,
        code: &str,
        expected: Option<u64>,
        current: &[(String, String)],
        mut errors: BTreeMap<String, String>,
    ) -> Result<InvokeOutcome, Error> {
        let mut entered = entered_of(&req.input, &mut errors);
        entered.settings.products = self.named_products(&entered, current, &mut errors).await?;
        // A list that was refused leaves the set short, so what the rule says about the set waits.
        let list_refused = [FIELD_ADD_PRODUCTS, FIELD_ADD_FAMILIES, FIELD_REMOVE_PRODUCTS]
            .iter()
            .any(|f| errors.contains_key(*f));
        for (field, problem) in entered.settings.problems() {
            if field == "products" && list_refused {
                continue;
            }
            let field = if field == "products" { FIELD_ADD_PRODUCTS } else { field };
            errors.entry(field.to_string()).or_insert(problem);
        }
        if !errors.is_empty() {
            return Ok(InvokeOutcome::FieldErrors(errors));
        }
        let saved = self
            .svc
            .save_promo_code(code, expected, &entered.settings, &req.operator)
            .await;
        match saved {
            Ok(CodeSaved::Saved) => Ok(done(saved_message(code, &entered.settings))),
            Ok(CodeSaved::Stale(current_revision)) => Ok(InvokeOutcome::Conflict { current_revision }),
            Ok(CodeSaved::Taken) => Ok(InvokeOutcome::FieldErrors(BTreeMap::from([(
                FIELD_CODE.to_string(),
                "this code exists already; a code is never reused".to_string(),
            )]))),
            // Only the save compares the two times.
            Err(e) if e.status == Status::Invalid && e.msg.starts_with("ends_at: ") => Ok(InvokeOutcome::FieldErrors(
                BTreeMap::from([("ends_at".to_string(), "the end must be after the start".to_string())]),
            )),
            Err(e) => Err(e),
        }
    }

    pub(super) async fn new_promo(&self, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        let typed = req.input.get(FIELD_CODE).map(|c| c.trim()).unwrap_or_default();
        let mut errors = BTreeMap::new();
        let code = code_of(typed).unwrap_or_else(|| {
            let (least, most) = (CODE_BYTES.start(), CODE_BYTES.end());
            errors.insert(
                FIELD_CODE.to_string(),
                format!("must be {least} to {most} letters, digits and hyphens"),
            );
            String::new()
        });
        self.save_form(req, &code, None, &[], errors).await
    }

    pub(super) async fn edit_promo(&self, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        let code = code_item(req.item.as_deref())?;
        let expected = req
            .expected_revision
            .ok_or_else(|| Error::invalid("store: the form carries no revision"))?;
        let current = self.current_code(&code).await?;
        let at = current.row.revision.max(0) as u64;
        // The lists to add and remove are read against this revision's products.
        if at != expected {
            return Ok(InvokeOutcome::Conflict { current_revision: at });
        }
        self.save_form(req, &code, Some(expected), &current.named, BTreeMap::new())
            .await
    }
}

fn code_row(c: CodeRow) -> Row {
    let used_up = c.max_uses.is_some_and(|most| c.uses >= most);
    let state = if !c.active {
        text(CellKind::Badge, "off")
    } else if c.ended {
        toned(CellKind::Badge, "ended", Some(Tone::Warn))
    } else if used_up {
        toned(CellKind::Badge, "used up", Some(Tone::Warn))
    } else if c.not_started {
        toned(CellKind::Badge, "not started", Some(Tone::Info))
    } else {
        toned(CellKind::Badge, "on", Some(Tone::Ok))
    };
    let from = c.starts_at.as_deref().map_or_else(|| "at once".to_string(), shown_time);
    let until = c.ends_at.as_deref().map_or_else(|| "no end".to_string(), shown_time);
    let smallest = match c.smallest_sum.zip(c.currency.as_deref()) {
        Some((amount, currency)) => text(CellKind::Text, money(amount, currency)),
        None => dash(),
    };
    let products = if c.all_products {
        ALL_PRODUCTS.to_string()
    } else if c.named == 1 {
        "1 product".to_string()
    } else {
        format!("{} products", c.named)
    };
    let mut uses = text(CellKind::Text, uses_text(c.uses, c.max_uses));
    if c.once_per_account {
        uses.more.push(text(CellKind::Text, "once per account"));
    }
    Row {
        entity: None,
        cells: vec![
            text(CellKind::Mono, c.code.clone()),
            state,
            text(CellKind::Text, format!("{}%", c.percent)),
            Cell {
                more: vec![text(CellKind::Time, format!("until {until}"))],
                ..text(CellKind::Time, format!("from {from}"))
            },
            uses,
            smallest,
            text(CellKind::Text, products),
            Cell {
                more: vec![text(CellKind::Text, c.updated_by)],
                ..text(CellKind::Time, c.updated_at)
            },
        ],
        highlight: false,
        item: Some(c.code),
        actions: vec![EDIT_PROMO.to_string()],
    }
}

#[cfg(test)]
#[path = "admin_promo_tests.rs"]
mod tests;

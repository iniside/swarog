//! The Product sets page: the list of sets, the forms that add and edit one, and the shop's setting of a
//! promo code beside a set.

use std::collections::BTreeSet;

use controlplane::{encode_field, FieldValue};

use super::promo::{list_limit, named_list, shown_time, utc_time, words, ProductLists};
use super::*;
use crate::code_with_sets::{CodeWithSets, SettingSaved};
use crate::product_sets::{SetSaved, SetSettings, MAX_SET_PRODUCTS, SET_PARTS, SET_PERCENTS};

pub(super) const SETS_PAGE: &str = "product-sets";
pub(crate) const SETS: &str = "sets.table";
pub(crate) const SET_SETTING: &str = "sets.code-setting";
pub(crate) const NEW_SET: &str = "new-product-set";
pub(crate) const EDIT_SET: &str = "edit-product-set";
pub(crate) const CHANGE_SETTING: &str = "change-code-with-sets";

const FIELD_SETTING: &str = "setting";
const FIELD_NAME_PL: &str = "name_pl";

const SETS_NOTE: &str =
    "Switch the first set on only after every gateway and store process and the shop page run a release with sets: an \
     older one refuses the order. Switch every set off before going back to an older one.";
const EDIT_NOTE: &str = "An edit changes no order already made. A set is never deleted: switch it off.";

const EXAMPLE: &str = "Example: a knife at 400.00 and a sharpener at 100.00, a set with 10% off, a code with 20% off.";
const SETTING_WARNING: &str =
    "The setting acts only when the cart holds a full set. With \"only the dearest piece\" or \"only the cheapest \
     piece\" a customer with a code can pay more for a full set than the code alone would give (400.00 in the example).";

/// One value of the setting: the stored word, what the operator reads and what it does.
struct Choice {
    with_code: CodeWithSets,
    word: &'static str,
    label: &'static str,
    does: &'static str,
    example: &'static str,
}

const CHOICES: [Choice; 4] = [
    Choice {
        with_code: CodeWithSets::Both,
        word: "both",
        label: "both",
        does: "The set lowers the prices, then the code takes its percentage from the price in the set.",
        example: "360.00",
    },
    Choice {
        with_code: CodeWithSets::OneOfThem,
        word: "one_of_them",
        label: "one of them",
        does: "The set or the code, not both: whichever makes the products cheaper, the set when they are equal.",
        example: "400.00",
    },
    Choice {
        with_code: CodeWithSets::DearestPiece,
        word: "dearest_piece",
        label: "only the dearest piece",
        does: "The set counts, and the code lowers only the piece with the highest list price, from its list price; \
               that piece gets no set discount.",
        example: "410.00",
    },
    Choice {
        with_code: CodeWithSets::CheapestPiece,
        word: "cheapest_piece",
        label: "only the cheapest piece",
        does: "The set counts, and the code lowers only the piece with the lowest list price, from its list price; \
               that piece gets no set discount.",
        example: "440.00",
    },
];

const SETS_SQL: &str = "\
SELECT s.id, s.name_pl, s.name_en, s.text_pl, s.text_en, s.percent, s.parts, \
       to_char(s.starts_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI:SS') AS starts_at, \
       to_char(s.ends_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI:SS') AS ends_at, \
       s.active, s.revision, s.updated_by, to_char(s.updated_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') AS updated_at, \
       COALESCE(now() < s.starts_at, false) AS not_started, COALESCE(now() >= s.ends_at, false) AS ended, \
       (SELECT count(*) FROM store.product_set_products n WHERE n.set_id = s.id) AS named \
  FROM store.product_sets s \
 WHERE ($1::text IS NULL OR s.name_pl ILIKE $1 OR s.name_en ILIKE $1) \
   AND ($2::text IS NULL OR (s.name_pl, s.id) > (SELECT c.name_pl, c.id FROM store.product_sets c WHERE c.id = $2)) \
   AND ($3::text IS NULL OR s.id = $3) \
 ORDER BY s.name_pl, s.id LIMIT $4";

const PARTS_SQL: &str = "\
SELECT n.part, n.product_id, COALESCE(p.external_ref, n.product_id) \
  FROM store.product_set_products n LEFT JOIN store.products p ON p.id = n.product_id \
 WHERE n.set_id = $1 ORDER BY n.part, 3, 2";

const SETTING_SQL: &str = "\
SELECT word, revision, updated_by, to_char(updated_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') \
  FROM store.code_with_sets";

#[derive(sqlx::FromRow)]
struct SetRow {
    id: String,
    name_pl: String,
    name_en: String,
    text_pl: String,
    text_en: String,
    percent: i32,
    parts: i32,
    starts_at: Option<String>,
    ends_at: Option<String>,
    active: bool,
    revision: i64,
    updated_by: String,
    updated_at: String,
    not_started: bool,
    ended: bool,
    named: i64,
}

/// A stored set with the products of each part, as `(id, reference)`.
struct Current {
    row: SetRow,
    parts: Vec<Vec<(String, String)>>,
}

/// The stored setting: without a row it is at revision 0 and nobody saved it.
struct Setting {
    with_code: CodeWithSets,
    revision: u64,
    saved: Option<(String, String)>,
}

/// The keys of one part's three lists.
struct PartFields {
    add_products: String,
    add_families: String,
    remove_products: String,
}

fn part_fields(part: usize) -> PartFields {
    PartFields {
        add_products: format!("part_{part}_add_products"),
        add_families: format!("part_{part}_add_families"),
        remove_products: format!("part_{part}_remove_products"),
    }
}

pub(super) fn set_actions() -> [ActionDecl; 3] {
    [
        ActionDecl {
            emphasis: Emphasis::Primary,
            when_empty: true,
            ..action(
                NEW_SET,
                ActionPoint::PanelTool(SETS.to_string()),
                "New product set…",
                "plus",
                10,
                Then::Form(set_form(None)),
            )
        },
        ActionDecl {
            prepare: true,
            ..action(
                EDIT_SET,
                ActionPoint::TableRow(SETS.to_string()),
                "Edit product set…",
                "edit",
                10,
                Then::Form(set_form(None)),
            )
        },
        ActionDecl {
            prepare: true,
            ..action(
                CHANGE_SETTING,
                ActionPoint::TableRow(SET_SETTING.to_string()),
                "Choose this setting…",
                "edit",
                10,
                Then::Form(setting_form(&CHOICES[0], 0)),
            )
        },
    ]
}

fn set_form(current: Option<&Current>) -> FormSpec {
    let now = current.map(|c| &c.row);
    let line = |key: &str, label: &str, value: Option<String>| Field {
        mono: false,
        default: value,
        ..string_field(key, label)
    };
    let prose = |key: &str, label: &str, value: Option<String>, help: &str| Field {
        kind: FieldKind::Text,
        help: Some(help.to_string()),
        ..line(key, label, value)
    };
    let time = |key: &str, label: &str, value: Option<&str>, empty: &str| Field {
        mono: true,
        required: false,
        placeholder: Some("2027-01-31 23:00".to_string()),
        help: Some(format!("Date and time in UTC, YYYY-MM-DD HH:MM; {empty}")),
        ..line(key, label, value.map(shown_time))
    };
    let list = |key: &str, label: String, help: String| Field {
        kind: FieldKind::Text,
        mono: true,
        required: false,
        help: Some(help),
        ..line(key, &label, None)
    };

    let mut fields = vec![
        line(FIELD_NAME_PL, "Name (Polish)", now.map(|s| s.name_pl.clone())),
        line("name_en", "Name (English)", now.map(|s| s.name_en.clone())),
        prose(
            "text_pl",
            "Text (Polish)",
            now.map(|s| s.text_pl.clone()),
            "One short line for the customer.",
        ),
        prose(
            "text_en",
            "Text (English)",
            now.map(|s| s.text_en.clone()),
            "One short line for the customer.",
        ),
        Field {
            kind: FieldKind::Int,
            help: Some(format!(
                "Taken off the price of each piece in the set, {} to {}.",
                SET_PERCENTS.start(),
                SET_PERCENTS.end()
            )),
            ..line("percent", "Percentage", now.map(|s| s.percent.to_string()))
        },
        time(
            "starts_at",
            "Starts (UTC)",
            now.and_then(|s| s.starts_at.as_deref()),
            "empty starts at once.",
        ),
        time(
            "ends_at",
            "Ends (UTC)",
            now.and_then(|s| s.ends_at.as_deref()),
            "the set is in force until just before it; empty never ends.",
        ),
    ];
    for part in 1..=*SET_PARTS.end() {
        let keys = part_fields(part);
        let which = if part <= *SET_PARTS.start() {
            "A set needs it."
        } else {
            "Empty when the set has fewer parts."
        };
        fields.push(list(
            &keys.add_products,
            format!("Part {part}: add products"),
            format!(
                "One per line, a product's reference or id. Any one of them fills the part. {which} {}",
                list_limit()
            ),
        ));
        fields.push(list(
            &keys.add_families,
            format!("Part {part}: add all variants of families"),
            "One per line, a family's reference or id. Adds the variants it has now; one that joins later is not covered."
                .to_string(),
        ));
        if current.is_some_and(|c| c.parts.get(part - 1).is_some_and(|p| !p.is_empty())) {
            fields.push(list(
                &keys.remove_products,
                format!("Part {part}: remove products"),
                "One per line, a reference or id from the list above. A part left without products is dropped."
                    .to_string(),
            ));
        }
    }
    let kind = FieldKind::Bool;
    fields.push(Field {
        required: false,
        help: Some("Customers get a set that is on, within its dates.".to_string()),
        default: Some(encode_field(&kind, &FieldValue::Bool(now.is_some_and(|s| s.active)))),
        kind,
        ..string_field("active", "On")
    });

    let note = match current {
        None => format!(
            "A customer whose cart has one piece for every part pays less. A set names at most {MAX_SET_PRODUCTS} \
             products, each in one part. {SETS_NOTE}"
        ),
        Some(c) => {
            let mut note = EDIT_NOTE.to_string();
            for (part, products) in (1..).zip(&c.parts) {
                note.push_str(&format!(" Part {part} ({}): {}.", products.len(), named_list(products)));
            }
            note
        }
    };
    FormSpec {
        title: now.map(|s| format!("Product set: {}", s.name_pl)),
        revision: now.map(|s| s.revision.max(0) as u64),
        note: Some(note),
        ..form(fields, if current.is_some() { "Save set" } else { "Add set" })
    }
}

fn setting_form(chosen: &Choice, revision: u64) -> FormSpec {
    let field = Field {
        kind: FieldKind::Enum(CHOICES.iter().map(|c| c.label.to_string()).collect()),
        mono: false,
        default: Some(chosen.label.to_string()),
        ..string_field(FIELD_SETTING, "A code and a set in one cart")
    };
    let values: Vec<String> = CHOICES
        .iter()
        .map(|c| format!("\"{}\": {} In the example {}.", c.label, c.does, c.example))
        .collect();
    FormSpec {
        title: Some("What a code does beside a set".to_string()),
        revision: Some(revision),
        note: Some(format!("{EXAMPLE} {} {SETTING_WARNING}", values.join(" "))),
        ..form(vec![field], "Save setting")
    }
}

/// What a submitted set form holds, its parts aside, or what is wrong with its fields.
fn settings_of(input: &BTreeMap<String, String>, errors: &mut BTreeMap<String, String>) -> SetSettings {
    let entered = |key: &str| input.get(key).map(|v| v.trim()).filter(|v| !v.is_empty());
    let line = |key: &str| entered(key).unwrap_or_default().to_string();
    let percent = match entered("percent").map(str::parse::<i64>) {
        Some(Ok(n)) => n,
        other => {
            let why = if other.is_none() {
                "must not be empty"
            } else {
                "must be a whole number"
            };
            errors.insert("percent".to_string(), why.to_string());
            0
        }
    };
    let mut time = |key: &str| {
        let typed = entered(key)?;
        let at = utc_time(typed);
        if at.is_none() {
            errors.insert(key.to_string(), "must be a date and time, YYYY-MM-DD HH:MM".to_string());
        }
        at
    };
    let (starts_at, ends_at) = (time("starts_at"), time("ends_at"));
    let active = match entered("active") {
        None | Some("false") => false,
        Some("true") => true,
        Some(_) => {
            errors.insert("active".to_string(), "must be true or false".to_string());
            false
        }
    };
    SetSettings {
        name_pl: line(FIELD_NAME_PL),
        name_en: line("name_en"),
        text_pl: line("text_pl"),
        text_en: line("text_en"),
        percent,
        starts_at,
        ends_at,
        parts: Vec::new(),
        active,
    }
}

fn set_item(item: Option<&str>) -> Result<&str, Error> {
    item.filter(|id| crate::catalog::is_uuid_text(id))
        .ok_or_else(|| Error::invalid("store: this action needs a product set"))
}

fn choice_item(item: Option<&str>) -> Result<&'static Choice, Error> {
    CHOICES
        .iter()
        .find(|c| item == Some(c.word))
        .ok_or_else(|| Error::invalid("store: this action needs a value of the setting"))
}

fn saved_message(s: &SetSettings) -> String {
    let state = if s.active { "on" } else { "off" };
    format!("Product set {} saved: {}% off, {state}", s.name_pl, s.percent)
}

impl StoreAdmin {
    async fn sets(
        &self,
        needle: Option<&str>,
        after: Option<&str>,
        id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<SetRow>, Error> {
        sqlx::query_as(SETS_SQL)
            .bind(needle)
            .bind(after)
            .bind(id)
            .bind(limit as i64)
            .fetch_all(&self.svc.pool)
            .await
            .map_err(internal)
    }

    async fn current_set(&self, id: &str) -> Result<Current, Error> {
        let row = self.sets(None, None, Some(id), 1).await?.pop();
        let row = row.ok_or_else(|| Error::not_found("store: no such product set"))?;
        let named: Vec<(i32, String, String)> = sqlx::query_as(PARTS_SQL)
            .bind(id)
            .fetch_all(&self.svc.pool)
            .await
            .map_err(internal)?;
        let mut parts = vec![Vec::new(); row.parts.max(0) as usize];
        for (part, product, shown) in named {
            if let Some(of) = parts.get_mut((part.max(1) - 1) as usize) {
                of.push((product, shown));
            }
        }
        Ok(Current { row, parts })
    }

    pub(super) async fn product_sets(&self, req: &PanelQuery) -> Result<PanelBody, Error> {
        let needle = search(req);
        let mut rows = self
            .sets(needle.as_deref(), req.cursor.as_deref(), None, PAGE_SIZE + 1)
            .await?;
        let next_cursor = if rows.len() > PAGE_SIZE {
            rows.truncate(PAGE_SIZE);
            rows.last().map(|r| r.id.clone())
        } else {
            None
        };
        let total = match needle {
            Some(_) => None,
            None => {
                let n: i64 = sqlx::query_scalar("SELECT count(*) FROM store.product_sets")
                    .fetch_one(&self.svc.pool)
                    .await
                    .map_err(internal)?;
                Some(n.max(0) as u64)
            }
        };
        // The portal draws no banner over an empty table, and before the first set the warning matters most.
        if total == Some(0) {
            return Ok(PanelBody::new(Primitive::Empty {
                title: "No product sets yet".to_string(),
                detail: SETS_NOTE.to_string(),
            }));
        }
        let table = DataTable {
            columns: vec![
                column("name", "Name", CellKind::Text, Align::Left),
                column("state", "State", CellKind::Badge, Align::Left),
                column("percent", "Off", CellKind::Text, Align::Right),
                column("parts", "Parts", CellKind::Text, Align::Left),
                column("window", "From and until (UTC)", CellKind::Time, Align::Left),
                column("edited", "Edited (UTC)", CellKind::Time, Align::Left),
            ],
            rows: rows.into_iter().map(set_row).collect(),
            page: PageInfo {
                next_cursor,
                size: PAGE_SIZE as u32,
                total,
            },
            filters: Vec::new(),
            search_placeholder: Some("Name".to_string()),
            selectable: false,
            list_columns_for: None,
            list_columns_at: 0,
            item_noun: Some(Noun::new("set", "sets")),
        };
        let mut body = PanelBody::new(Primitive::DataTable(table));
        body.banner = Some(Banner {
            tone: Tone::Warn,
            text: SETS_NOTE.to_string(),
        });
        Ok(body)
    }

    async fn setting(&self) -> Result<Setting, Error> {
        let row: Option<(String, i64, String, String)> = sqlx::query_as(SETTING_SQL)
            .fetch_optional(&self.svc.pool)
            .await
            .map_err(internal)?;
        Ok(Setting {
            with_code: CodeWithSets::of_stored(row.as_ref().map(|r| r.0.as_str()))?,
            revision: row.as_ref().map_or(0, |r| r.1.max(0) as u64),
            saved: row.map(|r| (r.2, r.3)),
        })
    }

    pub(super) async fn set_setting(&self) -> Result<PanelBody, Error> {
        let now = self.setting().await?;
        let rows: Vec<Row> = CHOICES.iter().map(|c| choice_row(c, &now)).collect();
        let wrapped = |key: &str, label: &str| Column {
            wrap: true,
            ..column(key, label, CellKind::Text, Align::Left)
        };
        let table = DataTable {
            columns: vec![
                wrapped("value", "Setting"),
                column("current", "Now", CellKind::Badge, Align::Left),
                wrapped("does", "What a code does when the cart holds a full set"),
                column("example", "Customer pays", CellKind::Text, Align::Right),
            ],
            page: PageInfo {
                next_cursor: None,
                size: rows.len() as u32,
                total: Some(rows.len() as u64),
            },
            rows,
            filters: Vec::new(),
            search_placeholder: None,
            selectable: false,
            list_columns_for: None,
            list_columns_at: 0,
            item_noun: Some(Noun::new("setting", "settings")),
        };
        let mut body = PanelBody::new(Primitive::DataTable(table));
        body.banner = Some(Banner {
            tone: Tone::Warn,
            text: SETTING_WARNING.to_string(),
        });
        body.foot = Some(EXAMPLE.to_string());
        Ok(body)
    }

    pub(super) async fn set_edit_form(&self, item: Option<&str>) -> Result<FormSpec, Error> {
        let current = self.current_set(set_item(item)?).await?;
        Ok(set_form(Some(&current)))
    }

    pub(super) async fn setting_change_form(&self, item: Option<&str>) -> Result<FormSpec, Error> {
        let chosen = choice_item(item)?;
        Ok(setting_form(chosen, self.setting().await?.revision))
    }

    pub(super) async fn change_setting(&self, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        let expected = req
            .expected_revision
            .ok_or_else(|| Error::invalid("store: the form carries no revision"))?;
        let typed = req.input.get(FIELD_SETTING).map(String::as_str);
        let Some(chosen) = CHOICES.iter().find(|c| typed == Some(c.label)) else {
            return Ok(InvokeOutcome::FieldErrors(BTreeMap::from([(
                FIELD_SETTING.to_string(),
                "choose what a code does beside a set".to_string(),
            )])));
        };
        match self
            .svc
            .save_code_with_sets(expected, chosen.word, &req.operator)
            .await?
        {
            SettingSaved::Saved(_) => Ok(done(format!("A code beside a set: {}", chosen.label))),
            SettingSaved::Stale(current_revision) => Ok(InvokeOutcome::Conflict { current_revision }),
        }
    }

    /// Saves the submitted form over `current`, the set as it is at `existing`'s revision.
    async fn save_set_form(
        &self,
        req: &InvokeCall,
        existing: Option<(&str, u64)>,
        current: &[Vec<(String, String)>],
    ) -> Result<InvokeOutcome, Error> {
        let mut errors = BTreeMap::new();
        let mut settings = settings_of(&req.input, &mut errors);
        let mut list_refused = false;
        for part in 1..=*SET_PARTS.end() {
            let keys = part_fields(part);
            let before = current.get(part - 1).map(Vec::as_slice).unwrap_or_default();
            let (remove, add_products, add_families) = (
                words(&req.input, &keys.remove_products),
                words(&req.input, &keys.add_products),
                words(&req.input, &keys.add_families),
            );
            let lists = ProductLists {
                remove: (&keys.remove_products, &remove),
                add_products: (&keys.add_products, &add_products),
                add_families: (&keys.add_families, &add_families),
            };
            let refused = errors.len();
            let ids: BTreeSet<String> = self.listed_products(lists, before, &mut errors).await?;
            list_refused |= errors.len() > refused;
            if !ids.is_empty() {
                settings.parts.push(ids.into_iter().collect());
            }
        }
        for (field, problem) in settings.problems() {
            let field = match field {
                // A refused list leaves a part short, so what the rule says about the parts waits.
                "parts" if list_refused => continue,
                "parts" => {
                    let short = settings.parts.len() < *SET_PARTS.start();
                    part_fields(if short { settings.parts.len() + 1 } else { 1 }).add_products
                }
                other => other.to_string(),
            };
            errors.entry(field).or_insert(problem);
        }
        if !errors.is_empty() {
            return Ok(InvokeOutcome::FieldErrors(errors));
        }
        let saved = match existing {
            None => self.svc.add_product_set(&settings, &req.operator).await,
            Some(_) => self.svc.save_product_set(existing, &settings, &req.operator).await,
        };
        match saved {
            Ok(SetSaved::Saved(_)) => Ok(done(saved_message(&settings))),
            Ok(SetSaved::Stale(current_revision)) => Ok(InvokeOutcome::Conflict { current_revision }),
            Ok(SetSaved::Taken) => Ok(InvokeOutcome::FieldErrors(BTreeMap::from([(
                FIELD_NAME_PL.to_string(),
                "a set with this name exists; look at the list before adding it again".to_string(),
            )]))),
            // Only the save compares the two times.
            Err(e) if e.status == Status::Invalid && e.msg.starts_with("ends_at: ") => Ok(InvokeOutcome::FieldErrors(
                BTreeMap::from([("ends_at".to_string(), "the end must be after the start".to_string())]),
            )),
            Err(e) => Err(e),
        }
    }

    pub(super) async fn new_set(&self, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        self.save_set_form(req, None, &[]).await
    }

    pub(super) async fn edit_set(&self, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        let id = set_item(req.item.as_deref())?;
        let expected = req
            .expected_revision
            .ok_or_else(|| Error::invalid("store: the form carries no revision"))?;
        let current = self.current_set(id).await?;
        let at = current.row.revision.max(0) as u64;
        // The lists to add and remove are read against this revision's parts.
        if at != expected {
            return Ok(InvokeOutcome::Conflict { current_revision: at });
        }
        self.save_set_form(req, Some((id, expected)), &current.parts).await
    }
}

fn set_row(s: SetRow) -> Row {
    let state = if !s.active {
        text(CellKind::Badge, "off")
    } else if s.ended {
        toned(CellKind::Badge, "ended", Some(Tone::Warn))
    } else if s.not_started {
        toned(CellKind::Badge, "not started", Some(Tone::Info))
    } else {
        toned(CellKind::Badge, "on", Some(Tone::Ok))
    };
    let from = s.starts_at.as_deref().map_or_else(|| "at once".to_string(), shown_time);
    let until = s.ends_at.as_deref().map_or_else(|| "no end".to_string(), shown_time);
    Row {
        entity: None,
        cells: vec![
            Cell {
                more: vec![text(CellKind::Text, format!("EN {}", s.name_en))],
                ..text(CellKind::Text, format!("PL {}", s.name_pl))
            },
            state,
            text(CellKind::Text, format!("{}%", s.percent)),
            text(CellKind::Text, format!("{} parts, {} products", s.parts, s.named)),
            Cell {
                more: vec![text(CellKind::Time, format!("until {until}"))],
                ..text(CellKind::Time, format!("from {from}"))
            },
            Cell {
                more: vec![text(CellKind::Text, s.updated_by)],
                ..text(CellKind::Time, s.updated_at)
            },
        ],
        highlight: false,
        item: Some(s.id),
        actions: vec![EDIT_SET.to_string()],
    }
}

fn choice_row(c: &Choice, now: &Setting) -> Row {
    let current = c.with_code == now.with_code;
    let mut state = if current {
        toned(CellKind::Badge, "current", Some(Tone::Ok))
    } else {
        dash()
    };
    if let (true, Some((by, at))) = (current, &now.saved) {
        state.more.push(text(CellKind::Time, format!("{at} by {by}")));
    }
    Row {
        entity: None,
        cells: vec![
            text(CellKind::Text, c.label),
            state,
            text(CellKind::Text, c.does),
            text(CellKind::Text, c.example),
        ],
        highlight: current,
        item: Some(c.word.to_string()),
        actions: vec![CHANGE_SETTING.to_string()],
    }
}

#[cfg(test)]
#[path = "admin_sets_tests.rs"]
mod tests;

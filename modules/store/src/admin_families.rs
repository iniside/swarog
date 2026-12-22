//! The families panel of the Products & offers page and the form for the shop's own words.

use sqlx::Row as _;
use storeapi::{LocalText, Spec};

use super::*;
use crate::catalog::is_offered;
use crate::shop_texts::{
    self, held_texts_join, shop_texts_columns, shop_texts_join, shown_name, Saved, ShopTexts, MAX_BADGE_BYTES,
    MAX_LONG_TEXT_BYTES, MAX_SPECS, MAX_SPEC_LABEL_BYTES, MAX_SPEC_VALUE_BYTES, MAX_TAGLINE_BYTES, MAX_TAGS,
    MAX_TAG_BYTES,
};

pub(crate) const EDIT_TEXTS: &str = "edit-texts";

const TEXTS_NOTE: &str = "The shop's own words, one row per family or per product standing alone. They win over the \
                          feed's texts field by field, and a sync never changes them.";
const FORM_NOTE: &str = "An empty field shows the feed's text in its language, or else the text in the other language.";
/// How much of a feed text a placeholder shows.
const PLACEHOLDER_CHARS: usize = 120;

/// `k` is every group and every product standing alone, under the id its texts are kept by.
const FAMILIES_SQL: &str = concat!(
    "WITH k AS ( \
       SELECT g.id, g.name, g.reference AS ref, g.source FROM store.families g \
       UNION ALL \
       SELECT s.id, s.title, s.external_ref, s.source FROM store.products s \
        WHERE NOT EXISTS (SELECT 1 FROM store.family_members sm WHERE sm.product_id = s.id) \
     ), listed AS ( \
       SELECT k.*, f.id AS family_id, w.subject_id, w.updated_at, w.updated_by, ",
    shown_name!("pl"),
    " AS shown_pl, ",
    shown_name!("en"),
    " AS shown_en \
         FROM k LEFT JOIN store.families f ON f.id = k.id ",
    shop_texts_join!(),
    "LEFT JOIN store.product_details d ON d.product_id = k.id \
        WHERE ($1::text IS NULL OR k.name ILIKE $1 OR k.ref ILIKE $1 OR k.id ILIKE $1 \
               OR ",
    shown_name!("pl"),
    " ILIKE $1 OR ",
    shown_name!("en"),
    " ILIKE $1 \
               OR EXISTS (SELECT 1 FROM store.family_members sm JOIN store.products s ON s.id = sm.product_id \
                           WHERE sm.family_id = k.id AND s.external_ref ILIKE $1)) \
          AND ($2::text IS NULL OR (k.name, k.id) > (SELECT c.name, c.id FROM k c WHERE c.id = $2)) \
        ORDER BY k.name, k.id LIMIT $3 \
     ) \
     SELECT l.id, l.name, l.ref, l.source, l.shown_pl, l.shown_en, l.subject_id, wp.external_ref, l.updated_by, \
            to_char(l.updated_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI'), v.variants, v.on_sale \
       FROM listed l \
       LEFT JOIN store.products wp ON wp.id = l.subject_id AND l.subject_id <> l.id \
      CROSS JOIN LATERAL ( \
            SELECT count(*) AS variants, count(*) FILTER (WHERE ",
    is_offered!(),
    ") AS on_sale \
              FROM (SELECT l.id WHERE l.family_id IS NULL \
                    UNION ALL \
                    SELECT vm.product_id FROM store.family_members vm WHERE vm.family_id = l.family_id) i (id) \
              JOIN store.products p ON p.id = i.id JOIN store.offers o ON o.product_id = p.id) v \
      ORDER BY l.name, l.id"
);

type FamilyRow = (
    String,
    String,
    String,
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    i64,
    i64,
);

const FAMILIES_TOTAL_SQL: &str = "\
SELECT (SELECT count(*) FROM store.families) \
     + (SELECT count(*) FROM store.products p \
         WHERE NOT EXISTS (SELECT 1 FROM store.family_members m WHERE m.product_id = p.id))";

/// The effective texts of one family, the revision of its own row, the member whose texts are held
/// back, and what the feed says.
const TEXTS_SQL: &str = concat!(
    "SELECT COALESCE(f.name, p.title) AS family_name, f.id IS NOT NULL AS grouped, \
            EXISTS (SELECT 1 FROM store.family_members m WHERE m.product_id = k.id) AS joined, \
            COALESCE((SELECT own.revision FROM store.shop_texts own WHERE own.subject_id = k.id), 0) AS revision, \
            wp.external_ref AS written_for, d.title_pl, d.title_en, d.description_pl, d.description_en, p.description, \
            hp.external_ref AS held_for, held.active AS held_active, held.members AS held_members, \
            to_char(held.available_from AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') AS held_from, \
            w.name_pl, w.name_en, ",
    shop_texts_columns!(),
    " FROM (SELECT $1::text AS id, true AS whole) k \
      LEFT JOIN store.families f ON f.id = k.id \
      LEFT JOIN store.products p ON p.id = k.id ",
    shop_texts_join!(),
    held_texts_join!(),
    "LEFT JOIN store.product_details d ON d.product_id = k.id \
     LEFT JOIN store.products hp ON hp.id = held.subject_id \
     LEFT JOIN store.products wp ON wp.id = w.subject_id AND w.subject_id <> k.id"
);

/// What the shop shows for a text the operator left empty: the feed's in each language, and
/// `plain`, of no stated language, while both languages have none.
#[derive(Default)]
struct FeedText {
    local: LocalText,
    plain: Option<String>,
}

impl FeedText {
    fn placeholders(&self) -> LocalText {
        let one = |own: &Option<String>, other: &Option<String>, other_name: &str| match (own, other, &self.plain) {
            (Some(text), _, _) => Some(format!("From the feed: {}", shortened(text))),
            (None, Some(_), _) => Some(format!("The shop shows the {other_name} text while this is empty")),
            (None, None, plain) => plain
                .as_ref()
                .map(|text| format!("While both languages are empty: {}", shortened(text))),
        };
        LocalText {
            pl: one(&self.local.pl, &self.local.en, "English"),
            en: one(&self.local.en, &self.local.pl, "Polish"),
        }
    }
}

#[derive(Default)]
struct FeedTexts {
    names: FeedText,
    description: FeedText,
}

pub(super) fn edit_texts_action() -> ActionDecl {
    ActionDecl {
        prepare: true,
        ..action(
            EDIT_TEXTS,
            ActionPoint::TableRow(FAMILIES.to_string()),
            "Edit shop texts…",
            "edit",
            10,
            Then::Form(texts_form_spec(&ShopTexts::default(), &FeedTexts::default())),
        )
    }
}

fn texts_form_spec(texts: &ShopTexts, feed: &FeedTexts) -> FormSpec {
    let (feed_names, feed_description) = (feed.names.placeholders(), feed.description.placeholders());
    let bytes = |cap: usize| Some(format!("At most {cap} bytes; a Polish letter such as ż takes two."));
    let field = |key: &str, label: &str, kind: FieldKind, value: &Option<String>, empty: &Option<String>| Field {
        kind,
        required: false,
        mono: false,
        default: value.clone(),
        placeholder: empty.clone(),
        ..string_field(key, label)
    };
    let pair = |key: &str, label: &str, kind: FieldKind, value: &LocalText, empty: &LocalText, cap: usize| {
        let one = |lang: &str, side: &str, value: &Option<String>, empty: &Option<String>| Field {
            help: bytes(cap),
            ..field(
                &format!("{key}_{lang}"),
                &format!("{label} ({side})"),
                kind.clone(),
                value,
                empty,
            )
        };
        [
            one("pl", "Polish", &value.pl, &empty.pl),
            one("en", "English", &value.en, &empty.en),
        ]
    };
    let none = LocalText::default();
    let mut fields = Vec::new();
    fields.extend(pair(
        "name",
        "Name",
        FieldKind::String,
        &texts.names,
        &feed_names,
        storeapi::MAX_LOCAL_TITLE_BYTES,
    ));
    fields.extend(pair(
        "tagline",
        "Tagline",
        FieldKind::String,
        &texts.tagline,
        &none,
        MAX_TAGLINE_BYTES,
    ));
    fields.extend(pair(
        "badge",
        "Badge",
        FieldKind::String,
        &texts.badge,
        &none,
        MAX_BADGE_BYTES,
    ));
    fields.extend(pair(
        "description",
        "Description",
        FieldKind::Text,
        &texts.description,
        &feed_description,
        MAX_LONG_TEXT_BYTES,
    ));
    fields.extend(pair(
        "care",
        "Care",
        FieldKind::Text,
        &texts.care,
        &none,
        MAX_LONG_TEXT_BYTES,
    ));
    let drawn = |lines: String| (!lines.is_empty()).then_some(lines);
    fields.push(Field {
        placeholder: Some("Do kuchni | For the kitchen".to_string()),
        help: Some(format!(
            "One per line, Polish | English; a side may stay empty. At most {MAX_TAGS} tags of {MAX_TAG_BYTES} bytes."
        )),
        ..field(
            "tags",
            "Tags",
            FieldKind::Text,
            &drawn(texts.tags.iter().map(two_sides).collect::<Vec<_>>().join("\n")),
            &None,
        )
    });
    fields.push(Field {
        placeholder: Some("Twardość: 60 HRC | Hardness: 60 HRC".to_string()),
        help: Some(format!(
            "One per line, label: value, Polish | English; a side may stay empty. At most {MAX_SPECS} lines and {} \
             bytes in all, a label {MAX_SPEC_LABEL_BYTES} and a value {MAX_SPEC_VALUE_BYTES}.",
            controlplane::MAX_INPUT_VALUE_BYTES
        )),
        ..field(
            "specs",
            "Specs",
            FieldKind::Text,
            &drawn(spec_lines(&texts.specs)),
            &None,
        )
    });
    FormSpec {
        note: Some(FORM_NOTE.to_string()),
        ..form(fields, "Save texts")
    }
}

fn shortened(text: &str) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match flat.char_indices().nth(PLACEHOLDER_CHARS) {
        Some((at, _)) => format!("{}…", &flat[..at]),
        None => flat,
    }
}

fn two_sides(text: &LocalText) -> String {
    match (&text.pl, &text.en) {
        (pl, None) => pl.clone().unwrap_or_default(),
        (pl, Some(en)) => format!("{} | {en}", pl.as_deref().unwrap_or_default())
            .trim_start()
            .to_string(),
    }
}

fn spec_line(spec: &Spec) -> String {
    let side = |label: &Option<String>, value: &Option<String>| {
        label.as_ref().zip(value.as_ref()).map(|(l, v)| format!("{l}: {v}"))
    };
    two_sides(&LocalText {
        pl: side(&spec.label.pl, &spec.value.pl),
        en: side(&spec.label.en, &spec.value.en),
    })
}

fn spec_lines(specs: &[Spec]) -> String {
    specs.iter().map(spec_line).collect::<Vec<_>>().join("\n")
}

/// A textarea posts its line breaks as CR LF, and a carriage return is a refused control character.
fn entered(input: &BTreeMap<String, String>, key: &str) -> Option<String> {
    let text = input.get(key)?.replace("\r\n", "\n");
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_string())
}

/// The lines of a field as `Polish | English`, blank lines left out.
fn lines_of(text: Option<String>) -> Result<Vec<LocalText>, String> {
    let some = |side: &str| Some(side.trim().to_string()).filter(|s| !s.is_empty());
    text.unwrap_or_default()
        .split('\n')
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(|l| {
            let (pl, en) = l.split_once('|').unwrap_or((l, ""));
            if en.contains('|') {
                return Err(format!("{l:?} has more than one |"));
            }
            Ok(LocalText {
                pl: some(pl),
                en: some(en),
            })
        })
        .collect()
}

fn specs_of(text: Option<String>) -> Result<Vec<Spec>, String> {
    let side = |side: Option<String>| match side {
        None => Ok((None, None)),
        Some(s) => match s.split_once(':').map(|(l, v)| (l.trim(), v.trim())) {
            Some((l, v)) if !l.is_empty() && !v.is_empty() => Ok((Some(l.to_string()), Some(v.to_string()))),
            _ => Err(format!("{s:?} is not label: value")),
        },
    };
    lines_of(text)?
        .into_iter()
        .map(|line| {
            let (label_pl, value_pl) = side(line.pl)?;
            let (label_en, value_en) = side(line.en)?;
            Ok(Spec {
                label: LocalText {
                    pl: label_pl,
                    en: label_en,
                },
                value: LocalText {
                    pl: value_pl,
                    en: value_en,
                },
            })
        })
        .collect()
}

/// The texts a submitted form holds, or what is wrong with its fields.
fn texts_of(input: &BTreeMap<String, String>) -> Result<ShopTexts, BTreeMap<String, String>> {
    let pair = |key: &str| LocalText {
        pl: entered(input, &format!("{key}_pl")),
        en: entered(input, &format!("{key}_en")),
    };
    let mut errors = BTreeMap::new();
    let cap = controlplane::MAX_INPUT_VALUE_BYTES;
    let mut list = |key: &str| {
        let text = entered(input, key);
        if text.as_ref().is_some_and(|t| t.len() > cap) {
            errors.insert(key.to_string(), format!("must be at most {cap} bytes in all"));
            return None;
        }
        text
    };
    let (tags, specs) = (list("tags"), list("specs"));
    let mut texts = ShopTexts {
        names: pair("name"),
        tagline: pair("tagline"),
        description: pair("description"),
        care: pair("care"),
        badge: pair("badge"),
        ..ShopTexts::default()
    };
    match lines_of(tags) {
        Ok(tags) => texts.tags = tags,
        Err(e) => drop(errors.insert("tags".to_string(), e)),
    }
    match specs_of(specs) {
        // The form is drawn with spaces that need not have been typed, and has to be accepted back.
        Ok(specs) if spec_lines(&specs).len() > cap => {
            let problem = format!("must be at most {cap} bytes in all, with a space after each : and around each |");
            errors.insert("specs".to_string(), problem);
        }
        Ok(specs) => texts.specs = specs,
        Err(e) => drop(errors.insert("specs".to_string(), e)),
    }
    for (column, problem) in texts.problems() {
        errors.entry(column.to_string()).or_insert(problem);
    }
    if errors.is_empty() {
        Ok(texts)
    } else {
        Err(errors)
    }
}

/// Which members' texts do not show yet, and when they will.
fn held_note(product: &str, active: bool, from: Option<String>, members: i64) -> String {
    let until = match from {
        Some(from) if active => format!("until its sale starts on {from} UTC"),
        _ => "while it is switched off".to_string(),
    };
    let more = match members - 1 {
        ..=0 => String::new(),
        n => format!(" Texts of {n} more of its products are held back too."),
    };
    format!(
        "Product {product} has texts of its own, held back {until}; after that they show here, unless the family has \
         its own.{more}"
    )
}

fn family_item(item: Option<&str>) -> Result<&str, Error> {
    item.filter(|s| crate::catalog::is_uuid_text(s))
        .ok_or_else(|| Error::invalid("store: this action needs a family"))
}

impl StoreAdmin {
    pub(super) async fn families(&self, req: &PanelQuery) -> Result<PanelBody, Error> {
        let needle = search(req);
        let mut rows: Vec<FamilyRow> = sqlx::query_as(FAMILIES_SQL)
            .bind(needle.as_deref())
            .bind(req.cursor.as_deref())
            .bind(PAGE_SIZE as i64 + 1)
            .fetch_all(&self.svc.pool)
            .await
            .map_err(internal)?;
        let next_cursor = if rows.len() > PAGE_SIZE {
            rows.truncate(PAGE_SIZE);
            rows.last().map(|r| r.0.clone())
        } else {
            None
        };
        let total = if needle.is_some() {
            None
        } else {
            let n: i64 = sqlx::query_scalar(FAMILIES_TOTAL_SQL)
                .fetch_one(&self.svc.pool)
                .await
                .map_err(internal)?;
            Some(n.max(0) as u64)
        };
        let mut body = PanelBody::new(Primitive::DataTable(DataTable {
            columns: vec![
                column("family", "Family", CellKind::Text, Align::Left),
                column("ref", "Reference", CellKind::Mono, Align::Left),
                column("source", "Source", CellKind::Badge, Align::Left),
                column("variants", "Variants", CellKind::Number, Align::Right),
                column("shown", "Name in the shop", CellKind::Text, Align::Left),
                column("texts", "Shop texts", CellKind::Badge, Align::Left),
                column("edited", "Edited", CellKind::Time, Align::Left),
            ],
            rows: rows.into_iter().map(family_row).collect(),
            page: PageInfo {
                next_cursor,
                size: PAGE_SIZE as u32,
                total,
            },
            filters: Vec::new(),
            search_placeholder: Some("Name or reference".to_string()),
            selectable: false,
            list_columns_for: None,
            list_columns_at: 0,
            item_noun: Some(Noun::new("family", "families")),
        }));
        body.banner = Some(Banner {
            tone: Tone::Info,
            text: TEXTS_NOTE.to_string(),
        });
        Ok(body)
    }

    pub(super) async fn texts_form(&self, item: Option<&str>) -> Result<FormSpec, Error> {
        let row = sqlx::query(TEXTS_SQL)
            .bind(family_item(item)?)
            .fetch_one(&self.svc.pool)
            .await
            .map_err(internal)?;
        let get = || -> Result<_, sqlx::Error> {
            let grouped: bool = row.try_get("grouped")?;
            let name: Option<String> = row.try_get("family_name")?;
            let some = |column: &str| -> Result<Option<String>, sqlx::Error> {
                Ok(row.try_get::<Option<String>, _>(column)?.filter(|t| !t.is_empty()))
            };
            let feed = if grouped {
                FeedTexts {
                    names: FeedText {
                        plain: name.clone(),
                        ..FeedText::default()
                    },
                    description: FeedText {
                        plain: Some("each variant's own from the feed".to_string()),
                        ..FeedText::default()
                    },
                }
            } else {
                FeedTexts {
                    names: FeedText {
                        local: LocalText {
                            pl: some("title_pl")?,
                            en: some("title_en")?,
                        },
                        plain: name.clone(),
                    },
                    description: FeedText {
                        local: LocalText {
                            pl: some("description_pl")?,
                            en: some("description_en")?,
                        },
                        plain: some("description")?,
                    },
                }
            };
            let held = match row.try_get::<Option<String>, _>("held_for")? {
                None => None,
                Some(product) => Some(held_note(
                    &product,
                    row.try_get("held_active")?,
                    row.try_get("held_from")?,
                    row.try_get("held_members")?,
                )),
            };
            Ok((
                name,
                feed,
                row.try_get::<bool, _>("joined")?,
                row.try_get::<i64, _>("revision")?,
                row.try_get::<Option<String>, _>("written_for")?,
                held,
            ))
        };
        let (name, feed, joined, revision, written_for, held) = get().map_err(internal)?;
        let name = name.ok_or_else(|| Error::not_found("store: no such family"))?;
        if joined {
            return Err(Error::conflict(
                "store: the product has joined a family; reload the page and edit the family's texts",
            ));
        }
        let texts = shop_texts::from_row(&row, "name_pl", "name_en")?;
        let written_for = written_for.map(|product| {
            format!("Written for product {product} while it stood alone; saving keeps them for the family.")
        });
        let note = [written_for, held, Some(FORM_NOTE.to_string())];
        let spec = texts_form_spec(&texts, &feed);
        Ok(FormSpec {
            title: Some(format!("Shop texts: {name}")),
            revision: Some(revision.max(0) as u64),
            note: Some(note.into_iter().flatten().collect::<Vec<_>>().join(" ")),
            ..spec
        })
    }

    pub(super) async fn edit_texts(&self, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        let id = family_item(req.item.as_deref())?;
        let expected = req
            .expected_revision
            .ok_or_else(|| Error::invalid("store: the form carries no revision"))?;
        let texts = match texts_of(&req.input) {
            Ok(texts) => texts,
            Err(errors) => return Ok(InvokeOutcome::FieldErrors(errors)),
        };
        match self.svc.save_shop_texts(id, expected, &texts, &req.operator).await? {
            Saved::Saved if texts == ShopTexts::default() => Ok(done("Shop texts removed; the feed's texts show")),
            Saved::Saved => Ok(done("Shop texts saved")),
            Saved::Stale(current_revision) => Ok(InvokeOutcome::Conflict { current_revision }),
        }
    }
}

fn family_row(r: FamilyRow) -> Row {
    let (id, name, reference, source, shown_pl, shown_en, subject, written_for, by, at, variants, on_sale) = r;
    let mut names = [shown_pl, shown_en]
        .into_iter()
        .zip(["PL", "EN"])
        .filter_map(|(name, lang)| name.map(|n| format!("{lang} {n}")));
    let shown = match names.next() {
        Some(first) => Cell {
            more: names.map(|n| text(CellKind::Text, n)).collect(),
            ..text(CellKind::Text, first)
        },
        None => dash(),
    };
    let texts = match (&subject, written_for) {
        (None, _) => dash(),
        (Some(_), None) => toned(CellKind::Badge, "written", Some(Tone::Ok)),
        (Some(_), Some(product)) => toned(CellKind::Badge, format!("from {product}"), Some(Tone::Info)),
    };
    let edited = match (at, by) {
        (Some(at), Some(by)) => Cell {
            more: vec![text(CellKind::Text, by)],
            ..text(CellKind::Time, at)
        },
        _ => dash(),
    };
    let source_tone = (source != SOURCE_OWN).then_some(Tone::Info);
    Row {
        entity: None,
        cells: vec![
            Cell {
                more: vec![text(CellKind::Time, id.clone())],
                ..text(CellKind::Text, name)
            },
            text(CellKind::Mono, reference),
            toned(CellKind::Badge, source, source_tone),
            Cell {
                more: vec![text(CellKind::Time, format!("{} on sale", thousands(on_sale)))],
                ..text(CellKind::Number, thousands(variants))
            },
            shown,
            texts,
            edited,
        ],
        highlight: false,
        item: Some(id),
        actions: vec![EDIT_TEXTS.to_string()],
    }
}

#[cfg(test)]
#[path = "admin_families_tests.rs"]
mod tests;

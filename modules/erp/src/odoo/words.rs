use std::collections::{BTreeSet, HashMap};

use serde_json::{json, Value};
use storeapi::LocalText;

use super::{int, text, unexpected, Call, Row};
use crate::adapter::ErpError;

/// The error for an answer without a field that was asked for: unknown, not blank.
pub(super) fn missing(model: &str, key: &str) -> ErpError {
    unexpected(&format!("{model}.search_read ({key})"))
}

/// A field the answer has to hold, blank or not.
pub(super) fn known<'a>(row: &'a Row, key: &str, model: &str) -> Result<&'a Value, ErpError> {
    row.get(key).ok_or_else(|| missing(model, key))
}

/// A text field; `None` when it holds nothing a person can read.
pub(super) fn readable(row: &Row, key: &str, model: &str) -> Result<Option<String>, ErpError> {
    match known(row, key, model)? {
        Value::String(_) | Value::Bool(false) | Value::Null => {
            Ok(text(row, key).filter(|t| t.chars().any(|c| !c.is_control() && !c.is_whitespace())))
        }
        _ => Err(missing(model, key)),
    }
}

/// The active Odoo languages the shop reads, as Odoo's codes.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Languages {
    pub(super) pl: Option<String>,
    pub(super) en: Option<String>,
}

impl Languages {
    /// Of several variants of a language: the usual one, for English then the British one, then the
    /// first by code.
    pub(super) fn pick(active: &BTreeSet<String>) -> Languages {
        let pick = |language: &str, usual: &[&str]| {
            usual
                .iter()
                .find(|code| active.contains(**code))
                .map(|code| (*code).to_owned())
                .or_else(|| {
                    active
                        .iter()
                        .find(|code| code.split(['_', '@']).next() == Some(language))
                        .cloned()
                })
        };
        Languages {
            pl: pick("pl", &["pl_PL"]),
            en: pick("en", &["en_US", "en_GB"]),
        }
    }
}

/// One text of a record: `plain` for the store's fields of no stated language, Polish before English
/// before the untranslated one, and `local` per language, a text equal in both only as English.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Words {
    pub(super) plain: Option<String>,
    pub(super) local: LocalText,
}

impl Words {
    /// The text for a label, which has no plain field: one in neither language is sent as Polish.
    pub(super) fn label(&self) -> LocalText {
        if self.local.is_empty() {
            LocalText {
                pl: self.plain.clone(),
                en: None,
            }
        } else {
            self.local.clone()
        }
    }
}

/// A record read once per language; the fields that are not translated are in `row`.
pub(super) struct Translated {
    pub(super) row: Row,
    english: Option<Row>,
}

impl Translated {
    pub(super) fn words(&self, key: &str, model: &str, languages: &Languages) -> Result<Words, ErpError> {
        let first = readable(&self.row, key, model)?;
        let local = match &self.english {
            Some(row) => {
                let en = readable(row, key, model)?;
                LocalText {
                    pl: first.clone().filter(|pl| Some(pl) != en.as_ref()),
                    en,
                }
            }
            None if languages.pl.is_some() => LocalText {
                pl: first.clone(),
                en: None,
            },
            None if languages.en.is_some() => LocalText {
                pl: None,
                en: first.clone(),
            },
            None => LocalText::default(),
        };
        Ok(Words {
            plain: first.or_else(|| local.en.clone()),
            local,
        })
    }
}

impl Call<'_> {
    pub(super) async fn languages(&self) -> Result<Languages, ErpError> {
        const MODEL: &str = "res.lang";
        let found = self
            .search_read(MODEL, json!({"domain": [["active", "=", true]], "fields": ["code"]}))
            .await?;
        let active = found
            .iter()
            .map(|row| text(row, "code").ok_or_else(|| missing(MODEL, "code")))
            .collect::<Result<BTreeSet<_>, _>>()?;
        // Odoo always has an active language.
        if active.is_empty() {
            return Err(unexpected("res.lang.search_read"));
        }
        Ok(Languages::pick(&active))
    }

    /// The records `ids` names, archived ones included, in `lang`, else with the `en_US` text Odoo
    /// stores whatever its languages; an error when Odoo leaves one out.
    pub(super) async fn records(
        &self,
        model: &str,
        ids: &BTreeSet<i64>,
        fields: &[&str],
        lang: Option<&str>,
    ) -> Result<HashMap<i64, Row>, ErpError> {
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        let mut context = json!({"active_test": false, "display_default_code": false});
        if let Some(lang) = lang {
            context["lang"] = json!(lang);
        }
        let found = self
            .search_read(
                model,
                json!({"domain": [["id", "in", ids]], "fields": fields, "context": context}),
            )
            .await?;
        let found: HashMap<i64, Row> = found
            .into_iter()
            .filter_map(|row| Some((int(&row, "id")?, row)))
            .collect();
        match ids.iter().find(|id| !found.contains_key(id)) {
            Some(id) => Err(ErpError::Unavailable(format!(
                "odoo {model}.search_read: record {id} is not in the answer"
            ))),
            None => Ok(found),
        }
    }

    /// Records with `texts` in each language of the shop: one call per language.
    pub(super) async fn translated(
        &self,
        model: &str,
        ids: &BTreeSet<i64>,
        texts: &[&str],
        others: &[&str],
        languages: &Languages,
    ) -> Result<HashMap<i64, Translated>, ErpError> {
        let first = languages.pl.as_deref().or(languages.en.as_deref());
        let rows = self.records(model, ids, &[texts, others].concat(), first).await?;
        let mut english = match (&languages.pl, &languages.en) {
            (Some(_), Some(en)) => Some(self.records(model, ids, texts, Some(en)).await?),
            _ => None,
        };
        Ok(rows
            .into_iter()
            .map(|(id, row)| {
                let english = english.as_mut().and_then(|rows| rows.remove(&id));
                (id, Translated { row, english })
            })
            .collect())
    }
}

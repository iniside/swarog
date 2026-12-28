//! The Price lists page: the lists the feeders keep, and which company has which. A company is found by its
//! number only; its list is kept by its id. Names come from `companies`, whose silence leaves the ids shown.

use std::collections::HashMap;
use std::time::Duration;

use companiesapi::{CompanyDirectory, CompanyName, FoundCompany};

use super::*;
use crate::catalog::on_sale;
use crate::company_prices::{ListKey, COMPANIES_DEADLINE};

pub(super) const PRICE_LISTS_PAGE: &str = "price-lists";
pub(super) const LISTS: &str = "price-lists.lists";
pub(super) const ASSIGNED: &str = "price-lists.companies";
pub(super) const GIVE_LIST: &str = "give-price-list";
pub(super) const CHANGE_LIST: &str = "change-price-list";

pub(super) const FIELD_NUMBER: &str = "tax_number";
pub(super) const FIELD_LIST: &str = "price_list";
/// The choice that takes a company's list away.
pub(super) const NO_LIST: &str = "No list: public prices";

/// How many lists the page shows and the forms offer.
const SHOWN_LISTS: usize = 200;
/// How many companies one page shows; `companies` names at most 100 ids in a call.
const COMPANY_ROWS: usize = 50;
const _: () = assert!(COMPANY_ROWS <= companiesapi::MAX_COMPANY_IDS);

/// Short of a panel's deadline, so a page without names is still drawn.
const NAMES_DEADLINE: Duration = Duration::from_millis(1_000);

const NO_ANSWER: &str = "The companies service did not answer. Nothing was saved; try again.";
const NAMES_MISSING: &str = "The companies service did not answer, so companies are shown by their id.";
const SEARCH_MISSING: &str = "The companies service did not answer, so no company could be looked up by its NIP.";

/// The currencies a product can be bought in now.
const OFFERED_SQL: &str = concat!(
    "SELECT DISTINCT o.currency FROM store.offers o JOIN store.products p ON p.id = o.product_id WHERE ",
    on_sale!()
);

/// The lists of the last finished run of every feeder, or the one of a source and reference.
const LISTS_SQL: &str = "\
SELECT l.source, l.reference, l.name, l.currency, \
       (SELECT count(*) FROM store.price_list_rows r \
         WHERE r.source = l.source AND r.run = l.run AND r.list_reference = l.reference), \
       (SELECT count(*) FROM store.company_price_lists a \
         WHERE a.source = l.source AND a.list_reference = l.reference) \
  FROM store.price_feeds f JOIN store.price_lists l ON l.source = f.source AND l.run = f.finished_run \
 WHERE $2::text IS NULL OR (l.source = $2 AND l.reference = $3) \
 ORDER BY l.source, l.reference LIMIT $1";

const ASSIGNED_SQL: &str = "\
SELECT a.company_id, a.source, a.list_reference, a.updated_by, \
       to_char(a.updated_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') AS updated_at, l.name, l.currency \
  FROM store.company_price_lists a \
  LEFT JOIN store.price_feeds f ON f.source = a.source \
  LEFT JOIN store.price_lists l ON l.source = f.source AND l.run = f.finished_run AND l.reference = a.list_reference \
 WHERE a.source IS NOT NULL AND ($1::text IS NULL OR a.company_id > $1) \
   AND ($2::text IS NULL OR a.company_id = $2) \
 ORDER BY a.company_id LIMIT $3";

#[derive(sqlx::FromRow)]
struct AssignedRow {
    company_id: String,
    source: String,
    list_reference: String,
    updated_by: String,
    updated_at: String,
    name: Option<String>,
    currency: Option<String>,
}

struct FedList {
    key: ListKey,
    name: String,
    currency: String,
    rows: i64,
    companies: i64,
}

type ListRow = (String, String, String, String, i64, i64);

fn fed_list((source, reference, name, currency, rows, companies): ListRow) -> FedList {
    FedList {
        key: ListKey { source, reference },
        name,
        currency,
        rows,
        companies,
    }
}

impl FedList {
    /// What the forms offer and take back.
    fn choice(&self) -> String {
        let (name, currency) = (&self.name, &self.currency);
        format!("{name} ({currency}) · {}/{}", self.key.source, self.key.reference)
    }
}

/// Whether a list's prices count, by the currency rule of `company_rows_join`: a list prices only the offers in its
/// own currency.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Reach {
    Every,
    Some,
    None,
}

fn reach(currency: &str, offered: &[String]) -> Reach {
    let same = offered.iter().filter(|c| *c == currency).count();
    match (same, offered.len() - same) {
        (_, 0) => Reach::Every,
        (0, _) => Reach::None,
        _ => Reach::Some,
    }
}

/// What a saved list's message adds when its currency keeps it from some or all prices.
fn currency_note(currency: &str, offered: &[String]) -> String {
    match reach(currency, offered) {
        Reach::Every => String::new(),
        Reach::Some => format!(". Only offers in {currency} take its prices; the others stay public"),
        Reach::None => {
            format!(". Public prices count because of the currency: the list is in {currency} and no offer is")
        }
    }
}

/// How a list no finished run names is offered to the company that still has it.
fn unfed_choice(key: &ListKey) -> String {
    format!("Not fed now · {}/{}", key.source, key.reference)
}

pub(super) fn price_list_actions() -> [ActionDecl; 2] {
    [
        ActionDecl {
            when_empty: true,
            prepare: true,
            ..action(
                GIVE_LIST,
                ActionPoint::PanelTool(ASSIGNED.to_string()),
                "Give a list…",
                "plus",
                10,
                Then::Form(give_form(&[])),
            )
        },
        ActionDecl {
            prepare: true,
            ..action(
                CHANGE_LIST,
                ActionPoint::TableRow(ASSIGNED.to_string()),
                "Change or remove…",
                "edit",
                10,
                Then::Form(change_form("", 0, Vec::new(), NO_LIST.to_string())),
            )
        },
    ]
}

fn list_field(options: Vec<String>, default: Option<String>) -> Field {
    Field {
        kind: FieldKind::Enum(options),
        mono: false,
        default,
        ..string_field(FIELD_LIST, "Price list")
    }
}

fn give_form(lists: &[FedList]) -> FormSpec {
    let number = Field {
        help: Some("The company's NIP; spaces and dashes do not count.".to_string()),
        ..string_field(FIELD_NUMBER, "NIP")
    };
    let options: Vec<String> = lists.iter().map(FedList::choice).collect();
    let note = options
        .is_empty()
        .then(|| "No price list is fed yet, so there is none to give.".to_string());
    let options = if options.is_empty() {
        vec![NO_LIST.to_string()]
    } else {
        options
    };
    FormSpec {
        title: Some("Give a company a price list".to_string()),
        note,
        ..form(vec![number, list_field(options, None)], "Give the list")
    }
}

fn change_form(company: &str, revision: u64, options: Vec<String>, current: String) -> FormSpec {
    let options = std::iter::once(NO_LIST.to_string()).chain(options).collect();
    FormSpec {
        title: Some(format!("Price list of {company}")),
        revision: Some(revision),
        ..form(vec![list_field(options, Some(current))], "Save")
    }
}

fn refused(field: &str, message: impl Into<String>) -> InvokeOutcome {
    InvokeOutcome::FieldErrors(BTreeMap::from([(field.to_string(), message.into())]))
}

/// One question to `companies`; every error and a silence past `deadline` are no answer.
async fn answered<T>(deadline: Duration, asked: impl std::future::Future<Output = Result<T, Error>>) -> Option<T> {
    match tokio::time::timeout(deadline, asked).await {
        Ok(Ok(answer)) => Some(answer),
        Ok(Err(e)) => {
            tracing::warn!(error = %e.msg, status = ?e.status, "store: companies did not answer the admin");
            None
        }
        Err(_) => {
            tracing::warn!("store: companies did not answer the admin in time");
            None
        }
    }
}

impl StoreAdmin {
    fn directory(&self) -> Option<&std::sync::Arc<dyn CompanyDirectory>> {
        self.svc.companies.get()
    }

    /// `None` is no answer; `Some(None)` that no company has the number.
    async fn by_number(&self, number: &str, deadline: Duration) -> Option<Option<FoundCompany>> {
        let companies = self.directory()?;
        answered(deadline, companies.company_by_number(number.to_string())).await
    }

    async fn names(&self, ids: Vec<String>) -> Option<HashMap<String, CompanyName>> {
        if ids.is_empty() {
            return Some(HashMap::new());
        }
        let companies = self.directory()?;
        let names = answered(NAMES_DEADLINE, companies.company_names(ids)).await?;
        Some(names.into_iter().map(|c| (c.id.clone(), c)).collect())
    }

    /// The first [`SHOWN_LISTS`] lists, and whether there are more.
    async fn fed_lists(&self) -> Result<(Vec<FedList>, bool), Error> {
        let rows: Vec<ListRow> = sqlx::query_as(LISTS_SQL)
            .bind(SHOWN_LISTS as i64 + 1)
            .bind(None::<String>)
            .bind(None::<String>)
            .fetch_all(&self.svc.pool)
            .await
            .map_err(internal)?;
        let more = rows.len() > SHOWN_LISTS;
        Ok((rows.into_iter().take(SHOWN_LISTS).map(fed_list).collect(), more))
    }

    /// The first [`SHOWN_LISTS`] lists and, when a finished run names it, the company's own beyond them.
    async fn lists_for(&self, own: Option<&ListKey>) -> Result<Vec<FedList>, Error> {
        let mut lists = self.fed_lists().await?.0;
        if let Some(key) = own.filter(|key| lists.iter().all(|l| l.key != **key)) {
            let row: Option<ListRow> = sqlx::query_as(LISTS_SQL)
                .bind(1_i64)
                .bind(&key.source)
                .bind(&key.reference)
                .fetch_optional(&self.svc.pool)
                .await
                .map_err(internal)?;
            lists.extend(row.map(fed_list));
        }
        Ok(lists)
    }

    async fn offered_currencies(&self) -> Result<Vec<String>, Error> {
        sqlx::query_scalar(OFFERED_SQL)
            .fetch_all(&self.svc.pool)
            .await
            .map_err(internal)
    }

    pub(super) async fn price_lists(&self) -> Result<PanelBody, Error> {
        let (lists, more) = self.fed_lists().await?;
        let columns = vec![
            column("name", "Name", CellKind::Text, Align::Left),
            column("source", "Source", CellKind::Mono, Align::Left),
            column("reference", "Reference", CellKind::Mono, Align::Left),
            column("currency", "Currency", CellKind::Mono, Align::Left),
            column("rows", "Prices", CellKind::Number, Align::Right),
            column("companies", "Companies", CellKind::Number, Align::Right),
        ];
        let rows: Vec<Row> = lists
            .into_iter()
            .map(|l| Row {
                entity: None,
                cells: vec![
                    text(CellKind::Text, l.name),
                    text(CellKind::Mono, l.key.source),
                    text(CellKind::Mono, l.key.reference),
                    text(CellKind::Mono, l.currency),
                    text(CellKind::Number, thousands(l.rows)),
                    text(CellKind::Number, thousands(l.companies)),
                ],
                highlight: false,
                item: None,
                actions: Vec::new(),
            })
            .collect();
        let shown = rows.len() as u32;
        let mut body = PanelBody::new(Primitive::DataTable(price_table(
            columns,
            rows,
            shown,
            None,
            Noun::new("price list", "price lists"),
        )));
        if more {
            body.banner = Some(Banner {
                tone: Tone::Warn,
                text: format!("Only the first {SHOWN_LISTS} price lists are shown and offered."),
            });
        }
        Ok(body)
    }

    pub(super) async fn assigned_lists(&self, req: &PanelQuery) -> Result<PanelBody, Error> {
        // A search is a NIP: the one way to a company's row, as names are not kept here.
        let number = req.search.as_deref().map(str::trim).filter(|s| !s.is_empty());
        let only = match number {
            None => None,
            // An error, as the portal draws an empty table without its banner.
            Some(number) => match self.by_number(number, NAMES_DEADLINE).await {
                Some(found) => Some(found.map(|f| f.company.id).unwrap_or_default()),
                None => return Err(Error::unavailable(SEARCH_MISSING)),
            },
        };
        let mut rows: Vec<AssignedRow> = sqlx::query_as(ASSIGNED_SQL)
            .bind(req.cursor.as_deref())
            .bind(only)
            .bind(COMPANY_ROWS as i64 + 1)
            .fetch_all(&self.svc.pool)
            .await
            .map_err(internal)?;
        let more = rows.len() > COMPANY_ROWS;
        rows.truncate(COMPANY_ROWS);
        let next_cursor = rows.last().filter(|_| more).map(|r| r.company_id.clone());
        let names = self.names(rows.iter().map(|r| r.company_id.clone()).collect()).await;
        let missing = names.is_none().then_some(NAMES_MISSING);
        let names = names.unwrap_or_default();
        let offered = self.offered_currencies().await?;
        let columns = vec![
            column("company", "Company", CellKind::Text, Align::Left),
            column("tax_number", "NIP", CellKind::Mono, Align::Left),
            column("list", "Price list", CellKind::Text, Align::Left),
            column("state", "Prices", CellKind::Badge, Align::Left),
            column("changed", "Changed (UTC)", CellKind::Text, Align::Left),
        ];
        let rows: Vec<Row> = rows.into_iter().map(|r| assigned_row(r, &names, &offered)).collect();
        let table = price_table(
            columns,
            rows,
            COMPANY_ROWS as u32,
            next_cursor,
            Noun::new("company", "companies"),
        );
        let table = DataTable {
            search_placeholder: Some("NIP".to_string()),
            ..table
        };
        let mut body = PanelBody::new(Primitive::DataTable(table));
        body.banner = missing.map(|text| Banner {
            tone: Tone::Warn,
            text: text.to_string(),
        });
        Ok(body)
    }

    pub(super) async fn give_list_form(&self) -> Result<FormSpec, Error> {
        Ok(give_form(&self.fed_lists().await?.0))
    }

    pub(super) async fn change_list_form(&self, item: Option<&str>) -> Result<FormSpec, Error> {
        let company = company_item(item)?;
        let now = self
            .svc
            .assignment(company)
            .await?
            .ok_or_else(|| Error::not_found("store: this company was never given a price list"))?;
        let lists = self.lists_for(now.list.as_ref()).await?;
        let mut options: Vec<String> = lists.iter().map(FedList::choice).collect();
        let current = match &now.list {
            None => NO_LIST.to_string(),
            Some(key) => match lists.iter().find(|l| l.key == *key) {
                Some(list) => list.choice(),
                None => {
                    options.push(unfed_choice(key));
                    unfed_choice(key)
                }
            },
        };
        let named = self.names(vec![company.to_string()]).await;
        let name = named.and_then(|mut names| names.remove(company));
        let name = name.map_or_else(|| company.to_string(), |c| c.name);
        Ok(change_form(&name, now.revision.max(0) as u64, options, current))
    }

    pub(super) async fn give_list(&self, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        let number = req.input.get(FIELD_NUMBER).map_or("", |v| v.trim());
        if number.is_empty() {
            return Ok(refused(FIELD_NUMBER, "NIP is required"));
        }
        let chosen = req.input.get(FIELD_LIST).map(String::as_str);
        let lists = self.fed_lists().await?.0;
        let Some(list) = lists.iter().find(|l| Some(l.choice().as_str()) == chosen) else {
            return Ok(refused(FIELD_LIST, "Choose one of the price lists fed now"));
        };
        let Some(found) = self.by_number(number, COMPANIES_DEADLINE).await else {
            return Ok(refused(FIELD_NUMBER, NO_ANSWER));
        };
        let Some(found) = found else {
            return Ok(refused(FIELD_NUMBER, "No company has this NIP"));
        };
        let company = found.company;
        // Read before the save, so a read that fails is not told of a list that was given.
        let offered = self.offered_currencies().await?;
        if self.svc.give_price_list(&company.id, &list.key, &req.operator).await? {
            let off = if found.active {
                ""
            } else {
                ". The company is off, so nobody buys for it yet"
            };
            let currency = currency_note(&list.currency, &offered);
            return Ok(done(format!(
                "{} has the price list {} now{currency}{off}",
                company.name, list.name
            )));
        }
        let now = self.svc.assignment(&company.id).await?;
        let Some((key, by)) = now.and_then(|a| a.list.map(|key| (key, a.updated_by))) else {
            return Ok(refused(FIELD_NUMBER, "Its list changed just now; try again"));
        };
        if key == list.key {
            return Ok(InvokeOutcome::NoOp {
                message: format!("{} already has the price list {}", company.name, list.name),
            });
        }
        let has = self
            .lists_for(Some(&key))
            .await?
            .iter()
            .find(|l| l.key == key)
            .map_or_else(|| unfed_choice(&key), |l| l.name.clone());
        Ok(refused(
            FIELD_NUMBER,
            format!(
                "{} already has the price list {has}, given by {by}. Change or remove it on its row.",
                company.name
            ),
        ))
    }

    pub(super) async fn change_list(&self, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        let company = company_item(req.item.as_deref())?;
        let expected = req
            .expected_revision
            .and_then(|r| i64::try_from(r).ok())
            .ok_or_else(|| Error::invalid("store: the form carries no revision"))?;
        let now = self
            .svc
            .assignment(company)
            .await?
            .ok_or_else(|| Error::not_found("store: this company was never given a price list"))?;
        let stale = |revision: i64| InvokeOutcome::Conflict {
            current_revision: revision.max(0) as u64,
        };
        if now.revision != expected {
            return Ok(stale(now.revision));
        }
        let chosen = req.input.get(FIELD_LIST).map(String::as_str).unwrap_or_default();
        let lists = self.lists_for(now.list.as_ref()).await?;
        let (list, message) = if chosen == NO_LIST {
            (None, "The price list is removed: public prices count".to_string())
        } else if let Some(list) = lists.iter().find(|l| l.choice() == chosen) {
            let currency = currency_note(&list.currency, &self.offered_currencies().await?);
            let message = format!("The price list is {} now{currency}", list.name);
            (Some(list.key.clone()), message)
        } else if now.list.as_ref().is_some_and(|key| unfed_choice(key) == chosen) {
            (now.list.clone(), String::new())
        } else {
            return Ok(refused(FIELD_LIST, "Choose one of the price lists fed now"));
        };
        if list == now.list {
            return Ok(InvokeOutcome::NoOp {
                message: "Nothing changed".to_string(),
            });
        }
        let changed = self
            .svc
            .change_price_list(company, expected, list.as_ref(), &req.operator)
            .await?;
        if !changed {
            let at = self.svc.assignment(company).await?.map_or(0, |a| a.revision);
            return Ok(stale(at));
        }
        Ok(done(message))
    }
}

fn company_item(item: Option<&str>) -> Result<&str, Error> {
    item.filter(|id| crate::catalog::is_uuid_text(id))
        .ok_or_else(|| Error::invalid("store: this action needs a company"))
}

fn assigned_row(row: AssignedRow, names: &HashMap<String, CompanyName>, offered: &[String]) -> Row {
    let company = names.get(&row.company_id);
    let name = company.map_or_else(|| row.company_id.clone(), |c| c.name.clone());
    let number = company.map_or_else(dash, |c| text(CellKind::Mono, c.tax_number.clone()));
    let (list, state) = match row.name {
        Some(list) => {
            let currency = row.currency.unwrap_or_default();
            let (state, tone) = match reach(&currency, offered) {
                Reach::Every => ("from the list".to_string(), Tone::Ok),
                Reach::Some => (format!("from the list in {currency} only"), Tone::Warn),
                Reach::None => (format!("public: list is in {currency}"), Tone::Warn),
            };
            (
                format!("{list} ({currency})"),
                toned(CellKind::Badge, state, Some(tone)),
            )
        }
        None => (
            format!("{}/{}", row.source, row.list_reference),
            toned(CellKind::Badge, "public: list not fed", Some(Tone::Warn)),
        ),
    };
    Row {
        entity: None,
        cells: vec![
            text(CellKind::Text, name),
            number,
            text(CellKind::Text, list),
            state,
            text(CellKind::Text, format!("{} by {}", row.updated_at, row.updated_by)),
        ],
        highlight: false,
        item: Some(row.company_id),
        actions: vec![CHANGE_LIST.to_string()],
    }
}

fn price_table(columns: Vec<Column>, rows: Vec<Row>, size: u32, next_cursor: Option<String>, noun: Noun) -> DataTable {
    DataTable {
        columns,
        rows,
        page: PageInfo {
            next_cursor,
            size,
            total: None,
        },
        filters: Vec::new(),
        search_placeholder: None,
        selectable: false,
        list_columns_for: None,
        list_columns_at: 0,
        item_noun: Some(noun),
    }
}

#[cfg(test)]
#[path = "admin_price_lists_tests.rs"]
mod tests;

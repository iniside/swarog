//! The ERP page's controls over the fake ERP's price lists for companies.

use storeapi::{PriceListDecl, PriceRowDecl};

use super::fake_controls::required;
use super::*;
use crate::prices::{list_fault, row_fault};

const ROWS_HELP: &str = "One per line: product reference, least quantity, gross price of a piece in minor units. \
                         KOVAN-PAN-CARBON-24 5 34900 is 349.00 a piece from 5 pieces.";

pub(super) fn price_actions() -> Vec<ActionDecl> {
    let panel = || ActionPoint::TableRow(FAKE_PRICE_LISTS.to_string());
    vec![
        ActionDecl {
            emphasis: Emphasis::Primary,
            when_empty: true,
            ..action(
                ADD_PRICE_LIST,
                ActionPoint::PanelTool(FAKE_PRICE_LISTS.to_string()),
                "Add price list",
                "plus",
                10,
                Then::Form(form(list_fields(None), "Add price list", "Add price list")),
            )
        },
        ActionDecl {
            prepare: true,
            ..action(
                EDIT_PRICE_LIST,
                panel(),
                "Edit price list…",
                "edit",
                10,
                Then::Form(form(Vec::new(), "Save", "Edit price list")),
            )
        },
        ActionDecl {
            danger: true,
            prepare: true,
            ..action(
                REMOVE_PRICE_LIST,
                panel(),
                "Remove price list…",
                "ban",
                20,
                Then::Confirm(remove_list_confirm("this price list")),
            )
        },
    ]
}

pub(super) fn list_fields(current: Option<&PriceListDecl>) -> Vec<Field> {
    let mut fields = Vec::new();
    if current.is_none() {
        fields.push(Field {
            mono: true,
            ..field(FIELD_REFERENCE, "Reference", FieldKind::String)
        });
    }
    fields.extend([
        Field {
            default: current.map(|l| l.name.clone()),
            ..field(FIELD_NAME, "Name", FieldKind::String)
        },
        Field {
            mono: true,
            default: Some(current.map_or_else(|| "PLN".to_string(), |l| l.currency.clone())),
            ..field(FIELD_CURRENCY, "Currency", FieldKind::String)
        },
        Field {
            required: false,
            mono: true,
            help: Some(ROWS_HELP.to_string()),
            default: current.map(|l| {
                l.rows
                    .iter()
                    .map(|r| format!("{} {} {}", r.external_ref, r.least_quantity, r.price))
                    .collect::<Vec<_>>()
                    .join("\n")
            }),
            ..field(FIELD_ROWS, "Prices", FieldKind::Text)
        },
    ]);
    fields
}

pub(super) fn remove_list_confirm(reference: &str) -> ConfirmSpec {
    ConfirmSpec {
        body: "The next sync takes it out of the store; its companies then pay the public prices.".to_string(),
        ..remove_confirm(reference)
    }
}

/// The product reference may hold spaces, so the numbers are read from the end of the line.
fn price_row(line: &str) -> Result<PriceRowDecl, String> {
    let parts = line
        .rsplit_once(char::is_whitespace)
        .and_then(|(rest, price)| Some((rest.trim_end().rsplit_once(char::is_whitespace)?, price)));
    let Some(((external_ref, least_quantity), price)) = parts else {
        return Err("needs a product reference, a least quantity and a price".into());
    };
    let (Ok(least_quantity), Ok(price)) = (least_quantity.parse(), price.parse()) else {
        return Err("the least quantity and the price must be whole numbers".into());
    };
    let row = PriceRowDecl {
        external_ref: external_ref.trim_end().to_string(),
        least_quantity,
        price,
    };
    match row_fault(&row) {
        Some(why) => Err(why),
        None => Ok(row),
    }
}

fn price_rows(text: &str) -> Result<Vec<PriceRowDecl>, String> {
    text.lines()
        .enumerate()
        .map(|(n, line)| (n + 1, line.trim()))
        .filter(|(_, line)| !line.is_empty())
        .map(|(n, line)| price_row(line).map_err(|why| format!("Line {n}: {why}")))
        .collect()
}

fn list_input(reference: String, input: &BTreeMap<String, String>) -> Result<PriceListDecl, BTreeMap<String, String>> {
    let mut errors = BTreeMap::new();
    let name = required(input, FIELD_NAME, "name", &mut errors);
    let currency = required(input, FIELD_CURRENCY, "currency", &mut errors);
    let rows = price_rows(input.get(FIELD_ROWS).map_or("", String::as_str)).unwrap_or_else(|why| {
        errors.insert(FIELD_ROWS.to_string(), why);
        Vec::new()
    });
    if !currency.is_empty() {
        if let Some(why) = currency_fault(&currency) {
            errors.insert(FIELD_CURRENCY.to_string(), why);
        }
    }
    if !errors.is_empty() {
        return Err(errors);
    }
    Ok(PriceListDecl {
        reference,
        name,
        currency,
        rows,
    })
}

impl ErpAdmin {
    pub(super) async fn fake_price_lists(&self) -> Result<PanelBody, Error> {
        if let Some(body) = self.fake_banner()? {
            return Ok(body);
        }
        let lists = self.fake.held_price_lists(None).await.map_err(erp_error)?;
        let rows = lists
            .into_iter()
            .map(|l| {
                row(
                    vec![
                        text(CellKind::Mono, l.reference.clone()),
                        text(CellKind::Text, l.name),
                        text(CellKind::Mono, l.currency),
                        text(CellKind::Number, l.rows.len().to_string()),
                    ],
                    Some(l.reference),
                    vec![EDIT_PRICE_LIST.to_string(), REMOVE_PRICE_LIST.to_string()],
                )
            })
            .collect();
        Ok(table(
            vec![
                column("reference", "Reference", CellKind::Mono, Align::Left),
                column("name", "Name", CellKind::Text, Align::Left),
                column("currency", "Currency", CellKind::Mono, Align::Left),
                column("prices", "Prices", CellKind::Number, Align::Right),
            ],
            rows,
            Noun::new("price list", "price lists"),
        ))
    }

    pub(super) async fn fake_price_list(&self, reference: &str) -> Result<PriceListDecl, Error> {
        let held = self.fake.held_price_lists(Some(reference)).await.map_err(erp_error)?;
        held.into_iter().next().ok_or_else(|| no_list(reference))
    }

    pub(super) async fn add_price_list(&self, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        let reference = req.input.get(FIELD_REFERENCE).map(|s| s.trim()).unwrap_or("");
        let list = match list_input(reference.to_string(), &req.input) {
            Ok(list) => list,
            Err(errors) => return Ok(InvokeOutcome::FieldErrors(errors)),
        };
        if let Some(why) = list_fault(reference, &list.currency) {
            return Ok(field_error(FIELD_REFERENCE, &why));
        }
        if self.fake.add_price_lists(&[list]).await.map_err(erp_error)? == 0 {
            return Ok(field_error(FIELD_REFERENCE, "The fake ERP already has this price list"));
        }
        Ok(done(format!(
            "Price list {reference} added to the fake ERP; the next sync applies it"
        )))
    }

    pub(super) async fn edit_price_list(&self, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        let reference = item(req.item.as_deref())?;
        let list = match list_input(reference.to_string(), &req.input) {
            Ok(list) => list,
            Err(errors) => return Ok(InvokeOutcome::FieldErrors(errors)),
        };
        if !self.fake.save_price_list(&list).await.map_err(erp_error)? {
            return Err(no_list(reference));
        }
        Ok(done(format!(
            "Price list {reference} saved in the fake ERP; the next sync applies it"
        )))
    }

    pub(super) async fn remove_price_list(&self, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        let reference = item(req.item.as_deref())?;
        if !self.fake.remove_price_list(reference).await.map_err(erp_error)? {
            return Err(no_list(reference));
        }
        Ok(done(format!("Price list {reference} removed from the fake ERP")))
    }
}

fn no_list(reference: &str) -> Error {
    Error::not_found(format!("erp: no fake price list {reference}"))
}

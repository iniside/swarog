//! The ERP page's controls over the fake ERP's tables.

use super::*;

const FAKE_PRODUCTS_SQL: &str = "\
SELECT external_ref, title, description, price, currency, active, level \
  FROM erp.fake_products ORDER BY external_ref LIMIT $1";

const FAKE_PRODUCT_SQL: &str = "\
SELECT external_ref, title, description, price, currency, active, level \
  FROM erp.fake_products WHERE external_ref = $1";

const FAKE_ORDERS_SQL: &str = "\
SELECT o.id, o.reference, o.customer, c.name || ' (' || c.tax_number || ')', o.state, o.picking_done, o.tracking \
  FROM erp.fake_sales_orders o LEFT JOIN erp.fake_sales_order_companies c ON c.sales_order_id = o.id \
 ORDER BY o.created_at DESC LIMIT $1";

type ProductRow = (String, String, String, i64, String, bool, i64);
type SalesOrderRow = (String, String, String, Option<String>, String, bool, String);

pub(super) fn fake_actions() -> Vec<ActionDecl> {
    vec![
        ActionDecl {
            emphasis: Emphasis::Primary,
            when_empty: true,
            ..action(
                ADD_PRODUCT,
                ActionPoint::PanelTool(FAKE_PRODUCTS.to_string()),
                "Add product",
                "plus",
                10,
                Then::Form(form(product_fields(None), "Add product", "Add product")),
            )
        },
        ActionDecl {
            when_empty: true,
            ..action(
                LOAD_DEMO,
                ActionPoint::PanelTool(FAKE_PRODUCTS.to_string()),
                "Load demo catalogue",
                "box",
                15,
                Then::Invoke,
            )
        },
        ActionDecl {
            prepare: true,
            ..action(
                EDIT_PRODUCT,
                ActionPoint::TableRow(FAKE_PRODUCTS.to_string()),
                "Edit product…",
                "edit",
                10,
                Then::Form(form(Vec::new(), "Save", "Edit product")),
            )
        },
        action(
            SET_LEVEL,
            ActionPoint::TableRow(FAKE_PRODUCTS.to_string()),
            "Set stock level…",
            "box",
            20,
            Then::Form(level_form()),
        ),
        ActionDecl {
            danger: true,
            prepare: true,
            ..action(
                REMOVE_PRODUCT,
                ActionPoint::TableRow(FAKE_PRODUCTS.to_string()),
                "Remove product…",
                "ban",
                30,
                Then::Confirm(remove_confirm("this product")),
            )
        },
        action(
            COMPLETE_PICKING,
            ActionPoint::TableRow(FAKE_ORDERS.to_string()),
            "Complete picking",
            "check",
            10,
            Then::Form(picking_form()),
        ),
    ]
}

pub(super) fn product_fields(current: Option<&ErpProduct>) -> Vec<Field> {
    let default = |v: String| current.map(|_| v);
    let mut fields = Vec::new();
    if current.is_none() {
        fields.push(Field {
            mono: true,
            ..field(FIELD_REFERENCE, "Reference", FieldKind::String)
        });
    }
    fields.extend([
        Field {
            default: default(current.map(|p| p.title.clone()).unwrap_or_default()),
            ..field(FIELD_TITLE, "Title", FieldKind::String)
        },
        Field {
            required: false,
            default: default(current.map(|p| p.description.clone()).unwrap_or_default()),
            ..field(FIELD_DESCRIPTION, "Description", FieldKind::Text)
        },
        Field {
            help: Some("In minor units: 4999 is 49.99.".to_string()),
            default: default(current.and_then(|p| p.price).unwrap_or(0).to_string()),
            ..field(FIELD_PRICE, "Price", FieldKind::Int)
        },
        Field {
            mono: true,
            default: Some(current.map_or_else(|| "PLN".to_string(), |p| p.currency.clone())),
            ..field(FIELD_CURRENCY, "Currency", FieldKind::String)
        },
        Field {
            required: false,
            default: Some(current.is_none_or(|p| p.active).to_string()),
            ..field(FIELD_ACTIVE, "Active", FieldKind::Bool)
        },
        Field {
            default: Some(current.map_or(0, |p| p.level).to_string()),
            ..field(FIELD_LEVEL, "Stock level", FieldKind::Int)
        },
    ]);
    fields
}

fn level_form() -> FormSpec {
    form(
        vec![field(FIELD_LEVEL, "Stock level", FieldKind::Int)],
        "Set level",
        "Set stock level",
    )
}

fn picking_form() -> FormSpec {
    form(
        vec![Field {
            mono: true,
            help: Some("The next sync reports the picking shipped with this tracking number.".to_string()),
            ..field(FIELD_TRACKING, "Tracking number", FieldKind::String)
        }],
        "Complete picking",
        "Complete picking",
    )
}

pub(super) fn remove_confirm(reference: &str) -> ConfirmSpec {
    ConfirmSpec {
        title: format!("Remove {reference} from the fake ERP?"),
        body: "The next sync finds it gone and retires it in the store.".to_string(),
        tone: ConfirmTone::Danger,
        impact: vec![("Reference".to_string(), text(CellKind::Mono, reference))],
        reason: ReasonReq::None,
        reason_hint: None,
        type_to_confirm: None,
        confirm_label: "Remove".to_string(),
    }
}

fn product(r: ProductRow) -> ErpProduct {
    let (external_ref, title, description, price, currency, active, level) = r;
    ErpProduct {
        id: external_ref.clone(),
        external_ref,
        title,
        description,
        price: Some(price),
        currency,
        active,
        level,
        details: ErpDetails::default(),
    }
}

fn int(input: &BTreeMap<String, String>, key: &str, label: &str, errors: &mut BTreeMap<String, String>) -> i64 {
    match input.get(key).map(|s| s.trim()).unwrap_or("").parse::<i64>() {
        Ok(n) if n >= 0 => n,
        _ => {
            errors.insert(key.to_string(), format!("{label} must be a whole number, 0 or more"));
            0
        }
    }
}

pub(super) fn required(
    input: &BTreeMap<String, String>,
    key: &str,
    label: &str,
    errors: &mut BTreeMap<String, String>,
) -> String {
    let value = input.get(key).map(|s| s.trim()).unwrap_or("");
    if value.is_empty() {
        errors.insert(key.to_string(), format!("Enter the {label}"));
    }
    value.to_string()
}

fn product_input(reference: String, input: &BTreeMap<String, String>) -> Result<ErpProduct, BTreeMap<String, String>> {
    let mut errors = BTreeMap::new();
    let title = required(input, FIELD_TITLE, "title", &mut errors);
    let currency = required(input, FIELD_CURRENCY, "currency", &mut errors);
    let price = int(input, FIELD_PRICE, "The price", &mut errors);
    let level = int(input, FIELD_LEVEL, "The stock level", &mut errors);
    let active = match input.get(FIELD_ACTIVE).map(|s| s.trim()) {
        None | Some("" | "true") => true,
        Some("false") => false,
        Some(_) => {
            errors.insert(FIELD_ACTIVE.to_string(), "Active is true or false".to_string());
            true
        }
    };
    if !errors.is_empty() {
        return Err(errors);
    }
    Ok(ErpProduct {
        id: reference.clone(),
        external_ref: reference,
        title,
        description: input
            .get(FIELD_DESCRIPTION)
            .map(|s| s.trim().to_string())
            .unwrap_or_default(),
        price: Some(price),
        currency,
        active,
        level,
        details: ErpDetails::default(),
    })
}

impl ErpAdmin {
    pub(super) fn fake_banner(&self) -> Result<Option<PanelBody>, Error> {
        Ok(match self.setup()?.kind {
            ProviderKind::Fake => None,
            ProviderKind::Odoo => Some(empty("No fake ERP", FAKE_ONLY)),
        })
    }

    pub(super) async fn fake_products(&self) -> Result<PanelBody, Error> {
        if let Some(body) = self.fake_banner()? {
            return Ok(body);
        }
        let rows: Vec<ProductRow> = sqlx::query_as(FAKE_PRODUCTS_SQL)
            .bind(LIST_CAP)
            .fetch_all(&self.svc.pool)
            .await
            .map_err(internal)?;
        let rows = rows
            .into_iter()
            .map(product)
            .map(|p| {
                row(
                    vec![
                        text(CellKind::Mono, p.external_ref.clone()),
                        text(CellKind::Text, p.title.clone()),
                        text(
                            CellKind::Text,
                            p.price.map_or_else(String::new, |price| money(price, &p.currency)),
                        ),
                        if p.active {
                            toned(CellKind::Badge, "active", Some(Tone::Ok))
                        } else {
                            toned(CellKind::Badge, "inactive", Some(Tone::Warn))
                        },
                        text(CellKind::Number, p.level.to_string()),
                    ],
                    Some(p.external_ref),
                    vec![
                        EDIT_PRODUCT.to_string(),
                        SET_LEVEL.to_string(),
                        REMOVE_PRODUCT.to_string(),
                    ],
                )
            })
            .collect();
        Ok(table(
            vec![
                column("reference", "Reference", CellKind::Mono, Align::Left),
                column("title", "Title", CellKind::Text, Align::Left),
                column("price", "Price", CellKind::Text, Align::Right),
                column("active", "Active", CellKind::Badge, Align::Left),
                column("level", "Stock level", CellKind::Number, Align::Right),
            ],
            rows,
            Noun::new("product", "products"),
        ))
    }

    pub(super) async fn fake_orders(&self) -> Result<PanelBody, Error> {
        if let Some(body) = self.fake_banner()? {
            return Ok(body);
        }
        let rows: Vec<SalesOrderRow> = sqlx::query_as(FAKE_ORDERS_SQL)
            .bind(LIST_CAP)
            .fetch_all(&self.svc.pool)
            .await
            .map_err(internal)?;
        let rows = rows
            .into_iter()
            .map(|(id, reference, customer, company, state, picking_done, tracking)| {
                let open = state == "sale" && !picking_done;
                let tone = match state.as_str() {
                    "sale" => Some(Tone::Ok),
                    "cancel" => Some(Tone::Err),
                    _ => None,
                };
                row(
                    vec![
                        text(CellKind::Mono, id),
                        text(CellKind::Mono, reference.clone()),
                        text(CellKind::Mono, customer),
                        opt(CellKind::Text, company),
                        toned(CellKind::Badge, state, tone),
                        if picking_done {
                            toned(CellKind::Badge, "done", Some(Tone::Ok))
                        } else {
                            toned(CellKind::Badge, "open", None)
                        },
                        opt(CellKind::Mono, Some(tracking)),
                    ],
                    Some(reference),
                    if open {
                        vec![COMPLETE_PICKING.to_string()]
                    } else {
                        Vec::new()
                    },
                )
            })
            .collect();
        Ok(table(
            vec![
                column("id", "Sales order", CellKind::Mono, Align::Left),
                column("reference", "Reference", CellKind::Mono, Align::Left),
                column("customer", "Customer", CellKind::Mono, Align::Left),
                column("company", "Company", CellKind::Text, Align::Left),
                column("state", "State", CellKind::Badge, Align::Left),
                column("picking", "Picking", CellKind::Badge, Align::Left),
                column("tracking", "Tracking", CellKind::Mono, Align::Left),
            ],
            rows,
            Noun::new("sales order", "sales orders"),
        ))
    }

    pub(super) async fn fake_product(&self, reference: &str) -> Result<ErpProduct, Error> {
        let r: Option<ProductRow> = sqlx::query_as(FAKE_PRODUCT_SQL)
            .bind(reference)
            .fetch_optional(&self.svc.pool)
            .await
            .map_err(internal)?;
        r.map(product)
            .ok_or_else(|| Error::not_found(format!("erp: no fake product {reference}")))
    }

    /// Marks the sync due and returns; the sync worker's next tick runs the pass under the sync
    /// lease. A pass outlives the portal's invoke deadline, so the request never owns one.
    pub(super) async fn add_product(&self, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        let reference = req.input.get(FIELD_REFERENCE).map(|s| s.trim()).unwrap_or("");
        if reference.is_empty() {
            return Ok(field_error(FIELD_REFERENCE, "Enter the reference"));
        }
        if self.fake_product(reference).await.is_ok() {
            return Ok(field_error(FIELD_REFERENCE, "The fake ERP already has this reference"));
        }
        let p = match product_input(reference.to_string(), &req.input) {
            Ok(p) => p,
            Err(errors) => return Ok(InvokeOutcome::FieldErrors(errors)),
        };
        self.fake.put_product(&p).await.map_err(erp_error)?;
        Ok(done(format!(
            "{reference} added to the fake ERP; the next sync applies it"
        )))
    }

    pub(super) async fn edit_product(&self, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        let reference = item(req.item.as_deref())?;
        self.fake_product(reference).await?;
        let p = match product_input(reference.to_string(), &req.input) {
            Ok(p) => p,
            Err(errors) => return Ok(InvokeOutcome::FieldErrors(errors)),
        };
        self.fake.put_product(&p).await.map_err(erp_error)?;
        Ok(done(format!(
            "{reference} saved in the fake ERP; the next sync applies it"
        )))
    }

    pub(super) async fn set_level(&self, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        let reference = item(req.item.as_deref())?;
        let mut errors = BTreeMap::new();
        let level = int(&req.input, FIELD_LEVEL, "The stock level", &mut errors);
        if !errors.is_empty() {
            return Ok(InvokeOutcome::FieldErrors(errors));
        }
        if !self.fake.set_level(reference, level).await.map_err(erp_error)? {
            return Err(Error::not_found(format!("erp: no fake product {reference}")));
        }
        Ok(done(format!(
            "{reference} stock level set to {level}; the next sync applies it"
        )))
    }

    pub(super) async fn remove_product(&self, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        let reference = item(req.item.as_deref())?;
        self.fake_product(reference).await?;
        self.fake.remove_product(reference).await.map_err(erp_error)?;
        Ok(done(format!("{reference} removed from the fake ERP")))
    }

    pub(super) async fn complete_picking(&self, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        let reference = item(req.item.as_deref())?;
        let tracking = req.input.get(FIELD_TRACKING).map(|s| s.trim()).unwrap_or("");
        if tracking.is_empty() {
            return Ok(field_error(FIELD_TRACKING, "Enter the tracking number"));
        }
        if !self
            .fake
            .complete_picking(reference, tracking)
            .await
            .map_err(erp_error)?
        {
            return Err(Error::conflict(format!(
                "erp: the fake ERP has no confirmed sales order {reference}"
            )));
        }
        Ok(done(format!(
            "Picking of {reference} done; the next sync reports it shipped"
        )))
    }

    pub(super) async fn load_demo(&self) -> Result<InvokeOutcome, Error> {
        let added = self.fake.load(&self.demo).await.map_err(erp_error)?;
        // A catalogue loaded before it had media gets them here.
        let pictured = self.fake.load_media(&self.demo_media).await.map_err(erp_error)?;
        let priced = self
            .fake
            .add_price_lists(&self.demo_price_lists)
            .await
            .map_err(erp_error)?;
        let parts: Vec<String> = [
            (added, "products"),
            (if added == 0 { pictured } else { 0 }, "products given media"),
            (priced, "price lists"),
        ]
        .into_iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, what)| format!("{n} {what}"))
        .collect();
        Ok(done(if parts.is_empty() {
            "The demo catalogue is already in the fake ERP".to_string()
        } else {
            format!(
                "Demo catalogue: {} added to the fake ERP; the next sync applies them",
                parts.join(", ")
            )
        }))
    }
}

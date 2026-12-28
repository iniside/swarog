//! The Companies page of the admin's Shop section and the page of one company: the operator makes and changes
//! companies and, in `admin_people`, their people.

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use companiesapi::{Company, CompanyAddress};
use controlplane::{
    ActionDecl, ActionPoint, Align, Cell, CellKind, Column, ConfirmSpec, ConfirmTone, ContributionDecl, DataTable,
    Emphasis, EntityHeader, EntityKindDecl, EntityRef, Field, FieldKind, FormSpec, InvokeCall, InvokeOutcome, Layout,
    Link, Manifest, NavEntry, NavSection, Noun, PageDecl, PageInfo, PanelBody, PanelQuery, Point, PrepareCall,
    Primitive, PropertyList, Provider, ReasonReq, Role, Row, SearchHit, SearchQuery, Then, Tone,
    DEFAULT_PANEL_DEADLINE_MS,
};
use opsapi::{Error, Status};

use crate::operator::{check, CompanyDraft, CompanyRecord, PAGE_ROWS, TAX_NUMBER_TAKEN};
use crate::service::{uuid_key, Service};

pub(crate) const MODULE: &str = "companies";
const PAGE: &str = "companies";
pub(crate) const COMPANY_KIND: &str = "company";
const USER_KIND: &str = "user";

#[path = "admin_people.rs"]
mod people;

use people::{ADD_PERSON, CHANGE_PERSON, REMOVE_PERSON};
const TAB: &str = "company";

pub(crate) const LIST: &str = "companies.list";
pub(crate) const HEADER: &str = "company.header";
pub(crate) const DETAILS: &str = "company.details";
pub(crate) const PEOPLE: &str = "company.people";

pub(crate) const CREATE: &str = "company.create";
pub(crate) const EDIT: &str = "company.edit";

pub(crate) const FIELD_NAME: &str = "name";
pub(crate) const FIELD_TAX_NUMBER: &str = "tax_number";
pub(crate) const FIELD_LINE1: &str = "line1";
pub(crate) const FIELD_LINE2: &str = "line2";
pub(crate) const FIELD_POSTAL_CODE: &str = "postal_code";
pub(crate) const FIELD_CITY: &str = "city";
pub(crate) const FIELD_COUNTRY: &str = "country";
pub(crate) const FIELD_ACTIVE: &str = "active";
pub(crate) const FIELD_USER: &str = "user";

/// What the operator must know before the first company: an older `store` or `erp` takes its order as a private one.
pub(crate) const UPGRADE_NOTE: &str = "Make the first company only when every companies, store, erp, admin and \
                                       gateway process and the shop's page run the version with company prices.";

pub(crate) struct CompaniesAdmin {
    svc: Arc<Service>,
}

impl CompaniesAdmin {
    pub(crate) fn new(svc: Arc<Service>) -> CompaniesAdmin {
        CompaniesAdmin { svc }
    }

    async fn list(&self, req: &PanelQuery) -> Result<PanelBody, Error> {
        let search = req.search.as_deref().unwrap_or_default();
        let (records, more) = self.svc.companies(search, req.cursor.as_deref()).await?;
        let next_cursor = records.last().filter(|_| more).map(|r| r.found.company.id.clone());
        let columns = vec![
            column("name", "Name", CellKind::Text, Align::Left),
            column("tax_number", "NIP", CellKind::Mono, Align::Left),
            column("city", "City", CellKind::Text, Align::Left),
            column("people", "People", CellKind::Number, Align::Right),
            column("managers", "Managers", CellKind::Number, Align::Right),
            column("state", "State", CellKind::Badge, Align::Left),
        ];
        let rows = records.into_iter().map(company_row).collect();
        let mut table = table(columns, rows, next_cursor, Noun::new("company", "companies"));
        table.search_placeholder = Some("Name or NIP".to_string());
        Ok(PanelBody::new(Primitive::DataTable(table)))
    }

    /// The company of the page of one; `NotFound` when there is none.
    async fn shown(&self, entity: Option<&EntityRef>) -> Result<CompanyRecord, Error> {
        let id = company_of(entity)?;
        self.svc.company(id).await?.ok_or_else(no_company)
    }

    async fn header(&self, req: &PanelQuery) -> Result<PanelBody, Error> {
        let record = self.shown(req.entity.as_ref()).await?;
        let company = record.found.company;
        Ok(PanelBody::new(Primitive::EntityHeader(EntityHeader {
            title: company.name,
            crumb: None,
            subtitle: format!("NIP {}", company.tax_number),
            status: Some(state_cell(record.found.active)),
            badges: (record.managers == 0).then(no_manager_cell).into_iter().collect(),
            avatar_seed: company.id,
        })))
    }

    async fn details(&self, req: &PanelQuery) -> Result<PanelBody, Error> {
        let record = self.shown(req.entity.as_ref()).await?;
        let company = record.found.company;
        let address = company.address;
        let items = [
            ("NIP", text(CellKind::Mono, company.tax_number)),
            ("State", state_cell(record.found.active)),
            ("Street", text(CellKind::Text, address.line1)),
            ("Second line", text(CellKind::Text, address.line2)),
            ("Postal code", text(CellKind::Text, address.postal_code)),
            ("City", text(CellKind::Text, address.city)),
            ("Country", text(CellKind::Text, address.country)),
            ("People", text(CellKind::Number, record.people.to_string())),
            ("Managers", managers_cell(record.managers)),
        ];
        Ok(PanelBody::new(Primitive::PropertyList(PropertyList {
            items: items.into_iter().map(|(k, v)| (k.to_string(), v)).collect(),
            columns: 2,
            item: Some(company.id),
            code: None,
        })))
    }

    /// The account's handle for a modal or a message; its id when `accounts` does not tell.
    async fn label(&self, user_id: &str) -> String {
        let asked = async { self.svc.accounts()?.users_by_id(vec![user_id.to_string()]).await };
        let found = asked.await.ok().and_then(|users| users.into_iter().next());
        found
            .map(|user| user.handle)
            .filter(|handle| !handle.is_empty())
            .unwrap_or_else(|| user_id.to_string())
    }

    async fn create(&self, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        let draft = match draft_of(&req.input) {
            Ok(draft) => draft,
            Err(errors) => return Ok(InvokeOutcome::FieldErrors(errors)),
        };
        let name = draft.name.clone();
        match self.svc.create_company(draft).await {
            Ok(id) => Ok(InvokeOutcome::Ok {
                message: format!("Created {name}"),
                reveal: None,
                redirect: Some(company_link(&id)),
            }),
            Err(e) => taken(e),
        }
    }

    async fn change(&self, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        let id = company_of(req.entity.as_ref())?;
        let version = req
            .expected_revision
            .and_then(|r| i64::try_from(r).ok())
            .ok_or_else(|| Error::invalid("companies: the form does not say which company the operator saw"))?;
        let draft = match draft_of(&req.input) {
            Ok(draft) => draft,
            Err(errors) => return Ok(InvokeOutcome::FieldErrors(errors)),
        };
        match self.svc.change_company(id, version, draft).await {
            Ok(()) => Ok(done("Saved")),
            Err(e) if e.status == Status::Conflict && e.msg != TAX_NUMBER_TAKEN => {
                let now = self.svc.company(id).await?.ok_or_else(no_company)?;
                Ok(InvokeOutcome::Conflict {
                    current_revision: now.version.max(0) as u64,
                })
            }
            Err(e) => taken(e),
        }
    }
}

/// The id of the company the call or the panel is about.
fn company_of(entity: Option<&EntityRef>) -> Result<&str, Error> {
    match entity {
        Some(e) if e.kind == COMPANY_KIND && uuid_key(&e.id).is_some() => Ok(&e.id),
        _ => Err(Error::invalid("companies: this needs a company")),
    }
}

fn no_company() -> Error {
    Error::not_found("no such company")
}

/// The company the form's fields name, or the error of the field that is refused.
pub(crate) fn draft_of(input: &BTreeMap<String, String>) -> Result<CompanyDraft, BTreeMap<String, String>> {
    let raw = |key: &str| input.get(key).cloned().unwrap_or_default();
    let active = match input.get(FIELD_ACTIVE).map(String::as_str) {
        Some("true") => true,
        Some("false") => false,
        _ => return Err(errors(FIELD_ACTIVE, "On must be true or false")),
    };
    let draft = CompanyDraft {
        name: raw(FIELD_NAME),
        tax_number: raw(FIELD_TAX_NUMBER),
        address: CompanyAddress {
            line1: raw(FIELD_LINE1),
            line2: raw(FIELD_LINE2),
            postal_code: raw(FIELD_POSTAL_CODE),
            city: raw(FIELD_CITY),
            country: raw(FIELD_COUNTRY),
        },
        active,
    };
    check(draft).map_err(|refused| errors(refused.field, &as_labelled(refused.field, &refused.message)))
}

/// A refusal of `check` begins with the field's key; the operator knows the field by its label.
fn as_labelled(key: &str, message: &str) -> String {
    let fields = company_form(None).fields;
    match (fields.iter().find(|f| f.key == key), message.strip_prefix(key)) {
        (Some(field), Some(rest)) => format!("{}{rest}", field.label),
        _ => message.to_string(),
    }
}

fn errors(field: &str, message: &str) -> BTreeMap<String, String> {
    BTreeMap::from([(field.to_string(), message.to_string())])
}

fn field_error(field: &str, message: impl Into<String>) -> InvokeOutcome {
    InvokeOutcome::FieldErrors(errors(field, &message.into()))
}

/// A number another company has is the number field's error; anything else passes through.
fn taken(e: Error) -> Result<InvokeOutcome, Error> {
    if e.status == Status::Conflict && e.msg == TAX_NUMBER_TAKEN {
        Ok(field_error(FIELD_TAX_NUMBER, "Another company has this number"))
    } else {
        Err(e)
    }
}

fn done(message: &str) -> InvokeOutcome {
    InvokeOutcome::Ok {
        message: message.to_string(),
        reveal: None,
        redirect: None,
    }
}

fn company_link(id: &str) -> Link {
    Link::Entity(EntityRef {
        kind: COMPANY_KIND.to_string(),
        id: id.to_string(),
    })
}

fn text(kind: CellKind, value: impl Into<String>) -> Cell {
    Cell {
        kind,
        value: value.into(),
        tone: None,
        link: None,
        bar: None,
        more: Vec::new(),
        row: false,
        label: None,
    }
}

fn state_cell(active: bool) -> Cell {
    Cell {
        tone: Some(if active { Tone::Ok } else { Tone::Warn }),
        ..text(CellKind::Badge, if active { "On" } else { "Off" })
    }
}

fn no_manager_cell() -> Cell {
    Cell {
        tone: Some(Tone::Warn),
        ..text(CellKind::Badge, "No manager")
    }
}

fn managers_cell(managers: i64) -> Cell {
    match managers {
        0 => no_manager_cell(),
        n => text(CellKind::Number, n.to_string()),
    }
}

fn column(key: &str, label: &str, kind: CellKind, align: Align) -> Column {
    Column {
        key: key.to_string(),
        label: label.to_string(),
        kind,
        sortable: false,
        align,
        sorted: None,
        wrap: false,
    }
}

fn company_row(record: CompanyRecord) -> Row {
    let company = record.found.company;
    Row {
        entity: None,
        cells: vec![
            Cell {
                link: Some(company_link(&company.id)),
                ..text(CellKind::Text, company.name)
            },
            text(CellKind::Mono, company.tax_number),
            text(CellKind::Text, company.address.city),
            text(CellKind::Number, record.people.to_string()),
            managers_cell(record.managers),
            state_cell(record.found.active),
        ],
        highlight: false,
        item: None,
        actions: Vec::new(),
    }
}

fn table(columns: Vec<Column>, rows: Vec<Row>, next_cursor: Option<String>, noun: Noun) -> DataTable {
    DataTable {
        columns,
        rows,
        page: PageInfo {
            next_cursor,
            size: PAGE_ROWS as u32,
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

fn field(key: &str, label: &str, kind: FieldKind, required: bool) -> Field {
    Field {
        key: key.to_string(),
        label: label.to_string(),
        kind,
        required,
        help: None,
        default: None,
        readonly: false,
        mono: false,
        placeholder: None,
    }
}

fn form(fields: Vec<Field>, submit_label: &str) -> FormSpec {
    FormSpec {
        fields,
        hidden: BTreeMap::new(),
        submit_label: submit_label.to_string(),
        note: None,
        revision: None,
        title: None,
        modes: Vec::new(),
        reason: ReasonReq::None,
        reason_label: None,
        reason_hint: None,
    }
}

/// The create form, or the edit form of `record` at its version.
pub(crate) fn company_form(record: Option<&CompanyRecord>) -> FormSpec {
    let company = record.map(|r| &r.found.company);
    let value = |of: fn(&Company) -> &String| company.map(|c| of(c).clone());
    let line = |key: &str, label: &str, required: bool, default: Option<String>| Field {
        default,
        ..field(key, label, FieldKind::String, required)
    };
    let fields = vec![
        line(FIELD_NAME, "Name", true, value(|c| &c.name)),
        Field {
            mono: true,
            help: Some("Ten digits; spaces and dashes do not count.".to_string()),
            ..line(FIELD_TAX_NUMBER, "NIP", true, value(|c| &c.tax_number))
        },
        line(FIELD_LINE1, "Street and number", true, value(|c| &c.address.line1)),
        line(FIELD_LINE2, "Second address line", false, value(|c| &c.address.line2)),
        line(
            FIELD_POSTAL_CODE,
            "Postal code",
            true,
            value(|c| &c.address.postal_code),
        ),
        line(FIELD_CITY, "City", true, value(|c| &c.address.city)),
        line(
            FIELD_COUNTRY,
            "Country code",
            true,
            value(|c| &c.address.country).or_else(|| Some("PL".to_string())),
        ),
        Field {
            default: Some(record.is_none_or(|r| r.found.active).to_string()),
            help: Some("Nobody buys for a company that is off.".to_string()),
            ..field(FIELD_ACTIVE, "On", FieldKind::Bool, false)
        },
    ];
    match record {
        Some(r) => FormSpec {
            revision: Some(r.version.max(0) as u64),
            ..form(fields, "Save")
        },
        None => FormSpec {
            note: Some(UPGRADE_NOTE.to_string()),
            ..form(fields, "Create company")
        },
    }
}

fn action(id: &str, point: ActionPoint, label: &str, icon: &str, then: Then) -> ActionDecl {
    ActionDecl {
        id: id.to_string(),
        point,
        label: label.to_string(),
        icon: icon.to_string(),
        order: 0,
        danger: id == REMOVE_PERSON,
        multi: false,
        min_role: Role::Operator,
        then,
        implemented: true,
        emphasis: Emphasis::Default,
        trailing_icon: false,
        icon_only: false,
        // An empty list of people still offers the first one.
        when_empty: id == ADD_PERSON,
        prepare: [EDIT, CHANGE_PERSON, REMOVE_PERSON].contains(&id),
    }
}

fn contribution(id: &str, point: Point, order: i32, title: &str) -> ContributionDecl {
    ContributionDecl {
        id: id.to_string(),
        point,
        order,
        title: title.to_string(),
        icon: String::new(),
        min_role: Role::Viewer,
        cache_ttl_s: None,
        deadline_ms: DEFAULT_PANEL_DEADLINE_MS,
        readonly: None,
    }
}

pub(crate) fn manifest() -> Manifest {
    let tab = || Point::EntityTab {
        kind: COMPANY_KIND.to_string(),
        tab: TAB.to_string(),
        tab_label: "Company".to_string(),
        columns: 1,
        params: Vec::new(),
    };
    Manifest {
        module: MODULE.to_string(),
        sections: vec![NavSection {
            id: "shop".to_string(),
            label: "Shop".to_string(),
            order: 35,
        }],
        entries: vec![NavEntry {
            section: "shop".to_string(),
            id: PAGE.to_string(),
            label: "Companies".to_string(),
            icon: "group".to_string(),
            order: 31,
            page: PAGE.to_string(),
            counter: None,
        }],
        pages: vec![PageDecl {
            id: PAGE.to_string(),
            title: "Companies".to_string(),
            subtitle: format!("Companies that buy in the shop and the people in them. {UPGRADE_NOTE}"),
            head_actions: vec![CREATE.to_string()],
            tiles: Vec::new(),
            layout: Layout::Stack(vec![LIST.to_string()]),
            params: Vec::new(),
        }],
        entity_kinds: vec![EntityKindDecl {
            kind: COMPANY_KIND.to_string(),
            label: "Company".to_string(),
            icon: "group".to_string(),
        }],
        contributions: vec![
            contribution(LIST, Point::Page(PAGE.to_string()), 0, "Companies"),
            contribution(HEADER, Point::EntityHeader(COMPANY_KIND.to_string()), 0, "Company"),
            contribution(DETAILS, tab(), 10, "Details"),
            contribution(PEOPLE, tab(), 20, "People"),
        ],
        actions: vec![
            action(
                CREATE,
                ActionPoint::PageHead(PAGE.to_string()),
                "New company",
                "plus",
                Then::Form(company_form(None)),
            ),
            action(
                EDIT,
                ActionPoint::PanelTool(DETAILS.to_string()),
                "Edit…",
                "edit",
                Then::Form(company_form(None)),
            ),
        ]
        .into_iter()
        .chain(people::actions())
        .collect(),
        search: Vec::new(),
        writes: true,
    }
}

#[async_trait]
impl Provider for CompaniesAdmin {
    fn manifest(&self) -> Manifest {
        manifest()
    }

    async fn panel(&self, req: PanelQuery) -> Result<PanelBody, Error> {
        match req.contribution.as_str() {
            LIST => self.list(&req).await,
            HEADER => self.header(&req).await,
            DETAILS => self.details(&req).await,
            PEOPLE => self.people_panel(&req).await,
            other => Err(Error::not_found(format!("{MODULE} has no contribution {other:?}"))),
        }
    }

    async fn search(&self, _req: SearchQuery) -> Result<Vec<SearchHit>, Error> {
        Ok(Vec::new())
    }

    async fn invoke(&self, req: InvokeCall) -> Result<InvokeOutcome, Error> {
        if !controlplane::input_within_cap(&req.input) {
            return Err(Error::invalid(format!(
                "an input value is longer than {} bytes",
                controlplane::MAX_INPUT_VALUE_BYTES
            )));
        }
        match req.action.as_str() {
            CREATE => self.create(&req).await,
            EDIT => self.change(&req).await,
            ADD_PERSON => self.add(&req).await,
            CHANGE_PERSON => self.change_person(&req).await,
            REMOVE_PERSON => self.remove(&req).await,
            other => Err(Error::not_found(format!("{MODULE} has no action {other:?}"))),
        }
    }

    async fn prepare(&self, req: PrepareCall) -> Result<Then, Error> {
        match req.action.as_str() {
            EDIT => {
                let record = self.shown(req.entity.as_ref()).await?;
                Ok(Then::Form(company_form(Some(&record))))
            }
            CHANGE_PERSON => self.change_form(&req).await,
            REMOVE_PERSON => self.remove_confirm(&req).await,
            other => Err(Error::not_found(format!("{MODULE} prepares no action {other:?}"))),
        }
    }
}

#[cfg(test)]
#[path = "admin_tests.rs"]
mod tests;

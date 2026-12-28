//! The people on the page of a company: the operator adds existing accounts with a role and a name, changes role,
//! name and limit, and removes. An account is named by its user id, which the form's picker finds by handle, name or
//! email.

use companiesapi::{CompanyRole, OrderLimit, LIMIT_ONLY_FOR_BUYER, MAX_ORDER_LIMIT, MAX_PERSON_NAME_BYTES};

use super::*;
use crate::manager::{check_limit, check_name, role_text};
use crate::operator_people::{PersonRecord, Wanted, CHANGED};
use crate::people::role as role_of;

pub(crate) const ADD_PERSON: &str = "person.add";
pub(crate) const CHANGE_PERSON: &str = "person.change";
pub(crate) const REMOVE_PERSON: &str = "person.remove";

pub(crate) const FIELD_ROLE: &str = "role";
pub(crate) const FIELD_PERSON_NAME: &str = "person_name";
pub(crate) const FIELD_LIMIT: &str = "limit";
/// The hidden value of a change form: what it showed of the person.
pub(crate) const FIELD_SEEN: &str = "seen";

const NO_ACCOUNT: &str = "No account has this user id";
const CURRENCIES: [&str; 4] = ["PLN", "EUR", "USD", "GBP"];

/// What the operator must know before a role or a limit: an older process drops neither.
pub(crate) const PEOPLE_NOTE: &str =
    "Name a manager or an accountant only when every companies and admin process runs \
                                      this version. Set a limit only when every companies, store, admin and gateway \
                                      process and the shop's page run it.";

fn with_article(role: CompanyRole) -> &'static str {
    match role {
        CompanyRole::Manager => "a manager",
        CompanyRole::Buyer => "a buyer",
        CompanyRole::Accountant => "an accountant",
    }
}

/// What the company loses without this manager.
fn only_manager_warning(company: &str) -> String {
    format!(
        "This is the only manager of {company}. Without one nobody in the company can change or remove its people; \
         only you can, until you name a manager again."
    )
}

/// The account a row of the list is about; the row's `item` also holds what the row showed of it.
fn row_item(item: Option<&str>) -> Result<(&str, &str), Error> {
    item.and_then(|item| item.split_once('/'))
        .filter(|(user, _)| uuid_key(user).is_some())
        .ok_or_else(|| Error::invalid("companies: this action needs a person"))
}

fn told(person: &PersonRecord) -> String {
    format!("{}/{}", role_text(person.role), person.only_manager)
}

fn amount_text(amount: i64) -> String {
    format!("{}.{:02}", amount / 100, amount % 100)
}

/// An amount as typed, in units with at most two decimals, as minor units.
fn minor_units(raw: &str) -> Option<i64> {
    let (whole, cents) = raw.trim().split_once('.').unwrap_or((raw.trim(), ""));
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    if whole.is_empty() || !digits(whole) || !digits(cents) || cents.len() > 2 {
        return None;
    }
    let minor = whole.parse::<i64>().ok()?.checked_mul(100)?;
    minor.checked_add(format!("{cents:0<2}").parse().ok()?)
}

/// The limit of the form; `None` for no amount. The error is the field's.
fn limit_of(raw: Option<&String>) -> Result<Option<OrderLimit>, String> {
    let Some(raw) = raw.filter(|raw| !raw.is_empty()) else {
        return Ok(None);
    };
    let refused = || "Enter an amount above zero with at most two decimals, such as 1500.00".to_string();
    let (amount, currency) = controlplane::decode_money(raw).map_err(|_| refused())?;
    if amount.trim().is_empty() {
        return Ok(None);
    }
    let amount = minor_units(&amount)
        .filter(|amount| (1..=MAX_ORDER_LIMIT).contains(amount))
        .ok_or_else(refused)?;
    // The form offers the currencies; a manager may have stored another one, which it offers too.
    let limit = OrderLimit { amount, currency };
    check_limit(&limit).map_err(|_| "Pick a currency".to_string())?;
    Ok(Some(limit))
}

fn name_of(raw: Option<&String>) -> Result<String, String> {
    check_name(raw.map_or("", String::as_str)).map_err(|_| {
        format!("Name must be at most {MAX_PERSON_NAME_BYTES} bytes, without control or invisible characters")
    })
}

fn role_field(default: CompanyRole) -> Field {
    let roles = [CompanyRole::Manager, CompanyRole::Buyer, CompanyRole::Accountant];
    Field {
        default: Some(role_text(default).to_string()),
        help: Some("A manager and a buyer order for the company; an accountant only sees it.".to_string()),
        ..field(
            FIELD_ROLE,
            "Role",
            FieldKind::Enum(roles.map(|role| role_text(role).to_string()).to_vec()),
            true,
        )
    }
}

fn name_field(default: Option<String>) -> Field {
    Field {
        default,
        help: Some("The name inside the company; its managers and accountants see it.".to_string()),
        ..field(FIELD_PERSON_NAME, "Name in the company", FieldKind::String, false)
    }
}

fn add_form() -> FormSpec {
    let user = Field {
        help: Some("An existing account: search by handle, name or email, or give its user id.".to_string()),
        ..field(FIELD_USER, "User", FieldKind::Ref(USER_KIND.to_string()), true)
    };
    FormSpec {
        note: Some(PEOPLE_NOTE.to_string()),
        ..form(
            vec![user, role_field(CompanyRole::Buyer), name_field(None)],
            "Add person",
        )
    }
}

fn change_form_of(person: &PersonRecord, label: &str, company: &str) -> FormSpec {
    let mut currencies: Vec<String> = CURRENCIES.map(str::to_string).to_vec();
    if let Some(limit) = person.limit.as_ref().filter(|l| !currencies.contains(&l.currency)) {
        currencies.push(limit.currency.clone());
    }
    let kind = FieldKind::Money(currencies);
    let default = person.limit.as_ref().map(|limit| {
        controlplane::encode_field(
            &kind,
            &controlplane::FieldValue::Money {
                amount: amount_text(limit.amount),
                currency: limit.currency.clone(),
            },
        )
    });
    let limit = Field {
        default,
        help: Some("The most one order may cost, net. Only for a buyer; empty for no limit.".to_string()),
        ..field(FIELD_LIMIT, "Order limit", kind, false)
    };
    let note = match person.only_manager {
        true => format!("{} {PEOPLE_NOTE}", only_manager_warning(company)),
        false => PEOPLE_NOTE.to_string(),
    };
    FormSpec {
        title: Some(format!("Change {label}")),
        note: Some(note),
        hidden: BTreeMap::from([(FIELD_SEEN.to_string(), person.shown())]),
        ..form(
            vec![role_field(person.role), name_field(person.name.clone()), limit],
            "Save",
        )
    }
}

fn confirm(body: String, only_manager: bool) -> ConfirmSpec {
    ConfirmSpec {
        title: "Remove from the company".to_string(),
        body,
        tone: if only_manager {
            ConfirmTone::Danger
        } else {
            ConfirmTone::Warn
        },
        impact: Vec::new(),
        reason: ReasonReq::None,
        reason_hint: None,
        type_to_confirm: None,
        confirm_label: "Remove".to_string(),
    }
}

pub(super) fn actions() -> [ActionDecl; 3] {
    let row = || ActionPoint::TableRow(PEOPLE.to_string());
    [
        action(
            ADD_PERSON,
            ActionPoint::PanelTool(PEOPLE.to_string()),
            "Add person…",
            "plus",
            Then::Form(add_form()),
        ),
        action(
            CHANGE_PERSON,
            row(),
            "Change…",
            "edit",
            Then::Form(form(Vec::new(), "Save")),
        ),
        action(
            REMOVE_PERSON,
            row(),
            "Remove",
            "trash",
            Then::Confirm(confirm("Remove this person from the company?".to_string(), false)),
        ),
    ]
}

fn person_row(person: PersonRecord) -> Row {
    let account = Cell {
        link: Some(Link::Entity(EntityRef {
            kind: USER_KIND.to_string(),
            id: person.user_id.clone(),
        })),
        ..text(CellKind::User, person.user_id.as_str())
    };
    let since = person.since.get(..16).unwrap_or(&person.since).replace('T', " ");
    let limit = person.limit.as_ref().map_or_else(String::new, |limit| {
        format!("{} {}", amount_text(limit.amount), limit.currency)
    });
    let item = format!("{}/{}", person.user_id, told(&person));
    // No `entity`, so the actions are bound to the page's company and `item` names the account.
    Row {
        entity: None,
        cells: vec![
            text(CellKind::Text, person.name.unwrap_or_default()),
            account,
            text(CellKind::Label, role_text(person.role)),
            text(CellKind::Mono, limit),
            text(CellKind::Text, since),
        ],
        highlight: false,
        item: Some(item),
        actions: vec![CHANGE_PERSON.to_string(), REMOVE_PERSON.to_string()],
    }
}

impl CompaniesAdmin {
    pub(super) async fn people_panel(&self, req: &PanelQuery) -> Result<PanelBody, Error> {
        let record = self.shown(req.entity.as_ref()).await?;
        let id = record.found.company.id;
        let (people, more) = self.svc.people_of(&id, req.cursor.as_deref()).await?;
        let next_cursor = people.last().filter(|_| more).map(|p| p.user_id.clone());
        let columns = vec![
            column("name", "Name", CellKind::Text, Align::Left),
            column("account", "Account", CellKind::User, Align::Left),
            column("role", "Role", CellKind::Label, Align::Left),
            column("limit", "Order limit (net)", CellKind::Mono, Align::Right),
            column("since", "Since (UTC)", CellKind::Text, Align::Left),
        ];
        let rows = people.into_iter().map(person_row).collect();
        let table = table(columns, rows, next_cursor, Noun::new("person", "people"));
        let mut body = PanelBody::new(Primitive::DataTable(table));
        body.foot = Some(match record.managers {
            0 => format!("This company has no manager: nobody in it can change its people. {PEOPLE_NOTE}"),
            _ => PEOPLE_NOTE.to_string(),
        });
        Ok(body)
    }

    /// The person's name in the company and account handle, for a modal or a message.
    async fn person_label(&self, user_id: &str, name: Option<&str>) -> String {
        let handle = self.label(user_id).await;
        match name {
            Some(name) => format!("{name} ({handle})"),
            None => handle,
        }
    }

    pub(super) async fn add(&self, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        let company = self.shown(req.entity.as_ref()).await?.found.company.id;
        let user = req.input.get(FIELD_USER).map_or("", |v| v.trim());
        if user.is_empty() {
            return Ok(field_error(FIELD_USER, "User is required"));
        }
        let Ok(role) = role_of(req.input.get(FIELD_ROLE).map_or("", String::as_str)) else {
            return Ok(field_error(FIELD_ROLE, "Pick a role"));
        };
        let name = match name_of(req.input.get(FIELD_PERSON_NAME)) {
            Ok(name) => name,
            Err(refused) => return Ok(field_error(FIELD_PERSON_NAME, refused)),
        };
        match self.svc.add_person(&company, user, role, &name).await {
            Ok(true) => Ok(done(&format!(
                "{} is {} of the company now",
                self.label(user).await,
                with_article(role)
            ))),
            Ok(false) => Ok(InvokeOutcome::NoOp {
                message: format!(
                    "{} is already in the company; nothing was changed",
                    self.label(user).await
                ),
            }),
            // A company is never deleted, so the one just read is there and the account is not.
            Err(e) if e.status == Status::NotFound => Ok(field_error(FIELD_USER, NO_ACCOUNT)),
            // A 409 would draw the "changed since you opened it" banner.
            Err(e) if e.status == Status::Conflict => Ok(field_error(FIELD_USER, e.msg)),
            Err(e) => Err(e),
        }
    }

    /// The company and the person a row's action is about, as they are now.
    async fn picked(
        &self,
        entity: Option<&EntityRef>,
        item: Option<&str>,
    ) -> Result<(Company, PersonRecord, String), Error> {
        let (user, told) = row_item(item)?;
        let company = self.shown(entity).await?.found.company;
        let person = self.svc.person(&company.id, user).await?;
        let person = person.ok_or_else(|| Error::conflict(CHANGED))?;
        Ok((company, person, told.to_string()))
    }

    pub(super) async fn change_form(&self, req: &PrepareCall) -> Result<Then, Error> {
        let (company, person, _) = self.picked(req.entity.as_ref(), req.item.as_deref()).await?;
        let label = self.person_label(&person.user_id, person.name.as_deref()).await;
        Ok(Then::Form(change_form_of(&person, &label, &company.name)))
    }

    pub(super) async fn change_person(&self, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        let company = company_of(req.entity.as_ref())?;
        let (user, _) = row_item(req.item.as_deref())?;
        let seen = req
            .input
            .get(FIELD_SEEN)
            .ok_or_else(|| Error::invalid("companies: the form does not say what the operator saw"))?;
        let Ok(role) = role_of(req.input.get(FIELD_ROLE).map_or("", String::as_str)) else {
            return Ok(field_error(FIELD_ROLE, "Pick a role"));
        };
        let name = match name_of(req.input.get(FIELD_PERSON_NAME)) {
            Ok(name) => name,
            Err(refused) => return Ok(field_error(FIELD_PERSON_NAME, refused)),
        };
        let limit = match limit_of(req.input.get(FIELD_LIMIT)) {
            Ok(limit) => limit,
            Err(refused) => return Ok(field_error(FIELD_LIMIT, refused)),
        };
        let wanted = Wanted { role, name, limit };
        match self.svc.revise_person(company, user, seen, wanted).await {
            Ok(()) => Ok(done("Saved")),
            Err(e) if e.status == Status::Conflict && e.msg.starts_with(LIMIT_ONLY_FOR_BUYER) => {
                Ok(field_error(FIELD_LIMIT, "Only a buyer has a limit"))
            }
            Err(e) => Err(e),
        }
    }

    pub(super) async fn remove_confirm(&self, req: &PrepareCall) -> Result<Then, Error> {
        let (company, person, shown) = self.picked(req.entity.as_ref(), req.item.as_deref()).await?;
        // The confirmation is pinned to the row, so a row that no longer says what is so opens none.
        if shown != told(&person) {
            return Err(Error::conflict(CHANGED));
        }
        let label = self.person_label(&person.user_id, person.name.as_deref()).await;
        let loses = match person.role {
            CompanyRole::Manager => "They can no longer order for it or change its people.",
            CompanyRole::Buyer => "They can no longer order for it.",
            CompanyRole::Accountant => "They can no longer see it.",
        };
        let mut body = format!(
            "Remove {label}, {} of {}? {loses}",
            with_article(person.role),
            company.name
        );
        if person.only_manager {
            body = format!("{body} {}", only_manager_warning(&company.name));
        }
        Ok(Then::Confirm(confirm(body, person.only_manager)))
    }

    pub(super) async fn remove(&self, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        let company = company_of(req.entity.as_ref())?;
        let (user, shown) = row_item(req.item.as_deref())?;
        let removed = self.svc.remove_as_told(company, user, |now| told(now) == shown).await?;
        let label = self.label(user).await;
        Ok(if removed {
            done(&format!("{label} was removed from the company"))
        } else {
            InvokeOutcome::NoOp {
                message: format!("{label} was not in the company"),
            }
        })
    }
}

//! The Payment providers page's switch of the choice between card and BLIK, one per provider.

use super::*;

pub(super) const METHOD_CHOICES: &str = "providers.methods";
pub(super) const CHANGE_METHOD_CHOICE: &str = "change-method-choice";
pub(super) const FIELD_METHOD_CHOICE: &str = "method_choice";
const ON: &str = "On";
const OFF: &str = "Off";

const WARNING: &str = "Turn the choice on only after both methods are enabled in the provider's account, every store \
                       process runs this version, and you have made a test payment with card and with BLIK at the \
                       provider. An older store process ignores the method, and a payment with a method that is not \
                       enabled is refused.";

const CHOICES_SQL: &str = "\
SELECT provider, is_on, revision, updated_by, to_char(updated_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') \
  FROM store.payment_method_choices WHERE provider = ANY ($1)";

/// A provider's stored switch: without a row it is off, at revision 0, and nobody saved it.
#[derive(Default)]
struct Switch {
    on: bool,
    revision: u64,
    saved: Option<(String, String)>,
}

/// How the pages name a method; `None` for a word this version does not know.
pub(super) fn method_label(word: &str) -> Option<&'static str> {
    Method::of_word(word).map(|m| match m {
        Method::Card => "card",
        Method::Blik => "BLIK",
    })
}

pub(super) fn method_actions() -> [ActionDecl; 1] {
    [ActionDecl {
        min_role: Role::Admin,
        prepare: true,
        ..action(
            CHANGE_METHOD_CHOICE,
            ActionPoint::TableRow(METHOD_CHOICES.to_string()),
            "Turn on or off…",
            "edit",
            10,
            Then::Form(choice_form("", &Switch::default())),
        )
    }]
}

fn choice_form(provider: &str, now: &Switch) -> FormSpec {
    let field = Field {
        kind: FieldKind::Enum(vec![OFF.to_string(), ON.to_string()]),
        mono: false,
        default: Some(if now.on { ON } else { OFF }.to_string()),
        ..string_field(FIELD_METHOD_CHOICE, "Customers choose card or BLIK")
    };
    FormSpec {
        title: Some(format!("Card or BLIK at {provider}")),
        revision: Some(now.revision),
        note: Some(WARNING.to_string()),
        ..form(vec![field], "Save")
    }
}

impl StoreAdmin {
    fn restricting(&self, provider: &str) -> Vec<Method> {
        let provider = self.svc.provider(provider);
        provider.map_or_else(Vec::new, |p| p.methods().to_vec())
    }

    async fn switches(&self, providers: &[String]) -> Result<BTreeMap<String, Switch>, Error> {
        let rows: Vec<(String, bool, i64, String, String)> = sqlx::query_as(CHOICES_SQL)
            .bind(providers)
            .fetch_all(&self.svc.pool)
            .await
            .map_err(internal)?;
        let switch = |(provider, on, revision, by, at): (String, bool, i64, String, String)| {
            let now = Switch {
                on,
                revision: revision.max(0) as u64,
                saved: Some((by, at)),
            };
            (provider, now)
        };
        Ok(rows.into_iter().map(switch).collect())
    }

    pub(super) async fn method_choices(&self) -> Result<PanelBody, Error> {
        let names = self.svc.provider_names();
        if names.is_empty() {
            return Ok(PanelBody::new(Primitive::Empty {
                title: "No registered payment provider".to_string(),
                detail: "A provider gets a switch here once it is registered and can restrict a payment to one method."
                    .to_string(),
            }));
        }
        let mut switches = self.switches(&names).await?;
        let rows: Vec<Row> = names
            .into_iter()
            .map(|name| {
                let methods = self.restricting(&name);
                let switch = switches.remove(&name).unwrap_or_default();
                choice_row(name, &methods, switch)
            })
            .collect();
        let table = DataTable {
            columns: vec![
                column("provider", "Provider", CellKind::Mono, Align::Left),
                column("choice", "Choice", CellKind::Badge, Align::Left),
                Column {
                    wrap: true,
                    ..column("methods", "Methods", CellKind::Text, Align::Left)
                },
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
            item_noun: Some(Noun::new("provider", "providers")),
        };
        let mut body = PanelBody::new(Primitive::DataTable(table));
        body.banner = Some(Banner {
            tone: Tone::Warn,
            text: WARNING.to_string(),
        });
        Ok(body)
    }

    pub(super) async fn method_choice_form(&self, item: Option<&str>) -> Result<FormSpec, Error> {
        let provider = item
            .filter(|name| !self.restricting(name).is_empty())
            .ok_or_else(|| Error::invalid("store: this action needs a provider that can restrict a payment"))?;
        let mut switches = self.switches(&[provider.to_string()]).await?;
        Ok(choice_form(provider, &switches.remove(provider).unwrap_or_default()))
    }

    pub(super) async fn change_method_choice(&self, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        let provider = req
            .item
            .as_deref()
            .ok_or_else(|| Error::invalid("store: this action needs a payment provider"))?;
        let expected = req
            .expected_revision
            .ok_or_else(|| Error::invalid("store: the form carries no revision"))?;
        let refused = |why: String| {
            let errors = BTreeMap::from([(FIELD_METHOD_CHOICE.to_string(), why)]);
            Ok(InvokeOutcome::FieldErrors(errors))
        };
        let on = match req.input.get(FIELD_METHOD_CHOICE).map(String::as_str) {
            Some(ON) => true,
            Some(OFF) => false,
            _ => return refused("choose on or off".to_string()),
        };
        match self.svc.save_method_choice(provider, expected, on, &req.operator).await {
            Ok(SettingSaved::Saved(_)) => Ok(done(format!(
                "Card or BLIK at {provider} is {}",
                if on { "on" } else { "off" }
            ))),
            Ok(SettingSaved::Stale(current_revision)) => Ok(InvokeOutcome::Conflict { current_revision }),
            Err(e) if e.status == Status::Invalid => refused(e.msg),
            Err(e) => Err(e),
        }
    }
}

/// A provider that can restrict no payment has no switch, whatever a stored row says.
fn choice_row(provider: String, methods: &[Method], switch: Switch) -> Row {
    let restricts = !methods.is_empty();
    let mut choice = match (restricts, switch.on) {
        (false, _) => dash(),
        (true, true) => toned(CellKind::Badge, "on", Some(Tone::Ok)),
        (true, false) => toned(CellKind::Badge, "off", None),
    };
    if let (true, Some((by, at))) = (restricts, switch.saved) {
        choice.more.push(text(CellKind::Time, format!("{at} by {by}")));
    }
    let shown = if restricts {
        let labels: Vec<&str> = methods.iter().filter_map(|m| method_label(m.word())).collect();
        labels.join(", ")
    } else {
        "cannot restrict a payment to one method; its own page offers what its account has on".to_string()
    };
    Row {
        entity: None,
        cells: vec![
            text(CellKind::Mono, provider.clone()),
            choice,
            text(CellKind::Text, shown),
        ],
        highlight: false,
        item: restricts.then_some(provider),
        actions: if restricts {
            vec![CHANGE_METHOD_CHOICE.to_string()]
        } else {
            Vec::new()
        },
    }
}

#[cfg(test)]
#[path = "admin_methods_tests.rs"]
mod tests;

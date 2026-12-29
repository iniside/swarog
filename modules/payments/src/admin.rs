//! The control-plane page of the providers: which one is used for new methods, the write-only secrets of each, and where
//! a person may be sent back to.

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use controlplane::{
    ActionDecl, ActionPoint, Banner, ContributionDecl, Emphasis, Field, FieldKind, FormSpec, InvokeCall, InvokeOutcome,
    Layout, Manifest, NavEntry, PageDecl, PanelBody, PanelQuery, Point, PrepareCall, Primitive, Provider, ReasonReq,
    Role, SearchHit, SearchQuery, Then, Tone, DEFAULT_PANEL_DEADLINE_MS,
};
use opsapi::Error;
use returnorigins::ReturnOrigins;
use sealing::Kek;
use serde_json::json;

use crate::border::ProviderAccount;
use crate::charges::Charging;
use crate::registry::{internal, Kind, NoAccount, Registry};
use crate::secrets::{load_secrets, save_secrets, Saved, SealedSet, StoredSecrets, Unopened};
use crate::settings::{load_setting, return_origins, save_setting};
use crate::SECRETS_KEK_ENV;

#[path = "admin_charges.rs"]
pub(crate) mod charges_page;
#[path = "admin_pages.rs"]
pub(crate) mod pages_page;
#[path = "admin_payouts.rs"]
pub(crate) mod payouts_page;
#[path = "admin_refunds.rs"]
pub(crate) mod refunds_page;
#[path = "admin_schedules.rs"]
pub(crate) mod schedules_page;

const MODULE: &str = "payments";
const SECTION: &str = "economy";
const PAGE: &str = "payment-providers";
const TITLE: &str = "Charging providers";

pub(crate) const CURRENT: &str = "providers.current";
pub(crate) const CHOOSE: &str = "choose-provider";
pub(crate) const FIELD_CURRENT: &str = "provider";
pub(crate) const NO_PROVIDER: &str = "none";

pub(crate) const RETURNS: &str = "providers.returns";
pub(crate) const SET_RETURNS: &str = "set-return-origins";
pub(crate) const FIELD_ORIGINS: &str = "origins";

pub(crate) const PRETENDED_NOTE: &str =
    "This provider is pretended: no card is real, no bank is asked and no money moves. It is for trying things out, \
     never for a real sale.";
const CURRENT_HELP: &str =
    "New payment methods are saved here. Methods saved earlier stay with the provider they were saved at.";
const ORIGINS_HELP: &str =
    "Separated by commas, each as https://shop.example or http://127.0.0.1:8080, without a path. After the provider's page \
     a person is sent back only to a page at one of them; the page that starts the saving names it.";
const WRITE_ONLY_NOTE: &str = "Kept sealed and never shown back; a field left empty keeps its value.";
pub(crate) const OTHER_ACCOUNT_NOTE: &str =
    "After a change to a key of another account or mode, methods saved under the old one cannot be used until a key of \
     the old one is entered again.";

pub(crate) struct PaymentsAdmin {
    registry: Arc<Registry>,
    charging: Arc<Charging>,
}

pub(crate) fn secrets_panel(provider: &str) -> String {
    format!("providers.secrets.{provider}")
}

pub(crate) fn set_secrets(provider: &str) -> String {
    format!("set-secrets-{provider}")
}

/// A provider as the choice and the messages name it.
pub(crate) fn shown(kind: &dyn Kind) -> String {
    if kind.pretended() {
        format!("{} (pretended, takes no money)", kind.name())
    } else {
        kind.name().to_owned()
    }
}

fn account_text(account: &ProviderAccount) -> String {
    format!("account {} in {} mode", account.id, account.mode.word())
}

fn why_unopened(why: Unopened) -> String {
    match why {
        Unopened::OtherKey => format!(
            "The stored secrets do not open: {SECRETS_KEK_ENV} is not the key they were sealed under. Enter all of them \
             again."
        ),
        Unopened::Unreadable => {
            "This version cannot read the stored secrets. Enter all of them again.".to_owned()
        }
    }
}

fn no_key() -> String {
    format!("{SECRETS_KEK_ENV} is not set: no secret can be stored, so no provider can be armed.")
}

fn done(message: String) -> InvokeOutcome {
    InvokeOutcome::Ok {
        message,
        reveal: None,
        redirect: None,
    }
}

fn field_error(field: &str, why: impl Into<String>) -> InvokeOutcome {
    InvokeOutcome::FieldErrors(BTreeMap::from([(field.to_owned(), why.into())]))
}

/// A version as a form carries it: 0 for what was never stored.
fn revision(version: Option<i64>) -> u64 {
    version.map_or(0, |v| v.max(0) as u64)
}

fn seen_version(req: &InvokeCall) -> Result<Option<i64>, Error> {
    let seen = req.expected_revision.and_then(|r| i64::try_from(r).ok());
    let seen = seen.ok_or_else(|| Error::invalid("payments: the form carries no revision"))?;
    Ok((seen != 0).then_some(seen))
}

fn form(fields: Vec<Field>, note: &str, revision: u64) -> FormSpec {
    FormSpec {
        fields,
        hidden: BTreeMap::new(),
        submit_label: "Save".to_owned(),
        note: Some(note.to_owned()),
        revision: Some(revision),
        title: None,
        modes: Vec::new(),
        reason: ReasonReq::None,
        reason_label: None,
        reason_hint: None,
    }
}

fn banner(tone: Tone, text: String) -> Option<Banner> {
    Some(Banner { tone, text })
}

impl PaymentsAdmin {
    pub(crate) fn new(registry: Arc<Registry>, charging: Arc<Charging>) -> PaymentsAdmin {
        PaymentsAdmin { registry, charging }
    }

    fn kek(&self) -> Result<&Kek, Error> {
        let kek = self.registry.kek.as_ref();
        kek.ok_or_else(|| Error::unavailable(format!("payments: {}", no_key())))
    }

    /// The secrets of `kind`; `None` also when no key is set.
    async fn stored(&self, kind: &dyn Kind) -> Result<Option<StoredSecrets>, Error> {
        let Some(kek) = &self.registry.kek else { return Ok(None) };
        load_secrets(&self.registry.pool, kek, kind.name())
            .await
            .map_err(internal)
    }

    /// Why `kind` cannot be used now; `None` when it can.
    fn not_armed(&self, kind: &Arc<dyn Kind>, stored: Option<&StoredSecrets>) -> Option<String> {
        if self.registry.kek.is_none() {
            return Some(no_key());
        }
        let Some(stored) = stored else {
            return Some("Its secrets are not set.".to_owned());
        };
        if Registry::arm(kind, stored).is_some() {
            return None;
        }
        Some(match &stored.set {
            Err(why) => why_unopened(*why),
            Ok(set) if !kind.secrets().iter().all(|s| set.secrets.contains_key(s.name)) => {
                "This version needs a secret that is not stored yet.".to_owned()
            }
            Ok(_) => "This version cannot save methods or charge with it yet.".to_owned(),
        })
    }

    async fn current_panel(&self) -> Result<PanelBody, Error> {
        let setting = load_setting(&self.registry.pool, &self.registry.current_setting)
            .await
            .map_err(internal)?;
        let name = setting.as_ref().and_then(|s| s.value.as_str());
        let kind = name.and_then(|name| self.registry.kind(name));
        let mut options = vec![NO_PROVIDER.to_owned()];
        options.extend(self.registry.kinds.iter().map(|k| shown(k.as_ref())));
        let field = Field {
            key: FIELD_CURRENT.to_owned(),
            label: "Provider for new payment methods".to_owned(),
            kind: FieldKind::Enum(options),
            required: true,
            help: None,
            default: Some(kind.map_or_else(|| NO_PROVIDER.to_owned(), |k| shown(k.as_ref()))),
            readonly: false,
            mono: false,
            placeholder: None,
        };
        let seen = revision(setting.as_ref().map(|s| s.version));
        let mut body = PanelBody::new(Primitive::Form(form(vec![field], CURRENT_HELP, seen)));
        let not_armed = match (name, kind) {
            (None, _) => Some("No provider is chosen, so no payment method can be saved.".to_owned()),
            (Some(name), None) => Some(format!(
                "The chosen provider {name} is not known to this version, so no payment method can be saved."
            )),
            (_, Some(kind)) => {
                let stored = self.stored(kind.as_ref()).await?;
                let why = self.not_armed(kind, stored.as_ref());
                why.map(|why| format!("{} is chosen and cannot be used. {why}", shown(kind.as_ref())))
            }
        };
        body.tag = Some(if not_armed.is_some() { "not armed" } else { "armed" }.to_owned());
        body.banner = match (not_armed, kind) {
            (Some(why), _) => banner(Tone::Warn, why),
            (None, Some(kind)) if kind.pretended() => banner(Tone::Warn, PRETENDED_NOTE.to_owned()),
            _ => None,
        };
        body.meta = setting.map(|s| format!("changed by {}", s.updated_by));
        Ok(body)
    }

    async fn choose(&self, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        let seen = seen_version(req)?;
        let asked = req.input.get(FIELD_CURRENT).map_or("", String::as_str);
        let kind = self.registry.kinds.iter().find(|k| shown(k.as_ref()) == asked);
        let value = match kind {
            None if asked == NO_PROVIDER => json!(null),
            None => return Ok(field_error(FIELD_CURRENT, "Choose one of the providers")),
            Some(kind) => {
                let stored = self.stored(kind.as_ref()).await?;
                if let Some(why) = self.not_armed(kind, stored.as_ref()) {
                    return Ok(field_error(FIELD_CURRENT, format!("It cannot be used. {why}")));
                }
                json!(kind.name())
            }
        };
        let (pool, name) = (&self.registry.pool, &self.registry.current_setting);
        if save_setting(pool, name, &value, seen, &req.operator)
            .await
            .map_err(internal)?
        {
            return Ok(done(match kind {
                Some(kind) => format!("New payment methods are saved at {}", shown(kind.as_ref())),
                None => "No new payment method can be saved".to_owned(),
            }));
        }
        let now = load_setting(pool, name).await.map_err(internal)?;
        Ok(InvokeOutcome::Conflict {
            current_revision: revision(now.map(|s| s.version)),
        })
    }

    async fn returns_panel(&self) -> Result<PanelBody, Error> {
        let setting = load_setting(&self.registry.pool, &self.registry.origins_setting)
            .await
            .map_err(internal)?;
        let origins = return_origins(setting.as_ref().map(|s| &s.value));
        let field = Field {
            key: FIELD_ORIGINS.to_owned(),
            label: "Return addresses".to_owned(),
            kind: FieldKind::String,
            required: false,
            help: None,
            default: Some(origins.origins().join(", ")),
            readonly: false,
            mono: true,
            placeholder: Some("https://shop.example".to_owned()),
        };
        let seen = revision(setting.as_ref().map(|s| s.version));
        let mut body = PanelBody::new(Primitive::Form(form(vec![field], ORIGINS_HELP, seen)));
        if origins.origins().is_empty() {
            let text = "No return address is listed, so no payment method can be saved.";
            body.banner = banner(Tone::Warn, text.to_owned());
        }
        body.meta = setting.map(|s| format!("changed by {}", s.updated_by));
        Ok(body)
    }

    async fn set_returns(&self, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        let seen = seen_version(req)?;
        let asked = req.input.get(FIELD_ORIGINS).map_or("", String::as_str);
        let origins = match ReturnOrigins::parse(asked) {
            Ok(origins) => origins,
            Err(entry) => {
                let why = format!("{entry:?} is not an address like https://shop.example, without a path");
                return Ok(field_error(FIELD_ORIGINS, why));
            }
        };
        let (pool, name) = (&self.registry.pool, &self.registry.origins_setting);
        if save_setting(pool, name, &json!(origins.origins()), seen, &req.operator)
            .await
            .map_err(internal)?
        {
            return Ok(done(match origins.origins() {
                [] => "Nobody can be sent back, so no payment method can be saved".to_owned(),
                listed => format!("People are sent back to {}", listed.join(", ")),
            }));
        }
        let now = load_setting(pool, name).await.map_err(internal)?;
        Ok(InvokeOutcome::Conflict {
            current_revision: revision(now.map(|s| s.version)),
        })
    }

    async fn secrets_form(&self, kind: &Arc<dyn Kind>) -> Result<PanelBody, Error> {
        let stored = self.stored(kind.as_ref()).await?;
        let set = stored.as_ref().and_then(|s| s.set.as_ref().ok());
        let fields = kind
            .secrets()
            .iter()
            .map(|secret| {
                let is_set = set.is_some_and(|s| s.secrets.contains_key(secret.name));
                Field {
                    key: secret.name.to_owned(),
                    label: secret.label.to_owned(),
                    kind: FieldKind::String,
                    required: !is_set,
                    help: Some(format!("{}. {}", if is_set { "Set" } else { "Not set" }, secret.help)),
                    default: None,
                    readonly: false,
                    mono: true,
                    placeholder: Some(if is_set { "Replace…" } else { "Enter…" }.to_owned()),
                }
            })
            .collect();
        let seen = revision(stored.as_ref().map(|s| s.version));
        let note = match stored {
            Some(_) => format!("{WRITE_ONLY_NOTE} {OTHER_ACCOUNT_NOTE}"),
            None => WRITE_ONLY_NOTE.to_owned(),
        };
        let mut body = PanelBody::new(Primitive::Form(form(fields, &note, seen)));
        let not_armed = self.not_armed(kind, stored.as_ref());
        let state = if not_armed.is_some() { "not armed" } else { "armed" };
        body.tag = Some(if kind.pretended() {
            format!("pretended, {state}")
        } else {
            state.to_owned()
        });
        body.meta = stored.as_ref().map(|s| {
            let account = s.set.as_ref().map(|set| account_text(&set.account));
            let account = account.unwrap_or_else(|_| "account not known".to_owned());
            format!("{account} · changed {} by {}", s.updated_at, s.updated_by)
        });
        let pretended = kind.pretended().then(|| PRETENDED_NOTE.to_owned());
        let text: Vec<String> = pretended.into_iter().chain(not_armed).collect();
        if !text.is_empty() {
            body.banner = banner(Tone::Warn, text.join(" "));
        }
        Ok(body)
    }

    async fn save_secrets(&self, kind: &Arc<dyn Kind>, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        let kek = self.kek()?;
        let seen = seen_version(req)?;
        let stored = self.stored(kind.as_ref()).await?;
        let version = stored.as_ref().map(|s| s.version);
        if version != seen {
            return Ok(InvokeOutcome::Conflict {
                current_revision: revision(version),
            });
        }
        let set = stored.map(|s| s.set).transpose();
        let missing = match &set {
            Err(why) => why_unopened(*why),
            Ok(_) => "Enter it: a provider needs all its secrets".to_owned(),
        };
        let old = set.ok().flatten();
        let mut secrets = old.as_ref().map(|s| s.secrets.clone()).unwrap_or_default();
        let mut kept = Vec::new();
        for secret in kind.secrets() {
            match req.input.get(secret.name).map(|v| v.trim()).filter(|v| !v.is_empty()) {
                Some(value) => {
                    secrets.insert(secret.name.to_owned(), value.to_owned());
                }
                None => kept.push(secret.name),
            }
        }
        if kept.len() == kind.secrets().len() && old.is_some() {
            return Ok(field_error(kept[0], "Enter what is to be replaced"));
        }
        let errors = |fields: Vec<&str>, why: &str| {
            let errors = fields.into_iter().map(|f| (f.to_owned(), why.to_owned()));
            Ok(InvokeOutcome::FieldErrors(errors.collect()))
        };
        let absent: Vec<&str> = kept.iter().copied().filter(|f| !secrets.contains_key(*f)).collect();
        if !absent.is_empty() {
            return errors(absent, &missing);
        }
        let account = match kind.account_of(&secrets).await {
            Ok(account) => account,
            Err(NoAccount::Refused { field, why }) => return Ok(field_error(field, why)),
            Err(NoAccount::Unavailable(why)) => {
                return Err(Error::unavailable(format!(
                    "payments: {} did not tell whose key this is, so nothing was saved: {why}",
                    kind.name()
                )))
            }
        };
        if old.is_some_and(|old| old.account != account) && !kept.is_empty() {
            return errors(
                kept,
                &format!(
                    "The key is of another account or mode ({}): enter this one of it too. {OTHER_ACCOUNT_NOTE}",
                    account_text(&account)
                ),
            );
        }
        let (pool, by) = (&self.registry.pool, &req.operator);
        let set = SealedSet { account, secrets };
        let saved = save_secrets(pool, kek, kind.name(), &set, seen, by, self.registry.open_elsewhere).await;
        match saved.map_err(internal)? {
            Saved::Done => {}
            Saved::Changed => {
                let now = self.stored(kind.as_ref()).await?;
                return Ok(InvokeOutcome::Conflict {
                    current_revision: revision(now.map(|s| s.version)),
                });
            }
            Saved::StillOpen(what) => {
                return Ok(field_error(
                    kind.secrets()[0].name,
                    format!(
                        "This is {}, and {what} is still open under another one, which could then never be looked up. \
                         Wait until it has ended, or enter a key of that account.",
                        account_text(&set.account)
                    ),
                ))
            }
        }
        let what = if kind.connect(&set).is_some() {
            "is armed"
        } else {
            "cannot be used by this version yet"
        };
        Ok(done(format!(
            "Saved for {}; {} {what}",
            account_text(&set.account),
            shown(kind.as_ref())
        )))
    }

    fn manifest(&self) -> Manifest {
        let contribution = |id: String, order: i32, title: String| ContributionDecl {
            id,
            point: Point::Page(PAGE.to_owned()),
            order,
            title,
            icon: String::new(),
            min_role: Role::Viewer,
            cache_ttl_s: None,
            deadline_ms: DEFAULT_PANEL_DEADLINE_MS,
            readonly: None,
        };
        let action = |id: String, panel: String| ActionDecl {
            id,
            point: ActionPoint::PanelForm(panel),
            label: "Save".to_owned(),
            icon: String::new(),
            order: 0,
            danger: false,
            multi: false,
            min_role: Role::Admin,
            then: Then::Invoke,
            implemented: true,
            emphasis: Emphasis::Default,
            trailing_icon: false,
            icon_only: false,
            when_empty: false,
            prepare: false,
        };
        let mut contributions = vec![contribution(CURRENT.to_owned(), 0, "New payment methods".to_owned())];
        let mut actions = vec![action(CHOOSE.to_owned(), CURRENT.to_owned())];
        for (kind, order) in self.registry.kinds.iter().zip(1..) {
            let title = if kind.pretended() {
                format!("{} (takes no money)", kind.label())
            } else {
                kind.label().to_owned()
            };
            contributions.push(contribution(secrets_panel(kind.name()), order, title));
            actions.push(action(set_secrets(kind.name()), secrets_panel(kind.name())));
        }
        if self.registry.kind(crate::fake::FAKE).is_some() {
            let order = contributions.len() as i32;
            contributions.push(ContributionDecl {
                order,
                ..payouts_page::contribution()
            });
            actions.push(payouts_page::action());
        }
        let order = contributions.len() as i32;
        contributions.push(contribution(RETURNS.to_owned(), order, "Return addresses".to_owned()));
        actions.push(action(SET_RETURNS.to_owned(), RETURNS.to_owned()));
        let layout = Layout::Stack(contributions.iter().map(|c| c.id.clone()).collect());
        contributions.extend(charges_page::contributions());
        actions.extend(charges_page::actions());
        contributions.extend(schedules_page::contributions());
        actions.push(action(
            schedules_page::SET_ZONE.to_owned(),
            schedules_page::ZONE.to_owned(),
        ));
        Manifest {
            module: MODULE.to_owned(),
            sections: Vec::new(),
            entries: vec![
                charges_page::entry(),
                schedules_page::entry(),
                NavEntry {
                    section: SECTION.to_owned(),
                    id: PAGE.to_owned(),
                    label: TITLE.to_owned(),
                    icon: "coins".to_owned(),
                    order: 50,
                    page: PAGE.to_owned(),
                    counter: None,
                },
            ],
            pages: vec![
                charges_page::page(),
                schedules_page::page(),
                PageDecl {
                    id: PAGE.to_owned(),
                    title: TITLE.to_owned(),
                    subtitle:
                        "Where payment methods are saved and charged without the customer. A module with a checkout \
                           of its own, as the shop has, keeps its own providers and secrets, so a key both use is \
                           entered in both places."
                            .to_owned(),
                    head_actions: Vec::new(),
                    tiles: Vec::new(),
                    layout,
                    params: Vec::new(),
                },
            ],
            entity_kinds: Vec::new(),
            contributions,
            actions,
            search: Vec::new(),
            writes: true,
        }
    }
}

#[async_trait]
impl Provider for PaymentsAdmin {
    fn manifest(&self) -> Manifest {
        PaymentsAdmin::manifest(self)
    }

    async fn panel(&self, req: PanelQuery) -> Result<PanelBody, Error> {
        if req.contribution == CURRENT {
            return self.current_panel().await;
        }
        if req.contribution == RETURNS {
            return self.returns_panel().await;
        }
        if req.contribution == payouts_page::PANEL {
            return self.payout_panel().await;
        }
        if let Some(body) = self.charges_panel(&req).await? {
            return Ok(body);
        }
        if let Some(body) = self.schedules_panel(&req).await? {
            return Ok(body);
        }
        let kinds = &self.registry.kinds;
        match kinds.iter().find(|k| secrets_panel(k.name()) == req.contribution) {
            Some(kind) => self.secrets_form(kind).await,
            None => Err(Error::not_found(format!(
                "{MODULE} has no contribution {:?}",
                req.contribution
            ))),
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
        if req.action == CHOOSE {
            return self.choose(&req).await;
        }
        if req.action == SET_RETURNS {
            return self.set_returns(&req).await;
        }
        if req.action == payouts_page::MAKE {
            return self.make_payout(&req).await;
        }
        if req.action == schedules_page::SET_ZONE {
            return self.set_zone(&req).await;
        }
        if let Some(outcome) = self.charges_action(&req).await? {
            return Ok(outcome);
        }
        let kinds = &self.registry.kinds;
        match kinds.iter().find(|k| set_secrets(k.name()) == req.action) {
            Some(kind) => self.save_secrets(kind, &req).await,
            None => Err(Error::not_found(format!("{MODULE} has no action {:?}", req.action))),
        }
    }

    async fn prepare(&self, req: PrepareCall) -> Result<Then, Error> {
        Err(Error::not_found(format!(
            "{MODULE} prepares no action {:?}",
            req.action
        )))
    }
}

#[cfg(test)]
#[path = "admin_tests.rs"]
mod tests;

//! The form model, its field codec and the form, mode and multi-action validation rules.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::{ActionDecl, ActionPoint, DeclaredEnum, Manifest, Then, Variants, DECLARED_ENUMS};

/// The longest bound element id ([`crate::InvokeCall::item`], [`crate::PrepareCall::item`]) the portal
/// forwards, in bytes; it refuses a longer one before any provider runs, so a provider keeps
/// every item it mints within it.
pub const MAX_ITEM_BYTES: usize = 512;
/// The most elements one [`crate::InvokeCall::items`] / [`crate::PrepareCall::items`] carries: the portal
/// and [`crate::LocalFace`] refuse a larger set before the provider runs.
pub const MAX_SELECTED: usize = 25;
/// The most entity ids one [`crate::PanelQuery::refs`] carries. The portal splits a longer list
/// into calls of at most this many; [`crate::LocalFace`] refuses a longer one before the provider
/// runs.
pub const MAX_PANEL_REFS: usize = 100;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FormSpec {
    pub fields: Vec<Field>,
    pub hidden: BTreeMap<String, String>,
    pub submit_label: String,
    pub note: Option<String>,
    pub revision: Option<u64>,
    /// The modal's title; the action's label when absent. A panel form has none.
    pub title: Option<String>,
    /// The modes the form switches between, drawn as `div.seg` above its fields; empty for a
    /// form of one action. The submit runs the action of the mode the body names.
    pub modes: Vec<FormMode>,
    /// The change note the form asks for, posted as `_reason` and sent as
    /// [`crate::InvokeCall::reason`]; `ReasonReq::None` draws no input.
    pub reason: ReasonReq,
    /// The change note's label; "Reason" when absent.
    pub reason_label: Option<String>,
    /// The change note input's placeholder.
    pub reason_hint: Option<String>,
}

/// One mode of a [`FormSpec`]: its segment's label, the submit button's label while it is
/// picked, and the action the submit runs. That action is a `Then::Invoke` action of the
/// same module at the point of the form's own action ([`form_mode_errors`]); the portal draws
/// it in no menu and runs it only from the form.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FormMode {
    pub id: String,
    pub label: String,
    pub action: String,
    pub submit_label: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Field {
    pub key: String,
    pub label: String,
    pub kind: FieldKind,
    pub required: bool,
    pub help: Option<String>,
    pub default: Option<String>,
    pub readonly: bool,
    pub mono: bool,
    pub placeholder: Option<String>,
}

variants! {
    drawn;
    #[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
    pub enum FieldKind {
        String,
        Text,
        Int,
        Float,
        Bool,
        Enum(Vec<String>),
        Multi(Vec<String>),
        Json,
        Ref(String),
        Money(Vec<String>),
        Duration,
        /// Declared with no `default`: the portal fills it with the id of the form instance it
        /// draws, the id the submit sends as `InvokeCall::request_id`, and draws it read-only
        /// with no `name`. It never enters `InvokeCall::input`; a form drawn without an
        /// instance leaves it out.
        RequestId,
    }
}

variants! {
    drawn;
    /// A decoded field value; [`decode_field`] and [`encode_field`] are the one codec between
    /// a field's raw string (as carried in `InvokeCall::input` and `Field::default`) and it.
    #[derive(Clone, Debug, PartialEq)]
    pub enum FieldValue {
        Text(String),
        Int(i64),
        Float(f64),
        Bool(bool),
        Multi(Vec<String>),
        Money { amount: String, currency: String },
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FieldError {
    pub reason: String,
}

impl FieldError {
    fn new(reason: impl Into<String>) -> FieldError {
        FieldError { reason: reason.into() }
    }
}

/// Decodes `raw` as a value of `kind`. Multi is a JSON array of distinct members; Money is a
/// JSON object `{"amount": "<decimal>", "currency": "<member>"}`.
pub fn decode_field(kind: &FieldKind, raw: &str) -> Result<FieldValue, FieldError> {
    match kind {
        FieldKind::String | FieldKind::Text => Ok(FieldValue::Text(raw.to_string())),
        FieldKind::Ref(_) if raw.is_empty() => Err(FieldError::new("must not be empty")),
        FieldKind::Ref(_) => Ok(FieldValue::Text(raw.to_string())),
        FieldKind::Int => raw
            .parse()
            .map(FieldValue::Int)
            .map_err(|_| FieldError::new("must be an integer")),
        FieldKind::Float => match raw.parse::<f64>() {
            Ok(v) if v.is_finite() => Ok(FieldValue::Float(v)),
            _ => Err(FieldError::new("must be a finite number")),
        },
        FieldKind::Bool => match raw {
            "true" => Ok(FieldValue::Bool(true)),
            "false" => Ok(FieldValue::Bool(false)),
            _ => Err(FieldError::new("must be true or false")),
        },
        FieldKind::Enum(options) if options.iter().any(|o| o == raw) => Ok(FieldValue::Text(raw.to_string())),
        FieldKind::Enum(_) => Err(FieldError::new("is not one of the options")),
        FieldKind::Multi(options) => {
            let picked: Vec<String> =
                serde_json::from_str(raw).map_err(|_| FieldError::new("must be a JSON array of strings"))?;
            for (i, value) in picked.iter().enumerate() {
                if !options.contains(value) {
                    return Err(FieldError::new(format!("{value:?} is not one of the options")));
                }
                if picked[..i].contains(value) {
                    return Err(FieldError::new(format!("{value:?} is picked twice")));
                }
            }
            Ok(FieldValue::Multi(picked))
        }
        FieldKind::Json => serde_json::from_str::<serde::de::IgnoredAny>(raw)
            .map(|_| FieldValue::Text(raw.to_string()))
            .map_err(|_| FieldError::new("must be valid JSON")),
        FieldKind::Duration => duration_parts(raw).map(|_| FieldValue::Text(raw.to_string())),
        FieldKind::Money(currencies) => {
            let (amount, currency) = decode_money(raw)
                .map_err(|MoneyShapeError| FieldError::new("must be a JSON object with amount and currency"))?;
            if !is_decimal(&amount) {
                return Err(FieldError::new("amount must be a decimal number"));
            }
            if !currencies.contains(&currency) {
                return Err(FieldError::new(format!(
                    "currency {currency:?} is not one of the options"
                )));
            }
            Ok(FieldValue::Money { amount, currency })
        }
        FieldKind::RequestId => Err(FieldError::new("is filled by the portal and carries no value")),
    }
}

/// The Duration units as suffix and seconds: the one table [`decode_field`] and
/// [`duration_secs`] read.
pub(crate) const DURATION_UNITS: [(char, u64); 4] = [('s', 1), ('m', 60), ('h', 3_600), ('d', 86_400)];

/// The digits and the unit's seconds of a Duration value: ASCII digits then one unit suffix.
fn duration_parts(raw: &str) -> Result<(&str, u64), FieldError> {
    let unit = DURATION_UNITS.iter().find(|(suffix, _)| raw.ends_with(*suffix));
    match unit.map(|(suffix, secs)| (&raw[..raw.len() - suffix.len_utf8()], *secs)) {
        Some((digits, secs)) if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) => Ok((digits, secs)),
        _ => {
            let suffixes: Vec<String> = DURATION_UNITS.iter().map(|(suffix, _)| suffix.to_string()).collect();
            let (last, rest) = suffixes.split_last().expect("DURATION_UNITS is not empty");
            Err(FieldError::new(format!(
                "must be digits followed by {} or {last}",
                rest.join(", ")
            )))
        }
    }
}

/// The seconds of a Duration field value; refused as [`decode_field`] refuses it, or when the
/// seconds do not fit a `u64`.
pub fn duration_secs(raw: &str) -> Result<u64, FieldError> {
    let (digits, scale) = duration_parts(raw)?;
    digits
        .parse::<u64>()
        .ok()
        .and_then(|n| n.checked_mul(scale))
        .ok_or_else(|| FieldError::new("is too long to count in seconds"))
}

/// The raw string of `value`; `decode_field(kind, &encode_field(kind, v)) == Ok(v)` for every
/// `v` that `decode_field` can return for `kind`.
pub fn encode_field(_kind: &FieldKind, value: &FieldValue) -> String {
    match value {
        FieldValue::Text(text) => text.clone(),
        FieldValue::Int(v) => v.to_string(),
        FieldValue::Float(v) => v.to_string(),
        FieldValue::Bool(v) => v.to_string(),
        FieldValue::Multi(picked) => serde_json::to_string(picked).unwrap_or_default(),
        FieldValue::Money { amount, currency } => {
            serde_json::json!({ "amount": amount, "currency": currency }).to_string()
        }
    }
}

/// A raw Money string that is not a JSON object of exactly the string keys `amount` and
/// `currency`; each caller words its own message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MoneyShapeError;

/// The one parser of a Money field's raw string `{"amount": "<text>", "currency": "<text>"}`
/// (as [`encode_field`] writes it) into `(amount, currency)`. It checks the shape only: the
/// amount's number form and the currency's membership are the caller's rules.
pub fn decode_money(raw: &str) -> Result<(String, String), MoneyShapeError> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Raw {
        amount: String,
        currency: String,
    }
    let Raw { amount, currency } = serde_json::from_str(raw).map_err(|_| MoneyShapeError)?;
    Ok((amount, currency))
}

/// `-?[0-9]+(\.[0-9]+)?`
fn is_decimal(raw: &str) -> bool {
    let unsigned = raw.strip_prefix('-').unwrap_or(raw);
    let (whole, fraction) = match unsigned.split_once('.') {
        Some((whole, fraction)) => (whole, Some(fraction)),
        None => (unsigned, None),
    };
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    digits(whole) && fraction.is_none_or(digits)
}

/// Every reason `spec` cannot be served as a form: a field key that contains `__`, starts
/// with `_` or equals a `hidden` key, a `default` that does not decode, a
/// [`FieldKind::RequestId`] field with a `default`, or a mode with an empty or repeated id.
pub fn form_spec_errors(spec: &FormSpec) -> Vec<String> {
    let mut errors = Vec::new();
    for (i, mode) in spec.modes.iter().enumerate() {
        if mode.id.is_empty() {
            errors.push("a mode has an empty id".to_string());
        } else if spec.modes[..i].iter().any(|m| m.id == mode.id) {
            errors.push(format!("mode id {:?} is repeated", mode.id));
        }
    }
    for field in &spec.fields {
        let key = &field.key;
        if key.contains("__") || key.starts_with('_') {
            errors.push(format!("field key {key:?} contains `__` or starts with `_`"));
        }
        if spec.hidden.contains_key(key) {
            errors.push(format!("field key {key:?} is also a hidden key"));
        }
        if field.kind == FieldKind::RequestId {
            if field.default.is_some() {
                errors.push(format!(
                    "field {key:?} is a request id, which the portal fills, and declares a default"
                ));
            }
        } else if let Some(default) = &field.default {
            if let Err(e) = decode_field(&field.kind, default) {
                errors.push(format!("field {key:?} default does not decode: {}", e.reason));
            }
        }
    }
    errors
}

/// Every reason the modes of `spec`, the form of an action at `point` in `manifest`, cannot
/// be served: [`form_mode_error`] of each mode.
pub fn form_mode_errors(manifest: &Manifest, point: &ActionPoint, spec: &FormSpec) -> Vec<String> {
    spec.modes
        .iter()
        .filter_map(|mode| form_mode_error(manifest, point, mode))
        .collect()
}

/// Why `mode` of the form of an action at `point` in `manifest` cannot be served: its action
/// is not an action of `manifest`, is not `Then::Invoke`, sets `prepare` or sits at
/// another point than `point`; or, off a `PanelForm` point, no `Then::Form` of
/// `manifest` declares it as a mode ([`Manifest::is_mode_action`]), so it would draw in a
/// menu.
pub fn form_mode_error(manifest: &Manifest, point: &ActionPoint, mode: &FormMode) -> Option<String> {
    let named = format!("mode {:?} names action {:?}", mode.id, mode.action);
    let Some(action) = manifest.actions.iter().find(|a| a.id == mode.action) else {
        return Some(format!("{named}, which is not an action of this module"));
    };
    if !matches!(action.then, Then::Invoke) || action.prepare {
        return Some(format!("{named}, which is not a Then::Invoke action without prepare"));
    }
    if action.point != *point {
        return Some(format!(
            "{named}, which sits at {:?}, not at the form's point {point:?}",
            action.point
        ));
    }
    if !matches!(point, ActionPoint::PanelForm(_)) && !manifest.is_mode_action(&action.id) {
        return Some(format!("{named}, which no declared Then::Form names as a mode"));
    }
    None
}

/// Why `decl` cannot run on a set of selected rows: it sets `multi` and is not an
/// [`ActionPoint::TableRow`] action with `prepare` and `Then::Confirm` or a `Then::Form`
/// without modes. `None` for a valid decl or one without `multi`.
pub fn multi_decl_error(decl: &ActionDecl) -> Option<String> {
    if !decl.multi {
        return None;
    }
    if !matches!(decl.point, ActionPoint::TableRow(_)) {
        return Some(format!("action {:?} is multi but not a TableRow action", decl.id));
    }
    match &decl.then {
        Then::Confirm(_) => {}
        Then::Form(form) if form.modes.is_empty() => {}
        Then::Form(_) => return Some(format!("action {:?} is multi but its Then::Form has modes", decl.id)),
        _ => {
            return Some(format!(
                "action {:?} is multi but opens no Then::Confirm or Then::Form modal",
                decl.id
            ))
        }
    }
    if !decl.prepare {
        return Some(format!(
            "action {:?} is multi but not prepare, so its modal never shows the set",
            decl.id
        ));
    }
    None
}

/// Why the element set of a call to `action` of `manifest` cannot reach the provider: a
/// non-empty `items` on an action that is not a valid `multi` one ([`multi_decl_error`]),
/// both `item` and `items`, more than [`MAX_SELECTED`] items or one over [`MAX_ITEM_BYTES`].
pub(crate) fn items_refusal(
    manifest: &Manifest,
    action: &str,
    item: Option<&String>,
    items: &[String],
) -> Option<String> {
    if items.is_empty() {
        return None;
    }
    let named = format!("control-plane action {action:?} of module {:?}", manifest.module);
    let Some(decl) = manifest.actions.iter().find(|a| a.id == action).filter(|a| a.multi) else {
        return Some(format!("{named} is not multi and takes no item set"));
    };
    if let Some(error) = multi_decl_error(decl) {
        return Some(error);
    }
    if item.is_some() {
        return Some(format!("{named} got both an item and an item set"));
    }
    if items.len() > MAX_SELECTED {
        return Some(format!(
            "{named} got {} items, over the cap of {MAX_SELECTED}",
            items.len()
        ));
    }
    if items.iter().any(|i| i.len() > MAX_ITEM_BYTES) {
        return Some(format!("{named} got an item over {MAX_ITEM_BYTES} bytes"));
    }
    None
}

variants! {
    drawn;
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
    pub enum ReasonReq {
        Required,
        Optional,
        None,
    }
}

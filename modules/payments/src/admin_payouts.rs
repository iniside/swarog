//! The button of the pretended provider that makes a payout of what no payout has yet.

use super::*;
use crate::fake::FAKE;
use crate::fake_payouts::pretend;

pub(crate) const PANEL: &str = "providers.pretended-payout";
pub(crate) const MAKE: &str = "make-pretended-payout";
pub(crate) const FIELD_STRAY: &str = "stray";
const YES: &str = "yes";
const NO: &str = "no";

const NOTE: &str =
    "Puts the pretended payments and refunds that are in no payout yet, the oldest first, into one payout per \
     currency, takes a pretended fee and sends its webhook. No money moves.";

impl PaymentsAdmin {
    pub(super) async fn payout_panel(&self) -> Result<PanelBody, Error> {
        let field = Field {
            key: FIELD_STRAY.to_owned(),
            label: "Add a line that fits no order".to_owned(),
            kind: FieldKind::Enum(vec![NO.to_owned(), YES.to_owned()]),
            required: true,
            help: None,
            default: Some(NO.to_owned()),
            readonly: false,
            mono: false,
            placeholder: None,
        };
        let mut form = form(vec![field], NOTE, 0);
        form.revision = None;
        form.submit_label = "Make a pretended payout".to_owned();
        let mut body = PanelBody::new(Primitive::Form(form));
        if self.registry.armed(FAKE).await?.is_none() {
            body.banner = banner(Tone::Warn, "The pretended provider is not armed.".to_owned());
        }
        Ok(body)
    }

    pub(super) async fn make_payout(&self, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        let stray = match req.input.get(FIELD_STRAY).map(String::as_str) {
            Some(YES) => true,
            Some(NO) | None => false,
            Some(_) => return Ok(field_error(FIELD_STRAY, "Choose yes or no")),
        };
        let made = pretend(&self.registry, &[], stray).await?;
        Ok(done(match made.len() {
            0 => "Nothing is left to pay out, so no payout was made".to_owned(),
            1 => "Made one pretended payout".to_owned(),
            n => format!("Made {n} pretended payouts, one per currency"),
        }))
    }
}

pub(super) fn contribution() -> ContributionDecl {
    ContributionDecl {
        id: PANEL.to_owned(),
        point: Point::Page(super::PAGE.to_owned()),
        order: 0,
        title: "Pretended payout".to_owned(),
        icon: String::new(),
        min_role: Role::Viewer,
        cache_ttl_s: None,
        deadline_ms: DEFAULT_PANEL_DEADLINE_MS,
        readonly: None,
    }
}

pub(super) fn action() -> ActionDecl {
    ActionDecl {
        id: MAKE.to_owned(),
        point: ActionPoint::PanelForm(PANEL.to_owned()),
        label: "Make a pretended payout".to_owned(),
        icon: String::new(),
        order: 0,
        danger: false,
        multi: false,
        min_role: Role::Operator,
        then: Then::Invoke,
        implemented: true,
        emphasis: Emphasis::Default,
        trailing_icon: false,
        icon_only: false,
        when_empty: false,
        prepare: false,
    }
}

//! What an operator does to a shipment: correct its tracking number, take its parcel off the list of what needs
//! attention, and move a parcel of the pretended carrier. Each action names what the operator saw, the number or the
//! parcel, and is refused when that changed meanwhile.

use std::collections::BTreeMap;

use super::return_page::whole_table;
use super::returns::{field, field_error, form, words};
use super::shipment_page::{empty, reason_label, SEEN_SQL, SHIPMENT_KIND};
use super::*;
use crate::carrier_fake::{Click, Clicked, FakeCarrier};
use crate::parcels::lock_shipment;
use crate::service::is_uuid_text;

pub(crate) const SHIPMENT_ACTIONS: &str = "shipment.actions";
/// On a row of the queue of shipments; on the page its id has [`ON_PAGE`] before it.
pub(crate) const CORRECT_NUMBER: &str = "correct-number";
/// On a row of the list of parcels; on the page its id has [`ON_PAGE`] before it.
pub(crate) const MARK_SEEN: &str = "mark-seen";
const ON_PAGE: &str = "shipment-";
/// The number the form of a correction showed.
pub(crate) const FIELD_SEEN: &str = "seen";
const FIELD_STATE: &str = "state";

fn click_id(click: Click) -> &'static str {
    match click {
        Click::Move => "parcel-move",
        Click::FailAttempt => "parcel-fail",
        Click::SendBack => "parcel-send-back",
    }
}

fn click_label(click: Click) -> &'static str {
    match click {
        Click::Move => "Move one step",
        Click::FailAttempt => "Fail the attempt",
        Click::SendBack => "Send back",
    }
}

fn click_named(action: &str) -> Option<Click> {
    Click::ALL.into_iter().find(|c| click_id(*c) == action)
}

/// The id of an action pressed in a row or on the page, without where it was pressed.
fn plain(action: &str) -> &str {
    action
        .strip_prefix(ON_PAGE)
        .filter(|id| [CORRECT_NUMBER, MARK_SEEN].contains(id))
        .unwrap_or(action)
}

/// The fake carrier's actions are declared only with it, `seen` only with a carrier.
pub(super) fn parcel_actions(carrier_set: bool, pretended: bool) -> Vec<ActionDecl> {
    let on_page = |id: String, label: &str, icon: &str, order: i32, then: Then| ActionDecl {
        point: ActionPoint::TableRow(SHIPMENT_ACTIONS.to_string()),
        ..action(&id, label, icon, order, then)
    };
    let correct = || Then::Form(form(Vec::new(), "Correct the number"));
    let mut actions = vec![
        ActionDecl {
            prepare: true,
            ..action(CORRECT_NUMBER, "Correct the number…", "edit", 30, correct())
        },
        ActionDecl {
            prepare: true,
            ..on_page(
                format!("{ON_PAGE}{CORRECT_NUMBER}"),
                "Correct the number…",
                "edit",
                10,
                correct(),
            )
        },
    ];
    if carrier_set {
        let seen = || {
            Then::Confirm(ConfirmSpec {
                title: "Mark as seen?".to_string(),
                body: "The parcel leaves the list of what needs attention. The order stays as it is.".to_string(),
                tone: ConfirmTone::Info,
                impact: Vec::new(),
                reason: ReasonReq::None,
                reason_hint: None,
                type_to_confirm: None,
                confirm_label: "Mark as seen".to_string(),
            })
        };
        actions.push(ActionDecl {
            point: ActionPoint::TableRow(PARCELS.to_string()),
            ..action(MARK_SEEN, "Mark as seen", "check", 10, seen())
        });
        actions.push(on_page(
            format!("{ON_PAGE}{MARK_SEEN}"),
            "Mark as seen",
            "check",
            20,
            seen(),
        ));
    }
    if pretended {
        actions.extend(
            Click::ALL
                .into_iter()
                .zip([30, 40, 50])
                .map(|(click, order)| ActionDecl {
                    prepare: true,
                    ..on_page(
                        click_id(click).to_string(),
                        click_label(click),
                        "send",
                        order,
                        Then::Form(form(Vec::new(), click_label(click))),
                    )
                }),
        );
    }
    actions
}

fn action_row(what: &str, now: Cell, item: &str, actions: Vec<String>) -> Row {
    Row {
        entity: None,
        cells: vec![text(CellKind::Text, what), now],
        highlight: false,
        item: Some(item.to_string()),
        actions,
    }
}

/// An action pressed on the page of a shipment is about that shipment.
fn on_its_page(req: &InvokeCall, order_id: &str) -> Result<(), Error> {
    if req
        .entity
        .as_ref()
        .is_some_and(|e| e.kind == SHIPMENT_KIND && e.id != order_id)
    {
        return Err(Error::invalid("shipping: the action names another shipment"));
    }
    Ok(())
}

impl ShippingAdmin {
    /// The order of the parcel an action names, `None` when the id names none.
    async fn parcel_order(&self, parcel_id: &str) -> Result<Option<String>, Error> {
        if !is_uuid_text(parcel_id) {
            return Ok(None);
        }
        sqlx::query_scalar("SELECT order_id FROM shipping.parcels WHERE id = $1")
            .bind(parcel_id)
            .fetch_optional(&self.svc.pool)
            .await
            .map_err(internal)
    }

    fn pretended(&self) -> Result<&FakeCarrier, Error> {
        self.svc
            .carrier
            .fake()
            .ok_or_else(|| Error::conflict("shipping: the pretended carrier is not set"))
    }

    pub(super) async fn shipment_actions(&self, req: &PanelQuery) -> Result<PanelBody, Error> {
        let s = self.shown_shipment(req).await?;
        let mut rows = Vec::new();
        if !s.user_gone && s.status == "shipped" {
            let number = if s.tracking.is_empty() {
                dash()
            } else {
                text(CellKind::Mono, s.tracking.clone())
            };
            let correct = vec![format!("{ON_PAGE}{CORRECT_NUMBER}")];
            rows.push(action_row("Tracking number", number, &s.order_id, correct));
        }
        if let Some(p) = self.parcel_of(&s).await? {
            if let Some(reason) = p
                .reason
                .as_deref()
                .filter(|_| p.waits && self.svc.carrier.name().is_some())
            {
                let why = toned(CellKind::Badge, reason_label(reason), Some(Tone::Err));
                rows.push(action_row(
                    "Needs attention",
                    why,
                    &p.id,
                    vec![format!("{ON_PAGE}{MARK_SEEN}")],
                ));
            }
            if let Some(fake) = self.svc.carrier.fake() {
                if let Some(look) = fake.look(&p.id).await? {
                    let now = text(CellKind::Text, words(look.state.text()));
                    let fits = look.fits.into_iter().map(|c| click_id(c).to_string()).collect();
                    rows.push(action_row("At the pretended carrier", now, &p.id, fits));
                }
            }
        }
        if rows.is_empty() {
            return Ok(empty("Nothing to do", "No action fits this shipment now."));
        }
        let columns = vec![
            column("what", "What", CellKind::Text, Align::Left),
            column("now", "Now", CellKind::Text, Align::Left),
        ];
        Ok(whole_table(columns, rows, None))
    }

    /// The form of an action of this file; `None` for another.
    pub(super) async fn parcel_form(&self, action: &str, item: Option<&str>) -> Option<Result<FormSpec, Error>> {
        if plain(action) == CORRECT_NUMBER {
            return Some(self.correct_form(item).await);
        }
        match click_named(action) {
            Some(click) => Some(self.click_form(click, item).await),
            None => None,
        }
    }

    async fn correct_form(&self, item: Option<&str>) -> Result<FormSpec, Error> {
        let order_id = order_item(item)?;
        let row: Option<(String, String)> =
            sqlx::query_as("SELECT status, tracking FROM shipping.shipments WHERE order_id = $1")
                .bind(order_id)
                .fetch_optional(&self.svc.pool)
                .await
                .map_err(internal)?;
        let (status, tracking) = row.ok_or_else(|| Error::not_found("shipping: no such shipment"))?;
        if status != "shipped" {
            return Err(Error::conflict(format!(
                "shipping: the shipment is {status} now; reload the page"
            )));
        }
        let mut spec = mark_shipped_form();
        spec.title = Some("Correct the number".to_string());
        spec.submit_label = "Correct the number".to_string();
        spec.hidden = BTreeMap::from([(FIELD_SEEN.to_string(), tracking.clone())]);
        for number in &mut spec.fields {
            number.default = Some(tracking.clone());
        }
        Ok(spec)
    }

    async fn click_form(&self, click: Click, item: Option<&str>) -> Result<FormSpec, Error> {
        let parcel_id = order_item(item)?;
        let look = self
            .pretended()?
            .look(parcel_id)
            .await?
            .filter(|l| l.fits.contains(&click));
        let look =
            look.ok_or_else(|| Error::conflict("shipping: this does not fit the parcel any more; reload the page"))?;
        let now = Field {
            readonly: true,
            default: Some(words(look.state.text())),
            ..field(FIELD_STATE, "The parcel is", FieldKind::String)
        };
        Ok(FormSpec {
            revision: Some(look.steps as u64),
            title: Some(click_label(click).to_string()),
            note: Some(
                "Only the pretended carrier moves. The order learns of it as of any answer of a carrier.".to_string(),
            ),
            ..form(vec![now], click_label(click))
        })
    }

    /// The answer to an action of this file; `None` for another.
    pub(super) async fn parcel_invoke(&self, req: &InvokeCall) -> Option<Result<InvokeOutcome, Error>> {
        match plain(&req.action) {
            CORRECT_NUMBER => Some(self.correct(req).await),
            MARK_SEEN => Some(self.mark_seen(req).await),
            other => match click_named(other) {
                Some(click) => Some(self.click(click, req).await),
                None => None,
            },
        }
    }

    async fn correct(&self, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        let order_id = order_item(req.item.as_deref())?;
        on_its_page(req, order_id)?;
        let seen = req
            .input
            .get(FIELD_SEEN)
            .ok_or_else(|| Error::invalid("shipping: the form carries no number"))?;
        let tracking = req.input.get(FIELD_TRACKING).map_or("", |t| t.trim());
        if tracking.is_empty() {
            return Ok(field_error(FIELD_TRACKING, "A tracking number is needed."));
        }
        if tracking == seen {
            return Ok(field_error(FIELD_TRACKING, "That is the number the shipment has."));
        }
        let key = idempotency_key(req)?;
        self.svc.correct_number(order_id, seen, tracking, &key).await?;
        Ok(done(format!("The number of {order_id} is corrected")))
    }

    async fn mark_seen(&self, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        if self.svc.carrier.name().is_none() {
            return Err(Error::conflict("shipping: no carrier is set"));
        }
        let parcel_id = order_item(req.item.as_deref())?;
        let gone = || Error::conflict("shipping: the parcel is gone; reload the page");
        let order_id = self.parcel_order(parcel_id).await?.ok_or_else(gone)?;
        on_its_page(req, &order_id)?;
        let mut tx = self.svc.pool.begin().await.map_err(internal)?;
        lock_shipment(&mut tx, &order_id).await.map_err(internal)?;
        let marked = sqlx::query(SEEN_SQL)
            .bind(parcel_id)
            .bind(&req.operator)
            .execute(&mut *tx)
            .await
            .map_err(internal)?;
        if marked.rows_affected() == 1 {
            tx.commit().await.map_err(internal)?;
            return Ok(done("Marked as seen"));
        }
        let seen_by: Option<String> = sqlx::query_scalar("SELECT seen_by FROM shipping.parcels WHERE id = $1")
            .bind(parcel_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(internal)?
            .flatten();
        match seen_by {
            Some(login) => Ok(InvokeOutcome::NoOp {
                message: format!("{login} marked it as seen already"),
            }),
            None => Err(Error::conflict(
                "shipping: the parcel does not wait any more; reload the page",
            )),
        }
    }

    async fn click(&self, click: Click, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        let fake = self.pretended()?;
        let parcel_id = order_item(req.item.as_deref())?;
        let seen = req
            .expected_revision
            .and_then(|r| usize::try_from(r).ok())
            .ok_or_else(|| Error::invalid("shipping: the form carries no revision"))?;
        let closed = || InvokeOutcome::NoOp {
            message: "Nobody asks about this parcel any more".to_string(),
        };
        let Some(order_id) = self.parcel_order(parcel_id).await? else {
            return Ok(closed());
        };
        on_its_page(req, &order_id)?;
        Ok(match fake.click(parcel_id, click, seen).await? {
            Clicked::Moved(state) => done(format!("The parcel is {}", words(state.text()))),
            Clicked::Changed(steps) => InvokeOutcome::Conflict {
                current_revision: steps as u64,
            },
            Clicked::NotNow(state) => InvokeOutcome::NoOp {
                message: format!("This does not fit a parcel that is {}", words(state.text())),
            },
            Clicked::Closed => closed(),
        })
    }
}

#[cfg(test)]
#[path = "admin_parcel_actions_tests.rs"]
mod tests;

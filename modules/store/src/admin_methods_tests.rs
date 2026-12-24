use super::*;
use crate::admin::tests::{admin, call, prepare_call, query, table};
use crate::payment_methods::tests::{watch, Kit, PLAIN};

async fn invoke(a: &StoreAdmin, provider: &str, revision: u64, choice: &str) -> InvokeOutcome {
    let mut req = call(CHANGE_METHOD_CHOICE, Some(provider), &[(FIELD_METHOD_CHOICE, choice)]);
    req.expected_revision = Some(revision);
    a.invoke(req).await.unwrap()
}

async fn opened(a: &StoreAdmin, provider: &str) -> FormSpec {
    match a.prepare(prepare_call(CHANGE_METHOD_CHOICE, provider)).await.unwrap() {
        Then::Form(form) => form,
        other => panic!("expected a form, got {other:?}"),
    }
}

/// Each row's provider, its switch and whether it offers the action.
async fn rows(a: &StoreAdmin) -> Vec<(String, String, bool)> {
    let shown = table(a.panel(query(METHOD_CHOICES, None, None)).await.unwrap());
    let row = |r: Row| {
        (
            r.cells[0].value.clone(),
            r.cells[1].value.clone(),
            !r.actions.is_empty(),
        )
    };
    shown.rows.into_iter().map(row).collect()
}

fn refused(outcome: InvokeOutcome) -> String {
    match outcome {
        InvokeOutcome::FieldErrors(mut errors) => errors.remove(FIELD_METHOD_CHOICE).unwrap(),
        other => panic!("expected a refusal on the field, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_switch_is_changed_from_the_revision_shown_and_only_where_a_payment_can_be_restricted() {
    let Some(k) = Kit::new().await else { return };
    watch(k.svc(), &k.fake, PLAIN);
    let a = admin(k.svc(), &k.pool, None);
    let row = |p: &str, state: &str, action| (p.to_string(), state.to_string(), action);
    assert_eq!(rows(&a).await, [row(FAKE, "off", true), row(PLAIN, "—", false)]);

    let form = opened(&a, FAKE).await;
    assert_eq!(
        (form.revision, form.fields[0].default.as_deref()),
        (Some(0), Some("Off"))
    );
    assert!(matches!(invoke(&a, FAKE, 0, "On").await, InvokeOutcome::Ok { .. }));
    assert_eq!(rows(&a).await[0], row(FAKE, "on", true));
    let form = opened(&a, FAKE).await;
    assert_eq!(
        (form.revision, form.fields[0].default.as_deref()),
        (Some(1), Some("On"))
    );

    let late = invoke(&a, FAKE, 0, "Off").await;
    assert_eq!(late, InvokeOutcome::Conflict { current_revision: 1 });
    assert_eq!(refused(invoke(&a, FAKE, 1, "Maybe").await), "choose on or off");
    assert!(refused(invoke(&a, PLAIN, 0, "On").await).contains("offers no choice"));
    assert!(a.prepare(prepare_call(CHANGE_METHOD_CHOICE, PLAIN)).await.is_err());
    assert_eq!(
        rows(&a).await[0],
        row(FAKE, "on", true),
        "a refused save changes nothing"
    );

    assert!(matches!(invoke(&a, FAKE, 1, "Off").await, InvokeOutcome::Ok { .. }));
    assert_eq!(rows(&a).await[0], row(FAKE, "off", true));
    k.close().await;
}

/// The lines under the payment cell of the paid order.
async fn payment_lines(a: &StoreAdmin, order_id: &str) -> Vec<String> {
    let body = a.panel(query(ORDERS, Some(order_id), Some("paid"))).await.unwrap();
    let Primitive::WorkQueue(queue) = body.primitive else {
        panic!("expected a work queue");
    };
    let item = queue
        .items
        .into_iter()
        .find(|i| i.id == order_id)
        .expect("a paid order");
    let cell = item
        .cells
        .into_iter()
        .find(|c| c.kind == CellKind::Ref)
        .expect("a payment");
    cell.more.into_iter().map(|c| c.value).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_queue_names_how_a_paid_order_was_paid_when_the_provider_told() {
    let Some(k) = Kit::new().await else { return };
    let a = admin(k.svc(), &k.pool, None);
    let untold = k.placed().await;
    let session = k.press(&untold, None).await.unwrap();
    let hook = k.pay(&session).await;
    k.deliver(&hook).await;
    assert!(payment_lines(&a, &untold.id).await.is_empty());

    assert!(matches!(invoke(&a, FAKE, 0, "On").await, InvokeOutcome::Ok { .. }));
    for (method, line) in [("card", "paid by card"), ("blik", "paid by BLIK")] {
        let p = k.placed().await;
        let session = k.press(&p, Some(method)).await.unwrap();
        let hook = k.pay(&session).await;
        k.deliver(&hook).await;
        assert_eq!(payment_lines(&a, &p.id).await, [line]);
    }
    k.close().await;
}

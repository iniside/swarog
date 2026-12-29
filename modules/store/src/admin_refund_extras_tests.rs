use controlplane::form_spec_errors;
use serde_json::json;

use super::*;
use crate::admin::refunds::{FIELD_SUM, PARTIALS};
use crate::admin::tests::{admin, call, prepare_call, query, table};
use crate::extra_offers::tests::put;
use crate::order_delivery::tests::PRICE;
use crate::order_extras::read_tests::kit;
use crate::order_tests::{line, payment, user};
use crate::quote::extras_tests::{extra, on, with};
use crate::tests::unique;

fn typed(amount: &str, currency: &str) -> String {
    json!({ "amount": amount, "currency": currency }).to_string()
}

async fn actions(a: &StoreAdmin, order_id: &str) -> Vec<String> {
    let body = a.panel(query(ORDERS, Some(order_id), Some("paid"))).await.unwrap();
    let Primitive::WorkQueue(mut q) = body.primitive else {
        panic!("expected a work queue");
    };
    let item = q.items.remove(0);
    assert_eq!(
        item.entity.is_some(),
        !item.actions.is_empty(),
        "the audit names the order"
    );
    item.actions
}

#[tokio::test(flavor = "multi_thread")]
async fn the_first_refund_of_an_order_with_extras_says_its_part_for_them() {
    let Some(k) = kit().await else { return };
    let svc = k.s.svc();
    let a = admin(svc, &k.pool, None);
    let knife = k.product("knife", 4_000, None).await;
    put(svc, "engraving", None, &on(4_900)).await;
    let engraved = [with(&knife, 1, &[extra("engraving", Some("Ala"))])];
    let o = k.buy(&user(), &k.shown(&engraved).await).await.unwrap();
    let plain = k.buy(&user(), &k.shown(&[line(&knife, 1)]).await).await.unwrap();
    for order in [&o, &plain] {
        svc.mark_paid(payment(order)).await.unwrap();
    }
    assert_eq!(actions(&a, &o.id).await, [REFUND_ORDER_AMOUNT]);
    assert!(actions(&a, &plain.id).await.is_empty());
    let err = a
        .prepare(prepare_call(REFUND_ORDER_AMOUNT, &plain.id))
        .await
        .unwrap_err();
    assert_eq!(err.status, Status::Conflict);

    let Then::Form(spec) = a.prepare(prepare_call(REFUND_ORDER_AMOUNT, &o.id)).await.unwrap() else {
        panic!("the refund of an amount opens a form");
    };
    assert_eq!(form_spec_errors(&spec), Vec::<String>::new());
    let field = spec.fields.iter().find(|f| f.key == FIELD_EXTRAS).unwrap();
    assert!(field.help.as_deref().unwrap().contains(&money(4_900, &o.currency)));
    assert!(spec.note.as_deref().unwrap().contains("text: Ala"));
    let posted = format!("{:?}{:?}", spec.fields, spec.hidden);
    assert!(!posted.contains("Ala"), "a text is no input: {posted}");

    let form = unique("form:");
    let submit = |action: &str, item: &str, form: &str, extras: Option<String>| {
        let mut req = call(action, Some(item), &[(FIELD_SUM, &typed("50", &o.currency))]);
        req.input
            .extend(extras.map(|extras| (FIELD_EXTRAS.to_string(), extras)));
        req.request_id = Some(form.into());
        a.invoke(req)
    };
    let wrong = [
        None,
        Some(typed("", &o.currency)),
        Some(typed("-1", &o.currency)),
        Some(typed("50.01", &o.currency)),
        Some(typed("1", "EUR")),
    ];
    for extras in wrong {
        let out = submit(REFUND_ORDER_AMOUNT, &o.id, &form, extras.clone()).await.unwrap();
        let InvokeOutcome::FieldErrors(errors) = out else {
            panic!("{extras:?}: {out:?}");
        };
        assert!(errors.contains_key(FIELD_EXTRAS), "{extras:?}: {errors:?}");
    }
    let extras = Some(typed("49", &o.currency));
    let first = submit(REFUND_ORDER_AMOUNT, &o.id, &form, extras.clone()).await.unwrap();
    assert!(matches!(first, InvokeOutcome::Ok { .. }), "{first:?}");
    assert_eq!(submit(REFUND_ORDER_AMOUNT, &o.id, &form, extras).await.unwrap(), first);
    assert!(
        actions(&a, &o.id).await.is_empty(),
        "the refund itself offers the next one"
    );

    let rows = table(a.panel(query(PARTIALS, Some(&o.id), None)).await.unwrap()).rows;
    assert_eq!(rows.len(), 1);
    let refund = rows[0].item.clone().unwrap();
    let zero = Some(typed("0", &o.currency));
    let goods = submit(REFUND_AMOUNT, &refund, &unique("form:"), zero).await.unwrap();
    assert!(matches!(goods, InvokeOutcome::Ok { .. }), "{goods:?}");
    let kept: Vec<(i64, i64, bool)> = sqlx::query_as(
        "SELECT r.lines_amount, x.extras_amount, x.said FROM store.partial_refunds r \
           JOIN store.partial_refund_extras x ON x.refund_id = r.id ORDER BY r.created_at",
    )
    .fetch_all(&k.pool)
    .await
    .unwrap();
    assert_eq!(kept, [(5_000, 4_900, true), (5_000, 0, true)], "of {}", 8_900 + PRICE);
    k.close().await;
}

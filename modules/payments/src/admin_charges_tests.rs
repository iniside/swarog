use paymentsapi::Charges;
use testdb::test_pool;

use super::*;
use crate::border::{ChargeState, HeldCharge};
use crate::charges::tests::held;
use crate::charges::tests::support::{world, World};
use crate::pretended::Card;

fn page(w: &World) -> PaymentsAdmin {
    PaymentsAdmin::new(w.charging.registry.clone(), w.charging.clone())
}

async fn rows(admin: &PaymentsAdmin, contribution: &str, search: Option<&str>) -> Vec<TableRow> {
    let query = PanelQuery {
        module: MODULE.into(),
        contribution: contribution.into(),
        entity: None,
        search: search.map(str::to_owned),
        cursor: None,
        before: None,
        queue_state: None,
        range: None,
        params: BTreeMap::new(),
        refs: Vec::new(),
    };
    match admin.panel(query).await.unwrap().primitive {
        Primitive::DataTable(table) => table.rows,
        other => panic!("{other:?}"),
    }
}

async fn invoke(admin: &PaymentsAdmin, action: &str, item: &str, reason: Option<&str>) -> Result<InvokeOutcome, Error> {
    let call = InvokeCall {
        module: MODULE.into(),
        action: action.into(),
        entity: None,
        input: BTreeMap::new(),
        expected_revision: None,
        reason: reason.map(str::to_owned),
        operator: "ann".into(),
        item: Some(item.into()),
        items: Vec::new(),
        request_id: None,
    };
    admin.invoke(call).await
}

fn is_done(outcome: &InvokeOutcome) -> bool {
    matches!(outcome, InvokeOutcome::Ok { .. })
}

/// Each charge offers what is safe now, one that needs the operator comes before newer ones, and an action on what was
/// seen before does nothing.
#[tokio::test]
async fn a_charge_is_shown_with_what_can_be_done_to_it() {
    let Some(pool) = test_pool().await else { return };
    let mut w = world(&pool, Card::LostUnmade).await;
    let admin = page(&w);
    w.charge("lost").await;
    w.run().await;
    w.later(23).await;
    w.run().await;
    w.method = w.save_card(Card::NeedsCustomer).await;
    w.charge("asked").await;
    w.run().await;
    let person = w.user.clone();
    let mine = async || rows(&admin, CHARGES, Some(&person)).await;
    let find = |rows: &[TableRow], key: &str| -> TableRow {
        let name = format!("{} {key}", w.name);
        rows.iter()
            .find(|r| r.cells[0].value == name)
            .expect("the charge is listed")
            .clone()
    };

    assert!(!rows(&admin, CHARGES, None).await.is_empty());
    let shown = mine().await;
    let (lost, asked) = (find(&shown, "lost"), find(&shown, "asked"));
    assert!(
        lost.highlight && lost.cells[2].value.contains("no payment is found"),
        "{lost:?}"
    );
    assert_eq!(lost.actions, [LOOK_AGAIN, CANCEL], "a request can still be on its way");
    assert_eq!(
        (asked.highlight, asked.actions),
        (false, vec![LOOK_AGAIN.to_owned(), CANCEL.to_owned()])
    );
    let place = |key| shown.iter().position(|r| r.item == find(&shown, key).item);
    assert!(place("lost") < place("asked"));

    let item = asked.item.unwrap();
    assert!(is_done(&invoke(&admin, CANCEL, &item, None).await.unwrap()));
    let again = invoke(&admin, CANCEL, &item, None).await.unwrap();
    assert!(
        matches!(again, InvokeOutcome::NoOp { .. }),
        "it is not as it was seen: {again:?}"
    );
    w.run().await;
    let asked = find(&mine().await, "asked");
    assert_eq!((asked.cells[1].value.as_str(), asked.actions.len()), ("cancelled", 0));

    w.later(1).await;
    let lost = find(&mine().await, "lost");
    assert_eq!(lost.actions, [LOOK_AGAIN, CANCEL, END]);
    let item = lost.item.unwrap();
    assert!(is_done(&invoke(&admin, LOOK_AGAIN, &item, None).await.unwrap()));
    for reason in [None, Some(" "), Some("x".repeat(MAX_REASON_BYTES + 1).as_str())] {
        assert!(invoke(&admin, END, &item, reason).await.is_err());
    }
    assert!(is_done(
        &invoke(&admin, END, &item, Some("asked the bank")).await.unwrap()
    ));
    let lost = find(&mine().await, "lost");
    assert!(lost.cells[2].value.contains("Ended by ann.") && lost.cells[2].value.contains("asked the bank"));
}

/// A payment of another amount under the mark: the operator has to have seen it to end the charge, and sees it afterwards.
#[tokio::test]
async fn a_payment_of_another_amount_is_shown_before_and_after_the_end() {
    let Some(pool) = test_pool().await else { return };
    let w = world(&pool, Card::LostUnmade).await;
    let admin = page(&w);
    let charge = w.charge("k").await;
    w.run().await;
    w.later(24).await;
    w.run().await;
    let row = async || rows(&admin, CHARGES, Some(&charge.id)).await.remove(0);
    let before = row().await.item.unwrap();
    w.webhook(&HeldCharge {
        payment_ref: "other".into(),
        charge_id: Some(charge.id.clone()),
        amount: 1,
        currency: "PLN".into(),
        state: ChargeState::Succeeded,
    })
    .await;
    assert_eq!(w.give_facts().await, 1);
    let ended = invoke(&admin, END, &before, Some("closed")).await.unwrap();
    assert!(matches!(ended, InvokeOutcome::NoOp { .. }), "{ended:?}");
    let shown = row().await;
    assert!(
        shown.cells[2]
            .value
            .contains("the payment other of 0.01 PLN under its mark"),
        "{shown:?}"
    );
    let ended = invoke(&admin, END, &shown.item.unwrap(), Some("closed")).await.unwrap();
    assert!(is_done(&ended), "{ended:?}");
    assert_eq!(w.give_facts().await, 1);
    let shown = row().await;
    assert!(
        shown.cells[2]
            .value
            .contains("the payment other of 0.01 PLN beside its end"),
        "{shown:?}"
    );
    let all = rows(&admin, CHARGES, None).await;
    assert!(
        all.iter().any(|r| r.item == shown.item),
        "it is on the list without a search"
    );
}

/// The word of a webhook is offered while a lookup fails, and what goes back is shown and ended by hand.
#[tokio::test]
async fn a_told_payment_is_taken_and_its_refund_ended() {
    let Some(pool) = test_pool().await else { return };
    let w = world(&pool, Card::LostMade).await;
    let admin = page(&w);
    let charge = w.charge("k").await;
    w.run().await;
    let paid = held(&w, &charge).await;
    w.provider.away.store(true, std::sync::atomic::Ordering::SeqCst);
    w.webhook(&paid).await;
    w.run_again().await;
    let row = async || rows(&admin, CHARGES, Some(&charge.id)).await.remove(0);
    let shown = row().await;
    assert_eq!(shown.actions, [LOOK_AGAIN, CANCEL, TAKE_WORD]);
    let item = shown.item.unwrap();
    assert!(invoke(&admin, TAKE_WORD, &item, None).await.is_err());
    assert!(is_done(
        &invoke(&admin, TAKE_WORD, &item, Some("closed")).await.unwrap()
    ));

    let asked = w.charging.refund_charge(w.name.into(), "k".into(), "r".into(), 500);
    let paymentsapi::RefundAnswer::Refund(refund) = asked.await.unwrap() else {
        panic!()
    };
    sqlx::query("UPDATE payments.refunds SET created_at = '2001-01-01' WHERE id = $1")
        .bind(&refund.id)
        .execute(&pool)
        .await
        .unwrap();
    let shown = row().await;
    assert_eq!(
        (shown.cells[1].value.as_str(), &shown.actions[..]),
        ("succeeded", &[LOOK_AGAIN.to_owned()][..])
    );
    assert!(
        shown.cells[2].value.contains("A refund of 5.00 PLN under r waits."),
        "{shown:?}"
    );
    let open = async || {
        let open = rows(&admin, refunds_page::REFUNDS, None).await;
        open.into_iter().find(|r| r.item.as_deref() == Some(&refund.id))
    };
    assert_eq!(open().await.expect("it is open").actions, [refunds_page::END_REFUND]);
    let end = invoke(&admin, refunds_page::END_REFUND, &refund.id, Some("closed"));
    assert!(is_done(&end.await.unwrap()));
    assert!(open().await.is_none());

    // Nothing waits any more, so another account can take the place: what is open there is not known from then on.
    assert_eq!(w.save_key("b", Some(1)).await, Saved::Done);
    let shown = row().await;
    assert!(
        shown.actions.is_empty() && shown.cells[2].value.contains("account was replaced"),
        "{shown:?}"
    );
}

/// With no key and so no provider armed the list is there, and a removal is given up with the warning.
#[tokio::test]
async fn a_removal_is_given_up_without_a_provider() {
    let Some(pool) = test_pool().await else { return };
    let w = world(&pool, Card::Good).await;
    w.remove_method().await;
    // Asked for most often, so it is on the list whatever other tests have left.
    sqlx::query("INSERT INTO payments.removal_tries (id, tries) VALUES ($1, 2000000000)")
        .bind(&w.method)
        .execute(&pool)
        .await
        .unwrap();
    let registry = Arc::new(Registry::built_in(pool.clone(), None));
    let charging = Charging::new(registry.clone(), Arc::new(bus::Bus::new()));
    let admin = PaymentsAdmin::new(registry, Arc::new(charging));
    let find = async || {
        let open = rows(&admin, REMOVALS, None).await;
        open.into_iter().find(|r| r.item.as_deref() == Some(&w.method))
    };
    assert_eq!(find().await.expect("it is open").actions, [GIVE_UP]);
    assert!(
        invoke(&admin, GIVE_UP, &w.method, None).await.is_err(),
        "a reason is needed"
    );
    assert!(find().await.is_some());
    let given_up = invoke(&admin, GIVE_UP, &w.method, Some("closed")).await.unwrap();
    assert!(
        matches!(&given_up, InvokeOutcome::Ok { message, .. } if message.contains("may remain at the provider")),
        "{given_up:?}"
    );
    assert!(find().await.is_none());
    let warned = actions().into_iter().find(|a| a.id == GIVE_UP).unwrap();
    assert!(matches!(warned.then, Then::Confirm(c) if c.body.contains("may remain")));
}

/// A page that needs the operator says why, without the email; the charge of a paid one says where it was paid.
#[tokio::test]
async fn a_payment_page_is_shown_until_it_is_a_charge() {
    let Some(pool) = test_pool().await else { return };
    let w = world(&pool, Card::Good).await;
    let admin = page(&w);
    let id: String = sqlx::query_scalar(
        "INSERT INTO payments.pages (caller, key, user_id, amount, currency, title, email, language, provider, account, mode, \
           state, page_ref, expires_at, next_ask_at, attention) \
         VALUES ($1, 'k', $2, 1299, 'PLN', 'Gift card', 'ann@mail.example', 'en', $1, 'a', 'test', 'open', 'r', now(), now(), \
           'other_payment') RETURNING id",
    )
    .bind(w.name)
    .bind(&w.user)
    .fetch_one(&pool)
    .await
    .unwrap();
    let shown = async || {
        let rows = rows(&admin, pages_page::PAGES, None).await;
        rows.into_iter().find(|r| r.item.as_ref() == Some(&id))
    };
    let row = shown().await.expect("the page is listed");
    assert_eq!(
        (row.highlight, row.actions),
        (true, vec![pages_page::SETTLE.to_owned()])
    );
    assert!(row.cells[2].value.contains("not with what it asked for"));
    assert!(!format!("{:?}", row.cells).contains("ann@mail.example"));
    let too_long = "UPDATE payments.pages SET attention = 'too_long' WHERE id = $1";
    sqlx::query(too_long).bind(&id).execute(&pool).await.unwrap();
    assert!(shown().await.unwrap().actions.is_empty(), "it is not known to be paid");
    let settled = invoke(&admin, pages_page::SETTLE, &id, None).await.unwrap();
    assert!(matches!(settled, InvokeOutcome::NoOp { .. }), "{settled:?}");
    let settle = actions().into_iter().find(|a| a.id == pages_page::SETTLE).unwrap();
    assert_eq!(settle.min_role, Role::Operator);

    sqlx::query("SELECT payments.page_paid($1, $1)")
        .bind(&id)
        .execute(&pool)
        .await
        .unwrap();
    assert!(shown().await.is_none());
    let charges = rows(&admin, CHARGES, Some(&w.user)).await;
    assert!(charges[0].cells[2].value.contains("Paid on a page"), "{charges:?}");

    let taken: String = sqlx::query_scalar(
        "INSERT INTO payments.pages (caller, key, user_id, amount, currency, title, language, provider, account, mode, state, \
           page_ref, expires_at, next_ask_at, attention) \
         VALUES ($1, 'taken', $2, 1299, 'PLN', 'Gift card', 'en', $1, 'a', 'test', 'open', 'r2', now(), now(), 'key_taken') \
         RETURNING id",
    )
    .bind(w.name)
    .bind(&w.user)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(is_done(
        &invoke(&admin, pages_page::SETTLE, &taken, None).await.unwrap()
    ));
    let rows = rows(&admin, pages_page::PAGES, None).await;
    assert!(rows.iter().all(|r| r.item.as_ref() != Some(&taken)));
}

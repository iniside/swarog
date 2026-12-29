use opsapi::{Identity, Status};
use shippingapi::{OrderReturn, ReturnState};
use sqlx::PgPool;
use testdb::test_pool;

use super::*;
use crate::admin::return_page::tests::rows;
use crate::projection;
use crate::returns_tests::{ask, delivered, put, read, wait_blocked_by, withdraw};
use crate::service::lock_user;
use crate::tests::{cleanup, kit, uid, user, wait_parked, Kit, DB_LOCK};

const STATES: [&str; 9] = [
    "requested",
    "accepted",
    "received",
    "refund_asked",
    "refunded",
    "rejected",
    "withdrawn",
    "closed",
    "stopped",
];

fn query(search: &str, tab: Option<&str>) -> PanelQuery {
    PanelQuery {
        module: MODULE.into(),
        contribution: RETURNS.into(),
        entity: None,
        search: Some(search.into()),
        cursor: None,
        before: None,
        queue_state: tab.map(String::from),
        range: None,
        params: BTreeMap::new(),
        refs: Vec::new(),
    }
}

async fn listed(a: &ShippingAdmin, id: &str, tab: &str) -> Vec<QueueItem> {
    match a.panel(query(id, Some(tab))).await.unwrap().primitive {
        Primitive::WorkQueue(q) => q.items,
        other => panic!("expected a work queue, got {other:?}"),
    }
}

/// The form of a move as the portal opens it.
async fn form_of(a: &ShippingAdmin, what: ReturnMove, id: &str) -> Result<FormSpec, Error> {
    let call = PrepareCall {
        module: MODULE.into(),
        action: action_of(what).into(),
        entity: None,
        item: Some(id.into()),
        items: Vec::new(),
        operator: "ola".into(),
    };
    a.prepare(call).await.map(|then| match then {
        Then::Form(form) => form,
        other => panic!("expected a form, got {other:?}"),
    })
}

fn press(what: ReturnMove, id: &str, state: &str, changes: u64, words: Option<&str>) -> InvokeCall {
    let mut input = BTreeMap::from([(FIELD_STATE.to_string(), state.to_string())]);
    input.extend(words.map(|w| (FIELD_TEXT.to_string(), w.to_string())));
    InvokeCall {
        module: MODULE.into(),
        action: action_of(what).into(),
        entity: Some(EntityRef {
            kind: RETURN_KIND.into(),
            id: id.into(),
        }),
        input,
        expected_revision: Some(changes),
        reason: None,
        operator: "ola".into(),
        item: Some(id.into()),
        items: Vec::new(),
        request_id: Some("r1".into()),
    }
}

async fn state_of(pool: &PgPool, id: &str) -> (String, i32) {
    sqlx::query_as("SELECT state, changes FROM shipping.returns WHERE id = $1")
        .bind(id)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// The newest change of a return: its state, who made it, the operator, the cause and the text.
async fn newest(pool: &PgPool, id: &str) -> (String, String, Option<String>, Option<String>, Option<String>) {
    sqlx::query_as(
        "SELECT c.state, c.made_by, c.operator, c.cause, t.text FROM shipping.return_changes c \
           LEFT JOIN shipping.return_texts t ON t.return_id = c.return_id AND t.seq = c.seq \
          WHERE c.return_id = $1 ORDER BY c.seq DESC LIMIT 1",
    )
    .bind(id)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn asked(k: &Kit, owner: &Identity) -> OrderReturn {
    let order = delivered(k, owner).await;
    ask(k, owner, &order, &[(0, 1), (1, 1)]).await.unwrap()
}

/// The same press made on the page of the return.
fn from_page(mut call: InvokeCall) -> InvokeCall {
    call.action = format!("page-{}", call.action);
    call
}

fn is_done(outcome: &InvokeOutcome) -> bool {
    matches!(outcome, InvokeOutcome::Ok { .. })
}

#[tokio::test(flavor = "multi_thread")]
async fn each_move_is_made_only_from_its_states() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let a = ShippingAdmin::new(k.svc.clone());
    let made = asked(&k, &user()).await;
    for state in STATES {
        for what in ReturnMove::ALL {
            put(&pool, &made.id, state).await;
            let before = state_of(&pool, &made.id).await;
            let takes = match what {
                ReturnMove::Accept | ReturnMove::Reject => state == "requested",
                ReturnMove::Receive => state == "accepted",
                ReturnMove::Close => state == "accepted" || state == "received",
            };
            let tab = if RETURN_TABS.iter().any(|(k, _)| *k == state) {
                state
            } else {
                ENDED
            };
            let items = listed(&a, &made.id, tab).await;
            assert_eq!(items.len(), 1, "{state}");
            assert_eq!(
                items[0].actions.iter().any(|x| x == action_of(what)),
                takes,
                "{state} {what:?}"
            );
            assert_eq!(form_of(&a, what, &made.id).await.is_ok(), takes, "{state} {what:?}");
            let on_page = rows(&a, RETURN_MOVES, &made.id).await.remove(0);
            let twins: Vec<String> = items[0].actions.iter().map(|x| format!("page-{x}")).collect();
            assert_eq!(
                (on_page.actions, on_page.item),
                (twins, Some(made.id.clone())),
                "{state}"
            );

            let answer = a
                .invoke(press(what, &made.id, state, before.1 as u64, Some("words")))
                .await;
            if !takes {
                assert_eq!(answer.unwrap_err().status, Status::Conflict, "{state} {what:?}");
                assert_eq!(state_of(&pool, &made.id).await, before);
                continue;
            }
            assert!(is_done(&answer.unwrap()), "{state} {what:?}");
            assert_eq!(state_of(&pool, &made.id).await, (what.to().to_string(), before.1 + 1));
            let words = what.needs_text().then(|| "words".to_string());
            assert_eq!(
                newest(&pool, &made.id).await,
                (what.to().into(), "operator".into(), Some("ola".into()), None, words)
            );
        }
    }
    cleanup(&pool, &made.order_id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_customer_reads_what_the_operator_wrote() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let a = ShippingAdmin::new(k.svc.clone());
    let owner = user();
    let made = asked(&k, &owner).await;

    let form = form_of(&a, ReturnMove::Accept, &made.id).await.unwrap();
    assert_eq!(
        (form.revision, form.hidden[FIELD_STATE].as_str()),
        (Some(1), "requested")
    );
    assert_eq!(form.fields[0].default.as_deref(), Some("1 × Pan 0\n1 × Pan 1"));
    let help = form.fields[1].help.as_deref().unwrap();
    assert!(help.contains("The customer reads this text"), "{help}");
    let accept = press(
        ReturnMove::Accept,
        &made.id,
        "requested",
        1,
        Some(" ul. Prosta 1\r\nWarszawa \r\n"),
    );
    assert!(is_done(&a.invoke(accept).await.unwrap()));
    assert!(is_done(
        &a.invoke(press(ReturnMove::Receive, &made.id, "accepted", 2, None))
            .await
            .unwrap()
    ));
    let held = read(&k, &owner, &made.order_id).await;
    assert_eq!(held.held, made.lines);
    assert!(is_done(
        &a.invoke(press(ReturnMove::Close, &made.id, "received", 3, Some("worn out")))
            .await
            .unwrap()
    ));

    let shown = read(&k, &owner, &made.order_id).await;
    let changes: Vec<(ReturnState, Option<&str>)> = shown.returns[0]
        .changes
        .iter()
        .map(|c| (c.state, c.text.as_deref()))
        .collect();
    assert_eq!(
        changes,
        [
            (ReturnState::Requested, None),
            (ReturnState::Accepted, Some("ul. Prosta 1\nWarszawa")),
            (ReturnState::Received, None),
            (ReturnState::Closed, Some("worn out")),
        ]
    );
    assert!(
        shown.held.is_empty() && shown.can_ask,
        "a closed return frees its pieces"
    );
    cleanup(&pool, &made.order_id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn of_two_operators_at_once_one_decides() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let a = ShippingAdmin::new(k.svc.clone());
    let owner = user();
    let made = asked(&k, &owner).await;
    // Both presses are under way before either decides.
    let mut gate = pool.begin().await.unwrap();
    lock_user(&mut gate, &uid(&owner)).await.unwrap();
    let (x, y, ()) = tokio::join!(
        a.invoke(press(ReturnMove::Accept, &made.id, "requested", 1, Some("send it"))),
        a.invoke(press(ReturnMove::Reject, &made.id, "requested", 1, Some("too late"))),
        async {
            wait_parked(&pool, &owner, 2, || false).await;
            gate.commit().await.unwrap();
        }
    );
    let (x, y) = (x.unwrap(), y.unwrap());
    let (won, lost) = if is_done(&x) { ("accepted", y) } else { ("rejected", x) };
    assert_eq!(lost, InvokeOutcome::Conflict { current_revision: 2 });
    assert_eq!(state_of(&pool, &made.id).await, (won.to_string(), 2));
    cleanup(&pool, &made.order_id).await;
}

/// Every action of the queue is on the page too, with the same form, role and warning.
#[test]
fn the_page_declares_the_actions_of_the_queue() {
    let of = |point: ActionPoint| -> Vec<ActionDecl> {
        let actions = manifest(true, true).actions.into_iter();
        actions.filter(|a| a.point == point).collect()
    };
    let queue = of(ActionPoint::QueueRow(RETURNS.into()));
    let page = of(ActionPoint::TableRow(RETURN_MOVES.into()));
    assert_eq!(queue.len(), 5);
    let twins: Vec<ActionDecl> = queue
        .into_iter()
        .map(|a| ActionDecl {
            id: format!("page-{}", a.id),
            point: ActionPoint::TableRow(RETURN_MOVES.into()),
            ..a
        })
        .collect();
    assert_eq!(page, twins);
    assert_eq!(queue_action("page-close-return"), "close-return");
    assert_eq!(queue_action("page-mark-shipped"), "page-mark-shipped");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_move_from_the_page_and_one_from_the_queue_at_once_make_one() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let a = ShippingAdmin::new(k.svc.clone());
    let owner = user();
    let made = asked(&k, &owner).await;
    let form = a
        .prepare(PrepareCall {
            module: MODULE.into(),
            action: "page-accept-return".into(),
            entity: Some(return_ref(&made.id)),
            item: Some(made.id.clone()),
            items: Vec::new(),
            operator: "ola".into(),
        })
        .await
        .unwrap();
    assert_eq!(
        form,
        Then::Form(form_of(&a, ReturnMove::Accept, &made.id).await.unwrap())
    );

    let mut gate = pool.begin().await.unwrap();
    lock_user(&mut gate, &uid(&owner)).await.unwrap();
    let accept = press(ReturnMove::Accept, &made.id, "requested", 1, Some("send it"));
    let (page, queue, ()) = tokio::join!(
        a.invoke(from_page(accept)),
        a.invoke(press(ReturnMove::Reject, &made.id, "requested", 1, Some("too late"))),
        async {
            wait_parked(&pool, &owner, 2, || false).await;
            gate.commit().await.unwrap();
        }
    );
    let (page, queue) = (page.unwrap(), queue.unwrap());
    let (won, lost) = if is_done(&page) {
        ("accepted", queue)
    } else {
        assert!(is_done(&queue), "{queue:?}");
        ("rejected", page)
    };
    assert_eq!(lost, InvokeOutcome::Conflict { current_revision: 2 });
    assert_eq!(state_of(&pool, &made.id).await, (won.to_string(), 2));
    cleanup(&pool, &made.order_id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_return_that_changed_since_the_form_opened_is_not_moved() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let a = ShippingAdmin::new(k.svc.clone());
    let owner = user();
    let made = asked(&k, &owner).await;
    withdraw(&k, &owner, &made.id).await.unwrap();
    let accept = || press(ReturnMove::Accept, &made.id, "requested", 1, Some("send it"));
    let stale = InvokeOutcome::Conflict { current_revision: 2 };
    assert_eq!(a.invoke(accept()).await.unwrap(), stale);
    assert_eq!(state_of(&pool, &made.id).await, ("withdrawn".to_string(), 2));

    // The count of changes alone, then the state alone, is not what the operator saw.
    put(&pool, &made.id, "requested").await;
    assert_eq!(a.invoke(accept()).await.unwrap(), stale);
    put(&pool, &made.id, "accepted").await;
    let mut seen = accept();
    seen.expected_revision = Some(2);
    assert_eq!(a.invoke(seen).await.unwrap(), stale);
    assert_eq!(state_of(&pool, &made.id).await, ("accepted".to_string(), 2));

    let mut unnumbered = accept();
    unnumbered.expected_revision = None;
    assert_eq!(a.invoke(unnumbered).await.unwrap_err().status, Status::Invalid);
    let missing = press(ReturnMove::Accept, "none", "requested", 1, Some("x"));
    assert_eq!(a.invoke(missing).await.unwrap_err().status, Status::NotFound);
    cleanup(&pool, &made.order_id).await;
}

/// An older process records the refund of the order and leaves the return open.
#[tokio::test(flavor = "multi_thread")]
async fn a_move_stops_the_return_of_an_order_that_was_given_back() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let a = ShippingAdmin::new(k.svc.clone());
    for what in ReturnMove::ALL {
        for state in STATES.into_iter().filter(|s| what.takes(s)) {
            let made = asked(&k, &user()).await;
            put(&pool, &made.id, state).await;
            sqlx::query("UPDATE shipping.order_facts SET refunded_at = now() WHERE order_id = $1")
                .bind(&made.order_id)
                .execute(&pool)
                .await
                .unwrap();
            // The second press comes from a form opened before the first one.
            for _ in 0..2 {
                let outcome = a.invoke(press(what, &made.id, state, 1, Some("words"))).await.unwrap();
                assert!(
                    matches!(outcome, InvokeOutcome::NoOp { .. }),
                    "{what:?} {state}: {outcome:?}"
                );
                assert_eq!(state_of(&pool, &made.id).await, ("stopped".to_string(), 2));
            }
            assert_eq!(
                newest(&pool, &made.id).await,
                ("stopped".into(), "store".into(), None, Some("given_back".into()), None)
            );
            cleanup(&pool, &made.order_id).await;
        }
    }
}

/// The refund event holds the order's row while the operator presses: the move sees the refund.
#[tokio::test(flavor = "multi_thread")]
async fn a_move_beside_the_refund_of_the_order_is_not_made() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let a = ShippingAdmin::new(k.svc.clone());
    let made = asked(&k, &user()).await;
    let mut refund = pool.begin().await.unwrap();
    sqlx::query("UPDATE shipping.order_facts SET refunded_at = now() WHERE order_id = $1")
        .bind(&made.order_id)
        .execute(&mut *refund)
        .await
        .unwrap();
    let holder: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *refund)
        .await
        .unwrap();
    let (outcome, ()) = tokio::join!(
        a.invoke(press(ReturnMove::Accept, &made.id, "requested", 1, Some("send it"))),
        async {
            wait_blocked_by(&pool, holder).await;
            refund.commit().await.unwrap();
        }
    );
    assert!(matches!(outcome.unwrap(), InvokeOutcome::NoOp { .. }));
    assert_eq!(state_of(&pool, &made.id).await, ("stopped".to_string(), 2));
    cleanup(&pool, &made.order_id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_return_of_a_deleted_user_is_finished_without_a_text() {
    let Some(pool) = test_pool().await else { return };
    let _guard = DB_LOCK.lock().await;
    let k = kit(&pool).await;
    let a = ShippingAdmin::new(k.svc.clone());
    let owner = user();
    let made = asked(&k, &owner).await;
    let form = form_of(&a, ReturnMove::Accept, &made.id).await.unwrap();
    assert!(form.fields.iter().any(|f| f.key == FIELD_TEXT));
    let blank = a
        .invoke(press(ReturnMove::Accept, &made.id, "requested", 1, Some(" \r\n ")))
        .await;
    assert_eq!(blank.unwrap_err().status, Status::Invalid, "a live user is told");

    // The press is under way when the deletion commits.
    let mut purge = pool.begin().await.unwrap();
    projection::plant_purged_user(&mut purge, &uid(&owner)).await.unwrap();
    let (outcome, ()) = tokio::join!(
        a.invoke(press(
            ReturnMove::Accept,
            &made.id,
            "requested",
            1,
            Some("ul. Prosta 1")
        )),
        async {
            wait_parked(&pool, &owner, 1, || false).await;
            purge.commit().await.unwrap();
        }
    );
    match outcome.unwrap() {
        InvokeOutcome::Ok { message, .. } => assert!(message.contains("was not kept"), "{message}"),
        other => panic!("expected the move, got {other:?}"),
    }
    assert!(is_done(
        &a.invoke(press(ReturnMove::Receive, &made.id, "accepted", 2, None))
            .await
            .unwrap()
    ));
    let form = form_of(&a, ReturnMove::Close, &made.id).await.unwrap();
    assert!(form.fields.iter().all(|f| f.key != FIELD_TEXT), "{form:?}");
    assert!(form.note.unwrap().contains("account was deleted"));
    assert!(is_done(
        &a.invoke(press(ReturnMove::Close, &made.id, "received", 3, None))
            .await
            .unwrap()
    ));

    assert_eq!(state_of(&pool, &made.id).await, ("closed".to_string(), 4));
    let texts: i64 = sqlx::query_scalar("SELECT count(*) FROM shipping.return_texts WHERE return_id = $1")
        .bind(&made.id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(texts, 0);
    cleanup(&pool, &made.order_id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_text_the_customer_cannot_read_is_refused() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let a = ShippingAdmin::new(k.svc.clone());
    let made = asked(&k, &user()).await;
    let long = "a".repeat(MAX_RETURN_TEXT_BYTES + 1);
    for bad in [long.as_str(), "a\u{200b}b", "a\u{202e}b", "a\u{7}b"] {
        let outcome = a
            .invoke(press(ReturnMove::Reject, &made.id, "requested", 1, Some(bad)))
            .await
            .unwrap();
        match outcome {
            InvokeOutcome::FieldErrors(errors) => assert!(errors.contains_key(FIELD_TEXT)),
            other => panic!("{bad:?}: {other:?}"),
        }
    }
    assert_eq!(state_of(&pool, &made.id).await, ("requested".to_string(), 1));
    let most = press(ReturnMove::Reject, &made.id, "requested", 1, Some(&long[1..]));
    assert!(is_done(&a.invoke(most).await.unwrap()));
    cleanup(&pool, &made.order_id).await;
}

/// The portal writes the item's entity as the target of the audit row, and a form's own reason into its detail,
/// where the deletion of the user would not reach it.
#[tokio::test(flavor = "multi_thread")]
async fn the_audit_row_names_the_return_and_never_holds_the_text() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let a = ShippingAdmin::new(k.svc.clone());
    let made = asked(&k, &user()).await;
    let item = listed(&a, &made.id, "requested").await.remove(0);
    let target = item.entity.expect("the audit row names the return");
    assert_eq!(
        (target.kind.as_str(), target.id.as_str()),
        (RETURN_KIND, made.id.as_str())
    );
    for what in [ReturnMove::Accept, ReturnMove::Reject] {
        let form = form_of(&a, what, &made.id).await.unwrap();
        assert_eq!(form.reason, ReasonReq::None);
    }

    let mut mislabelled = press(ReturnMove::Accept, &made.id, "requested", 1, Some("send it"));
    mislabelled.entity = Some(EntityRef {
        kind: RETURN_KIND.into(),
        id: "another".into(),
    });
    assert_eq!(a.invoke(mislabelled).await.unwrap_err().status, Status::Invalid);
    assert_eq!(state_of(&pool, &made.id).await, ("requested".to_string(), 1));
    cleanup(&pool, &made.order_id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_queue_finds_a_return_and_says_what_the_erp_needs() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let a = ShippingAdmin::new(k.svc.clone());
    let made = asked(&k, &user()).await;
    let body = a.panel(query(&made.order_id, None)).await.unwrap();
    assert!(body.foot.unwrap().contains("by hand in the ERP"));
    let Primitive::WorkQueue(q) = body.primitive else {
        panic!("expected a work queue")
    };
    assert_eq!((q.selected.as_str(), q.items.len()), ("requested", 1));
    let values: Vec<&str> = q.items[0].cells.iter().take(4).map(|c| c.value.as_str()).collect();
    assert_eq!(values, ["2 pieces", &price(150, "PLN"), "too small", &made.order_id]);
    assert_eq!(q.items[0].cells.len(), q.columns.len());
    let e = a.panel(query("", Some("lost"))).await.unwrap_err();
    assert_eq!(e.status, Status::Invalid);
    cleanup(&pool, &made.order_id).await;
}

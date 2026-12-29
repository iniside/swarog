use opsapi::{Identity, Status};
use subscriptionsapi::{Keeping, HAS_ENDED, STILL_STARTING};

use super::super::subscriptions::SUBSCRIPTIONS;
use super::*;
use crate::purge::{end_person, forget_reasons};
use crate::starting::tests::{Shop, ANN};
use crate::tests::on_own_database;

pub(crate) fn page(shop: &Shop) -> SubscriptionsAdmin {
    SubscriptionsAdmin::new(shop.svc.clone())
}

pub(crate) fn query(contribution: &str, entity: Option<EntityRef>) -> PanelQuery {
    PanelQuery {
        module: MODULE.into(),
        contribution: contribution.into(),
        entity,
        search: None,
        cursor: None,
        before: None,
        queue_state: None,
        range: None,
        params: BTreeMap::new(),
        refs: Vec::new(),
    }
}

pub(crate) async fn panel(shop: &Shop, contribution: &str, entity: Option<EntityRef>) -> PanelBody {
    page(shop).panel(query(contribution, entity)).await.unwrap()
}

pub(crate) fn table_of(body: PanelBody) -> DataTable {
    match body.primitive {
        Primitive::DataTable(table) => table,
        other => panic!("expected a table, got {other:?}"),
    }
}

/// A cell and what it has more.
pub(crate) fn cell_words(cell: &Cell) -> Vec<String> {
    let all = std::iter::once(cell).chain(&cell.more);
    all.map(|c| c.value.clone()).collect()
}

impl Shop {
    async fn move_it(
        &self,
        action: &str,
        id: &str,
        revision: i64,
        by: &str,
        reason: &str,
    ) -> Result<InvokeOutcome, Error> {
        let call = InvokeCall {
            module: MODULE.into(),
            action: action.into(),
            entity: Some(subscription_ref(id)),
            input: BTreeMap::new(),
            expected_revision: Some(revision as u64),
            reason: Some(reason.into()),
            operator: by.into(),
            item: Some(id.into()),
            items: Vec::new(),
            request_id: None,
        };
        page(self).invoke(call).await
    }

    async fn form(&self, action: &str, id: &str) -> Result<FormSpec, Error> {
        let call = PrepareCall {
            module: MODULE.into(),
            action: action.into(),
            entity: Some(subscription_ref(id)),
            item: Some(id.into()),
            items: Vec::new(),
            operator: "ola".into(),
        };
        match page(self).prepare(call).await? {
            Then::Form(form) => Ok(form),
            other => panic!("expected a form, got {other:?}"),
        }
    }

    /// The rows of a panel of the subscription, each cell's words joined.
    async fn table(&self, contribution: &str, id: &str) -> Vec<Vec<String>> {
        let rows = table_of(panel(self, contribution, Some(subscription_ref(id))).await).rows;
        let cells = |r: &Row| r.cells.iter().map(|c| cell_words(c).join(", ")).collect();
        rows.iter().map(cells).collect()
    }

    /// What an operator can do now.
    async fn moves(&self, id: &str) -> Vec<String> {
        let mut table = table_of(panel(self, STATE, Some(subscription_ref(id))).await);
        table.rows.remove(0).actions
    }
}

fn is_ok(outcome: &InvokeOutcome) -> bool {
    matches!(outcome, InvokeOutcome::Ok { .. })
}

#[test]
fn the_manifest_is_one_the_portal_takes() {
    let manifest = manifest();
    for action in &manifest.actions {
        let Then::Form(form) = &action.then else {
            panic!("{} is no form", action.id);
        };
        assert_eq!(controlplane::form_spec_errors(form), [""; 0], "{}", action.id);
        assert_eq!(action.min_role, Role::Operator, "{}", action.id);
    }
    let mut ids: Vec<_> = manifest.contributions.iter().map(|c| &c.id).collect();
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), manifest.contributions.len());
}

#[tokio::test]
async fn of_two_operators_the_second_learns_that_the_subscription_changed() {
    on_own_database(async |pool| {
        let shop = Shop::new(pool, true).await;
        let id = shop.delivered().await.subscription.id;
        let seen = shop.form(PAUSE, &id).await.unwrap().revision.unwrap() as i64;
        let (ola, jan) = tokio::join!(
            shop.move_it(PAUSE, &id, seen, "ola", "on holiday"),
            shop.move_it(END, &id, seen, "jan", "moves away")
        );
        let (ola, jan) = (ola.unwrap(), jan.unwrap());
        let now = shop.list().await.remove(0);
        let current_revision = now.version as u64;
        let (won, lost) = if is_ok(&ola) {
            (("ola", "paused"), jan)
        } else {
            (("jan", "ended"), ola)
        };
        assert_eq!(lost, InvokeOutcome::Conflict { current_revision });
        let stands = "(SELECT concat_ws(' ', state_by, state, state_reason) FROM subscriptions.subscriptions)";
        assert_eq!(shop.read(stands).await, format!("{} {} customer", won.0, won.1));
        let kept = "(SELECT string_agg(concat_ws(' ', operator, state), ', ') FROM subscriptions.operator_changes)";
        assert_eq!(shop.read(kept).await, format!("{} {}", won.0, won.1));
        let mails = "(SELECT string_agg(kind, ',') FROM subscriptions.mails WHERE kind IN ('paused', 'ended'))";
        assert_eq!(shop.read(mails).await, won.1, "one mail, of the change that holds");

        // The state it has is no refusal, whatever was seen, and no second row.
        let action = if won.1 == "paused" { PAUSE } else { END };
        let again = shop.move_it(action, &id, seen, "jan", "again").await.unwrap();
        assert!(matches!(again, InvokeOutcome::NoOp { .. }), "{again:?}");
        assert_eq!(shop.list().await.remove(0), now);
        assert_eq!(shop.table(CHANGES, &id).await.len(), 1);

        let resumed = shop.move_it(RESUME, &id, now.version, "jan", "is back").await.unwrap();
        assert!(is_ok(&resumed), "{resumed:?}");
        assert_eq!(shop.moves(&id).await, [PAUSE, END]);
        assert_eq!(shop.read(stands).await, "jan active customer");
        // The customer's own change is no longer the operator's.
        shop.svc
            .pause_subscription(Identity::user(ANN), id.clone())
            .await
            .unwrap();
        assert_eq!(shop.read(stands).await, "paused customer");
    })
    .await;
}

#[tokio::test]
async fn an_operator_does_what_the_customer_could_and_gives_a_reason() {
    on_own_database(async |pool| {
        let shop = Shop::new(pool, true).await;
        let id = shop.second_period().await.subscription.id;
        let version = async || shop.list().await.remove(0).version;
        let seen = version().await;
        for reason in ["", "  ", "a\0b", &"x".repeat(MAX_REASON_CHARS + 1)] {
            let refused = shop.move_it(PAUSE, &id, seen, "ola", reason).await.unwrap();
            assert!(matches!(refused, InvokeOutcome::FieldErrors(e) if e.contains_key(FIELD_REASON)));
        }
        let unknown = shop.move_it(PAUSE, "no\0ne", 1, "ola", "why").await.unwrap_err();
        assert_eq!(unknown.status, Status::NotFound);
        assert_eq!(version().await, seen);

        // The open delivery is closed with the pause, as for the customer, and its day comes back.
        assert!(is_ok(
            &shop.move_it(PAUSE, &id, seen, "ola", "on holiday").await.unwrap()
        ));
        assert_eq!(shop.periods().await, "1 paid 1 t, 2 paused 1 t");
        assert_eq!(shop.moves(&id).await, [RESUME, END]);
        shop.svc.tell_due_schedules().await.unwrap();
        assert_eq!(shop.payments.changes.lock().unwrap().last().unwrap(), "Paused");
        let state = &shop.table(STATE, &id).await[0];
        assert_eq!(state[0], "paused, by ola, as the customer asked");

        assert!(is_ok(
            &shop
                .move_it(END, &id, version().await, "ola", "moves away")
                .await
                .unwrap()
        ));
        assert_eq!(shop.moves(&id).await, [RESUME], "within 30 days");
        shop.run("UPDATE subscriptions.subscriptions SET state_since = now() - interval '31 days'")
            .await;
        assert_eq!(shop.moves(&id).await, [""; 0]);
        let late = shop
            .move_it(RESUME, &id, version().await, "ola", "is back")
            .await
            .unwrap_err();
        assert!(late.msg.starts_with(HAS_ENDED), "{late:?}");
        shop.run("UPDATE subscriptions.subscriptions SET state = 'starting'")
            .await;
        assert_eq!(shop.moves(&id).await, [""; 0]);
        let early = shop
            .move_it(PAUSE, &id, version().await, "ola", "why")
            .await
            .unwrap_err();
        assert!(early.msg.starts_with(STILL_STARTING), "{early:?}");
        let changes = shop.table(CHANGES, &id).await;
        let changes: Vec<_> = changes.iter().map(|c| c[1..].join(" ")).collect();
        assert_eq!(changes, ["ola ended moves away", "ola paused on holiday"]);
    })
    .await;
}

#[tokio::test]
async fn a_deleted_account_leaves_no_reason_and_nothing_to_do() {
    for ends_first in [true, false] {
        on_own_database(async |pool| {
            let shop = Shop::new(pool, true).await;
            let id = shop.delivered().await.subscription.id;
            let seen = shop.list().await.remove(0).version;
            assert!(is_ok(
                &shop.move_it(PAUSE, &id, seen, "ola", "Ann is ill").await.unwrap()
            ));
            let mut conn = shop.pool.acquire().await.unwrap();
            if ends_first {
                end_person(&mut conn, ANN).await.unwrap();
                forget_reasons(&mut conn, ANN).await.unwrap();
            } else {
                forget_reasons(&mut conn, ANN).await.unwrap();
                end_person(&mut conn, ANN).await.unwrap();
            }
            let kept = "(SELECT string_agg(reason, '') FROM subscriptions.operator_changes)";
            assert_eq!(shop.read(kept).await, "");
            assert_eq!(shop.moves(&id).await, [""; 0]);
            assert_eq!(shop.form(RESUME, &id).await.unwrap_err().status, Status::NotFound);
            let now = "(SELECT version FROM subscriptions.subscriptions)";
            let now = shop.read(now).await.parse().unwrap();
            let refused = shop.move_it(RESUME, &id, now, "ola", "Ann is well").await.unwrap_err();
            assert_eq!(refused.status, Status::NotFound);
            assert_eq!(shop.read(kept).await, "", "nothing is written about them any more");

            let state = &shop.table(STATE, &id).await[0];
            assert_eq!(state[0], "ended, the account was deleted");
            assert_eq!(shop.table(CHANGES, &id).await[0][3], "gone with the account");
            let asked = PanelQuery {
                search: Some(id.clone()),
                ..query(SUBSCRIPTIONS, None)
            };
            let Primitive::WorkQueue(queue) = page(&shop).panel(asked).await.unwrap().primitive else {
                panic!("expected a queue");
            };
            assert_eq!(queue.items[0].cells[1].link, None);
            assert_eq!(cell_words(&queue.items[0].cells[1]), [ANN, "account deleted"]);
            for contribution in [HEADER, FACTS, PERIODS, SCHEDULE, MAILS, ORDERS] {
                panel(&shop, contribution, Some(subscription_ref(&id))).await;
            }
        })
        .await;
    }
}

#[tokio::test]
async fn the_page_tells_of_deliveries_orders_mails_and_the_schedule() {
    on_own_database(async |pool| {
        let shop = Shop::new(pool, true).await;
        let id = shop.start("key", shop.wish()).await.unwrap().id;
        shop.work().await;
        let order = shop.orders.made.lock().unwrap()[0].id.clone();
        let period = &shop.table(PERIODS, &id).await[0];
        assert_eq!((&*period[0], &*period[4]), ("1", "33.00 PLN"));
        let row = table_of(panel(&shop, ORDERS, Some(subscription_ref(&id))).await)
            .rows
            .remove(0);
        assert_eq!(row.cells[2].value, order);
        let Some(Link::Page {
            module,
            page: on,
            params,
        }) = &row.cells[2].link
        else {
            panic!("the order has no link");
        };
        assert_eq!((&**module, &**on, &params["q"]), ("store", "orders", &order));

        shop.run("UPDATE subscriptions.mails SET last_error = 'mail is away', tries = 2")
            .await;
        let mail = &shop.table(MAILS, &id).await[0];
        assert_eq!(
            (&*mail[0], &*mail[3], &*mail[4]),
            ("The subscription started", "2", "mail is away")
        );
        assert!(mail[2].starts_with("waiting, next try 2"), "{mail:?}");
        shop.run("UPDATE subscriptions.mails SET sent_at = now()").await;
        assert!(shop.table(MAILS, &id).await[0][2].starts_with("sent, 2"));
        shop.run("UPDATE subscriptions.mails SET sent_at = NULL, dropped_at = now()")
            .await;
        assert!(shop.table(MAILS, &id).await[0][2].starts_with("not sent, no longer true"));

        let schedule = async || {
            let body = panel(&shop, SCHEDULE, Some(subscription_ref(&id))).await;
            let Primitive::PropertyList(list) = body.primitive else {
                panic!("expected properties");
            };
            let said = list
                .items
                .iter()
                .map(|(k, v)| format!("{k}: {}", cell_words(v).join(", ")));
            (said.collect::<Vec<_>>(), body.banner.is_some())
        };
        let (said, warned) = schedule().await;
        assert!(
            !warned && said.contains(&"Clock in payments: active".to_owned()),
            "{said:?}"
        );
        assert!(
            said.contains(&"Card: saved card, can be charged".to_owned()),
            "{said:?}"
        );
        *shop.payments.method.lock().unwrap() = Err(Status::Unavailable);
        let (said, warned) = schedule().await;
        assert!(warned && said[0].starts_with("Schedule: "), "{said:?}");
        let gone = page(&shop).panel(query(STATE, Some(subscription_ref("none")))).await;
        assert_eq!(gone.unwrap_err().status, Status::NotFound);
    })
    .await;
}

use paymentsapi::{Interval, IntervalUnit, Methods, NewSchedule, ScheduleAnswer, ScheduleState, Schedules};
use testdb::test_pool;

use super::*;
use crate::savings::tests::support::{world, World};

fn page(w: &World) -> PaymentsAdmin {
    let charging = Charging::new(w.registry(), Arc::new(bus::Bus::new()));
    PaymentsAdmin::new(w.registry(), Arc::new(charging))
}

async fn panel(admin: &PaymentsAdmin, contribution: &str, search: Option<&str>) -> Primitive {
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
    admin.panel(query).await.unwrap().primitive
}

#[tokio::test]
async fn a_schedule_without_a_usable_method_stands_out_and_nothing_can_be_done_here() {
    let Some(pool) = test_pool().await else { return };
    let w = world(&pool).await;
    let (admin, scheduling) = (page(&w), w.scheduling());
    let method = w.save().await;
    for reference in ["kept", "ended"] {
        let started = scheduling
            .start_schedule(NewSchedule {
                caller: w.name.into(),
                reference: reference.into(),
                user_id: w.user.clone(),
                method_id: method.clone(),
                every: Interval {
                    unit: IntervalUnit::Month,
                    count: 3,
                },
                first_day: "2032-01-31".into(),
                first_period: 2,
            })
            .await
            .unwrap();
        assert!(matches!(started, ScheduleAnswer::Schedule(_)), "{started:?}");
    }
    let ended = scheduling.set_schedule_state(w.name.into(), "ended".into(), ScheduleState::Ended);
    assert!(matches!(ended.await.unwrap(), ScheduleAnswer::Schedule(_)));
    let rows = async || match panel(&admin, SCHEDULES, Some(&w.user)).await {
        Primitive::DataTable(table) => table.rows,
        other => panic!("{other:?}"),
    };
    let shown = async || -> Vec<(bool, Vec<String>)> {
        let rows = rows().await.into_iter();
        rows.map(|r| (r.highlight, r.cells[1..8].iter().map(|c| c.value.clone()).collect()))
            .collect()
    };
    let row = |state: &str, next: &str, method: &str| {
        [state, "every 3 months", next, "2", "—", "0", method]
            .map(str::to_owned)
            .to_vec()
    };
    let usable = "pretended 0001, can be charged";
    assert_eq!(
        shown().await,
        [
            (false, row("active", "2032-01-31", usable)),
            (false, row("ended", "—", usable))
        ]
    );
    w.savings
        .remove_method(opsapi::Identity::user(w.user.as_str()), method)
        .await
        .unwrap();
    let after = shown().await;
    assert_eq!((after[0].0, after[1].0), (true, false));
    assert!(after[0].1[6].ends_with("was removed"), "{after:?}");
    assert!(rows().await.iter().all(|r| r.actions.is_empty() && r.item.is_none()));
    assert!(matches!(panel(&admin, SCHEDULES, None).await, Primitive::DataTable(t) if !t.rows.is_empty()));
}

#[tokio::test]
async fn the_zone_is_one_the_database_knows() {
    let Some(pool) = test_pool().await else { return };
    let w = world(&pool).await;
    let admin = page(&w);
    let set = async |zone: &str, revision| {
        let call = InvokeCall {
            module: MODULE.into(),
            action: SET_ZONE.into(),
            entity: None,
            input: BTreeMap::from([(FIELD_ZONE.to_owned(), zone.to_owned())]),
            expected_revision: Some(revision),
            reason: None,
            operator: "ann".into(),
            item: None,
            items: Vec::new(),
            request_id: None,
        };
        admin.invoke(call).await.unwrap()
    };
    let zone = async || crate::schedules::zone(&w.registry()).await.unwrap();
    assert_eq!(zone().await, DEFAULT_ZONE);
    for unknown in ["", "Europe/Nowhere", "+02"] {
        assert!(
            matches!(set(unknown, 0).await, InvokeOutcome::FieldErrors(_)),
            "{unknown}"
        );
    }
    assert!(matches!(set("America/New_York", 0).await, InvokeOutcome::Ok { .. }));
    assert!(matches!(
        set("UTC", 0).await,
        InvokeOutcome::Conflict { current_revision: 1 }
    ));
    assert_eq!(zone().await, "America/New_York");
    let Primitive::Form(form) = panel(&admin, ZONE, None).await else {
        panic!("a form")
    };
    assert_eq!(form.fields[0].default.as_deref(), Some("America/New_York"));
}

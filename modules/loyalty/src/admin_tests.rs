use opsapi::Status;
use sqlx::PgPool;
use storeevents::RefundReason;

use super::*;
use crate::conformance::dead_service;
use crate::earning::{points_for, ORDER_PAID_SUB};
use crate::test_support::{on_own_database, part, pay, points, row, store, whole};

struct Page {
    admin: LoyaltyAdmin,
    pool: PgPool,
}

/// The page over an empty database, with a payment in the log that the subscription has not read.
async fn on_page(test: impl AsyncFnOnce(Page)) {
    on_own_database(async |pool| {
        for statement in [
            "SELECT asyncevents.append_event('store.order_paid', 1, '{}'::jsonb), $1",
            "INSERT INTO asyncevents.subscriptions \
               (subscription_id, topic, contract_version, state, cursor_generation, cursor_xid, cursor_tie, \
                spec_hash, start_kind, updated_at) \
             VALUES ($1, 'store.order_paid', 1, 'active', 0, '0'::xid8, 0, 'test', 'genesis', now())",
        ] {
            sqlx::query(statement)
                .bind(ORDER_PAID_SUB.id)
                .execute(&pool)
                .await
                .unwrap();
        }
        let admin = LoyaltyAdmin::new(pool.clone());
        test(Page { admin, pool }).await;
    })
    .await;
}

fn call(revision: u64, by: &str, input: [&str; 3]) -> InvokeCall {
    let fields = [FIELD_ENABLED, FIELD_DAYS, FIELD_LEVELS].map(str::to_owned);
    InvokeCall {
        module: MODULE.into(),
        action: CHANGE.into(),
        entity: None,
        input: fields.into_iter().zip(input.map(str::to_owned)).collect(),
        expected_revision: Some(revision),
        reason: None,
        operator: by.into(),
        item: None,
        items: Vec::new(),
        request_id: None,
    }
}

impl Page {
    async fn orders_are_read(&self) {
        sqlx::query("UPDATE asyncevents.subscriptions SET cursor_generation = 9")
            .execute(&self.pool)
            .await
            .unwrap();
    }

    async fn panel(&self, contribution: &str) -> PanelBody {
        let query = PanelQuery {
            module: MODULE.into(),
            contribution: contribution.into(),
            entity: None,
            search: None,
            cursor: None,
            before: None,
            queue_state: None,
            range: None,
            params: BTreeMap::new(),
            refs: Vec::new(),
        };
        self.admin.panel(query).await.unwrap()
    }

    /// The values of the settings, and the banner over them.
    async fn shown(&self) -> (Vec<String>, String) {
        let body = self.panel(SETTINGS).await;
        let Primitive::PropertyList(list) = body.primitive else {
            panic!("expected the settings")
        };
        let values = list.items.into_iter().map(|(_, cell)| cell.value).collect();
        (values, body.banner.map_or(String::new(), |b| b.text))
    }

    /// The revision of the form and what its fields propose.
    async fn form(&self) -> (u64, [String; 3]) {
        let call = PrepareCall {
            module: MODULE.into(),
            action: CHANGE.into(),
            entity: None,
            item: None,
            items: Vec::new(),
            operator: "ann".into(),
        };
        let Then::Form(form) = self.admin.prepare(call).await.unwrap() else {
            panic!("expected a form");
        };
        assert_eq!(controlplane::form_spec_errors(&form), [""; 0]);
        let proposed: Vec<String> = form.fields.into_iter().map(|f| f.default.unwrap()).collect();
        (form.revision.unwrap(), proposed.try_into().unwrap())
    }

    async fn save(&self, revision: u64, by: &str, input: [&str; 3]) -> InvokeOutcome {
        self.admin.invoke(call(revision, by, input)).await.unwrap()
    }

    async fn stored(&self) -> Stored {
        self.admin.stored().await.unwrap()
    }
}

const ONE: &str = "Czeladnik | Apprentice | 0 | 100";
const DOUBLE: &str = "Czeladnik | Apprentice | 0 | 200";

fn is_ok(outcome: &InvokeOutcome) -> bool {
    matches!(outcome, InvokeOutcome::Ok { .. })
}

fn refused(outcome: InvokeOutcome) -> (String, String) {
    match outcome {
        InvokeOutcome::FieldErrors(errors) if errors.len() == 1 => errors.into_iter().next().unwrap(),
        other => panic!("expected one field error, got {other:?}"),
    }
}

#[tokio::test]
async fn points_go_on_only_once_the_paid_orders_of_the_past_are_read() {
    on_page(async |page| {
        let (values, banner) = page.shown().await;
        assert_eq!(
            (&*values[0], &*values[2], &*values[3]),
            ("off", "some not read yet", "never")
        );
        assert_eq!(banner, NOT_READ_YET);
        let (revision, [enabled, days, levels]) = page.form().await;
        assert_eq!((revision, &*enabled, &*days), (0, "false", "30"));
        assert_eq!(levels.lines().nth(1), Some("Wędrowny kowal | Journeyman | 1000 | 125"));

        let outcome = page.save(0, "ann", ["true", &days, &levels]).await;
        assert_eq!(refused(outcome), (FIELD_ENABLED.to_owned(), NOT_READ_YET.to_owned()));
        assert_eq!(page.stored().await.version, 0);
        assert!(is_ok(&page.save(0, "ann", ["false", "14", &levels]).await));

        page.orders_are_read().await;
        // As a browser sends the lines.
        let levels = levels.replace('\n', "\r\n");
        assert!(is_ok(&page.save(1, "bob", ["true", "14", &levels]).await));
        let (values, banner) = page.shown().await;
        assert_eq!((&*values[0], &*values[2], &*banner), ("on", "all read", ""));
        let stored = page.stored().await;
        assert_eq!((stored.version, stored.updated_by.as_deref()), (2, Some("bob")));
        let now = settings::parse(stored.value.as_deref()).unwrap();
        let start = Settings::start();
        assert_eq!(
            (now.enabled, now.days_after_delivery, now.levels),
            (true, 14, start.levels)
        );

        // New orders wait to be read all the time, and what is on can be changed then.
        sqlx::query("UPDATE asyncevents.subscriptions SET cursor_generation = 0")
            .execute(&page.pool)
            .await
            .unwrap();
        assert!(is_ok(&page.save(2, "bob", ["true", "0", ONE]).await));
        assert_eq!(page.shown().await.1, "");
    })
    .await;
}

#[tokio::test]
async fn settings_that_make_no_sense_are_refused_field_by_field() {
    on_page(async |page| {
        page.orders_are_read().await;
        let many: Vec<String> = (0..=MAX_LEVELS).map(|n| format!("a | b | {n} | 1")).collect();
        let long = format!("{} | b | 0 | 1", "ł".repeat(MAX_NAME_CHARS + 1));
        for (input, field) in [
            (["maybe", "30", ONE], FIELD_ENABLED),
            (["true", "-1", ONE], FIELD_DAYS),
            (["true", "3651", ONE], FIELD_DAYS),
            (["true", "", ONE], FIELD_DAYS),
            (["true", "30", ""], FIELD_LEVELS),
            (["true", "30", "Czeladnik | 0 | 100"], FIELD_LEVELS),
            (["true", "30", "Czeladnik | | 0 | 100"], FIELD_LEVELS),
            (["true", "30", "a | b | 0 | 1.5"], FIELD_LEVELS),
            (["true", "30", "a | b | 1 | 100"], FIELD_LEVELS),
            (["true", "30", "a | b | 0 | 1\nc | d | 0 | 2"], FIELD_LEVELS),
            (["true", "30", "a | b | 0 | 1\nc | d | 1000000001 | 2"], FIELD_LEVELS),
            (["true", "30", "a | b | 0 | -1"], FIELD_LEVELS),
            (["true", "30", "a | b | 0 | 10001"], FIELD_LEVELS),
            (["true", "30", &many.join("\n")], FIELD_LEVELS),
            (["true", "30", &long], FIELD_LEVELS),
        ] {
            assert_eq!(refused(page.save(0, "ann", input).await).0, field, "{input:?}");
        }
        // An empty line is no level.
        for (second, why) in [
            ("c | d | 0 | 2", "level 2 does not start above level 1"),
            ("c | d | 5 | 10001", "the rate of level 2 is"),
            ("c | d | 5", "level 2 does not have four parts"),
        ] {
            let outcome = page.save(0, "ann", ["true", "30", &format!("{ONE}\n\n{second}")]).await;
            let told = refused(outcome).1;
            assert!(told.starts_with(why), "{told}");
        }
        assert_eq!(page.stored().await.version, 0);
        let highest = format!("{} | b | 0 | {MAX_RATE}", "ł".repeat(MAX_NAME_CHARS));
        assert!(is_ok(&page.save(0, "ann", ["true", "3650", &highest]).await));
        assert!(points_for(i64::MAX, MAX_RATE).is_ok());
    })
    .await;
}

#[tokio::test]
async fn of_two_operators_the_second_learns_that_the_settings_changed() {
    on_page(async |page| {
        for revision in [0, 1] {
            let (first, second) = tokio::join!(
                page.save(revision, "ann", ["false", "10", ONE]),
                page.save(revision, "bob", ["false", "20", ONE])
            );
            let outcomes = [first, second];
            assert_eq!(outcomes.iter().filter(|o| is_ok(o)).count(), 1, "{outcomes:?}");
            let current_revision = revision + 1;
            assert!(outcomes.contains(&InvokeOutcome::Conflict { current_revision }));
        }
        let before = page.stored().await;
        for stale in [0, 1, 7] {
            let outcome = page.save(stale, "cat", ["false", "30", ONE]).await;
            assert_eq!(outcome, InvokeOutcome::Conflict { current_revision: 2 });
            // Also when the version changed after it was compared.
            let late = settings::save(&page.pool, &Settings::start(), stale as i64, "cat").await;
            assert!(!late.unwrap());
        }
        let after = page.stored().await;
        assert_eq!((after.value, after.updated_by), (before.value, before.updated_by));
    })
    .await;
}

#[tokio::test]
async fn a_change_leaves_earlier_orders_alone() {
    on_page(async |page| {
        page.orders_are_read().await;
        assert!(is_ok(&page.save(0, "ann", ["true", "30", ONE]).await));
        let mut conn = page.pool.acquire().await.unwrap();
        let (earlier, earned) = pay(&mut conn, "cat", 100).await;
        assert_eq!(earned, [100]);

        assert!(is_ok(&page.save(1, "ann", ["true", "30", DOUBLE]).await));
        assert_eq!(points(&mut conn, &earlier).await, [100]);
        assert_eq!(row(&mut conn, &earlier).await.2, Some(100));
        assert_eq!(pay(&mut conn, "cat", 100).await.1, [200]);
        let made = storeevents::PartialRefundOutcome::Made;
        part(&mut conn, &earlier, "a part", made, 5_000).await;
        assert_eq!(points(&mut conn, &earlier).await, [100, -50]);

        assert!(is_ok(&page.save(2, "ann", ["false", "30", DOUBLE]).await));
        assert_eq!(pay(&mut conn, "cat", 100).await.1, [0; 0]);
        whole(&mut conn, &earlier, RefundReason::Refund).await;
        assert_eq!(points(&mut conn, &earlier).await, [100, -50, -50]);
    })
    .await;
}

#[tokio::test]
async fn the_page_opens_over_broken_settings_and_repairs_them() {
    on_page(async |page| {
        let mut conn = page.pool.acquire().await.unwrap();
        let level = |rate: i64| serde_json::json!({"name": {"pl": "a", "en": "b"}, "from_points": 0, "points_per_100_zl": rate});
        store(
            &mut conn,
            &serde_json::json!({"enabled": true, "days_after_delivery": 7, "levels": [level(i64::MAX)]}),
        )
        .await;
        let (values, banner) = page.shown().await;
        assert_eq!(values[0], "broken");
        assert!(banner.contains("the rate of level 1 is not from") && banner.contains("Event plane"), "{banner}");
        assert!(matches!(page.panel(LEVELS).await.primitive, Primitive::Empty { .. }));
        let (revision, [enabled, days, levels]) = page.form().await;
        assert_eq!((revision, &*enabled, &*days), (1, "true", "7"));
        assert_eq!(levels, format!("a | b | 0 | {}", i64::MAX));
        assert_eq!(
            refused(page.save(1, "ann", ["true", &days, &levels]).await).0,
            FIELD_LEVELS
        );
        // They were on and keep the payments from being read, so nothing is waited for.
        assert!(is_ok(&page.save(1, "ann", ["true", &days, ONE]).await));
        assert_eq!(page.shown().await.0[0], "on");

        store(&mut conn, &serde_json::json!("nothing like settings")).await;
        let (revision, [enabled, days, levels]) = page.form().await;
        assert_eq!((revision, &*enabled, &*days), (3, "false", "30"));
        let on = page.save(3, "ann", ["true", &days, &levels]).await;
        assert_eq!(refused(on), (FIELD_ENABLED.to_owned(), REPAIR_SWITCHED_OFF.to_owned()));
        assert!(is_ok(&page.save(3, "ann", ["false", &days, &levels]).await));
        assert_eq!(page.shown().await.0[0], "off");
    })
    .await;
}

#[tokio::test]
async fn an_unreachable_database_is_an_error_and_never_switched_off() {
    let admin = LoyaltyAdmin::new(dead_service().pool);
    let outcome = admin.invoke(call(0, "ann", ["false", "30", ONE])).await;
    assert_eq!(outcome.unwrap_err().status, Status::Unavailable);
}

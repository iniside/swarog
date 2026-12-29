use opsapi::Status;

use super::super::subscription::tests::{cell_words, page, panel, query, table_of};
use super::*;
use crate::starting::tests::{Shop, ANN};
use crate::tests::on_own_database;

impl Shop {
    /// The words of what needs attention, as the list has them.
    async fn attention(&self) -> Vec<String> {
        let queue = queue_of(panel(self, SUBSCRIPTIONS, None).await);
        assert_eq!(queue.selected, ATTENTION);
        let count = queue.states[0].count;
        assert_eq!(count as usize, queue.items.len());
        let all = queue.items.iter().flat_map(|i| {
            assert_eq!(i.entity.as_ref(), Some(&subscription_ref(&i.id)));
            std::iter::once(&i.cells[4]).chain(&i.cells[4].more)
        });
        let badges = all.filter(|c| c.kind == CellKind::Badge);
        badges.map(|c| c.value.clone()).collect()
    }
}

fn queue_of(body: PanelBody) -> WorkQueue {
    match body.primitive {
        Primitive::WorkQueue(queue) => queue,
        other => panic!("expected a queue, got {other:?}"),
    }
}

#[test]
fn every_reason_has_words() {
    for reason in [
        "starting",
        "clock",
        "overdue",
        "step_failed",
        "order_stands",
        "mail_waits",
        "paused_charge_failed",
        "paused_not_delivered",
        METHOD_UNUSABLE,
        OUT_OF_STOCK,
        NOT_OFFERED,
        NO_DELIVERY,
        TOTAL_TOO_SMALL,
        NO_ADDRESS,
        EMAIL_NOT_VERIFIED,
        NOT_CHARGEABLE,
        "charge_declined",
        "customer_needed",
    ] {
        assert!(reason_words(reason).is_some(), "{reason}");
    }
}

/// Each reason from the moment it counts, and not before.
#[tokio::test]
async fn each_reason_for_attention_is_listed_and_goes_away() {
    on_own_database(async |pool| {
        let shop = Shop::new(pool, true).await;
        shop.second_period().await;
        shop.run("UPDATE subscriptions.mails SET sent_at = now()").await;
        shop.run("UPDATE subscriptions.subscriptions SET schedule_ask_at = NULL").await;
        assert_eq!(shop.attention().await, [""; 0]);

        let subscription = "UPDATE subscriptions.subscriptions SET ";
        let period = "UPDATE subscriptions.periods SET ";
        let order = "INSERT INTO subscriptions.orders (subscription_id, number, attempt, order_id, total, currency, created_at) \
                     SELECT id, 2, 1, 'order-1', 3300, 'PLN', now() - interval ";
        let mail = "INSERT INTO subscriptions.mails (subscription_id, kind, period, facts, tries, last_error, created_at) \
                    SELECT id, 'coming', 2, '{}', 1, 'no answer', now() - interval ";
        let quiet = format!(
            "{subscription} state = 'active', state_reason = NULL, state_since = now(), created_at = now(), obstacle = NULL, \
             obstacle_since = NULL, schedule_ask_at = NULL, schedule_asks = 0, last_error = NULL"
        );
        let calm = format!(
            "{period} state = 'open', obstacle = NULL, obstacle_since = NULL, last_error = NULL, opened_at = now() WHERE number = 2"
        );
        let failing = "last_error = 'no answer', opened_at = now() - interval";
        let from = " FROM subscriptions.subscriptions";
        let starting = "state = 'starting', schedule_ask_at = now(), created_at = now() - interval";
        let clock = "schedule_ask_at = now(), last_error = 'no answer', schedule_asks =";
        let paused = "state = 'paused', state_since = now() - interval";
        let declined = "state = 'open', obstacle_since = now(), obstacle = ";
        let yes = |sql: String, word: &'static str| (sql, Some(word));
        let no = |sql: String| (sql, None);
        for (sql, word) in [
            no(format!("{subscription} {starting} '9 minutes'")),
            yes(format!("{subscription} {starting} '11 minutes'"), "not started yet"),
            no(format!("{subscription} {clock} 5")),
            yes(format!("{subscription} {clock} 6"), "payments not told"),
            yes(
                format!("{subscription} obstacle = 'method_unusable', obstacle_since = now()"),
                "card cannot be charged",
            ),
            yes(format!("{period} {declined} 'out_of_stock' WHERE number = 2"), "out of stock"),
            yes(format!("{period} {declined} 'charge_declined' WHERE number = 2"), "charge failed"),
            yes(format!("{period} {declined} 'of_a_newer_process' WHERE number = 2"), "of_a_newer_process"),
            yes(
                format!("{period} state = 'charging', obstacle = 'customer_needed' WHERE number = 2"),
                "customer has to pay",
            ),
            no(format!("{period} state = 'charging', obstacle = 'out_of_stock' WHERE number = 2")),
            no(format!("{period} {failing} '59 minutes' WHERE number = 2")),
            yes(format!("{period} {failing} '61 minutes' WHERE number = 2"), "last step failed"),
            no(format!("{order} '23 hours' {from}")),
            no("UPDATE subscriptions.orders SET created_at = now() - interval '25 hours'".to_owned()),
            yes(format!("{period} state = 'charging' WHERE number = 2"), "order not settled"),
            no(format!("{mail} '59 minutes' {from}")),
            yes(
                "UPDATE subscriptions.mails SET created_at = now() - interval '61 minutes'".to_owned(),
                "mail not sent",
            ),
            no("UPDATE subscriptions.mails SET dropped_at = now()".to_owned()),
            no(format!("{subscription} {paused} '1 day', state_reason = 'customer'")),
            yes(
                format!("{subscription} {paused} '29 days', state_reason = 'charge_failed'"),
                "paused, not paid",
            ),
            yes(
                format!("{subscription} {paused} '29 days', state_reason = 'not_delivered'"),
                "paused, not delivered",
            ),
            no(format!("{subscription} {paused} '31 days', state_reason = 'not_delivered'")),
        ] {
            shop.run(sql.clone()).await;
            assert_eq!(shop.attention().await, word.into_iter().collect::<Vec<_>>(), "{sql}");
            let nav = panel(&shop, NAV_ATTENTION, None).await.primitive;
            assert_eq!(matches!(nav, Primitive::Cell(_)), word.is_some(), "{sql}");
            shop.run(quiet.clone()).await;
            shop.run(calm.clone()).await;
        }

        shop.run(format!("{subscription} obstacle = 'method_unusable', obstacle_since = now()"))
            .await;
        shop.run(format!("{period} obstacle = 'method_unusable', {failing} '2 hours' WHERE number = 2"))
            .await;
        let mut both = shop.attention().await;
        both.sort();
        assert_eq!(both, ["card cannot be charged", "last step failed"], "each once, in one row");
    })
    .await;
}

/// An hour is counted from the first of the failures in a row, not from when the delivery was opened.
#[tokio::test]
async fn a_failing_step_is_listed_an_hour_after_its_first_failure() {
    on_own_database(async |pool| {
        let shop = Shop::new(pool, true).await;
        shop.second_period().await;
        shop.run("UPDATE subscriptions.mails SET sent_at = now()").await;
        shop.run("UPDATE subscriptions.subscriptions SET schedule_ask_at = NULL").await;
        let put_off = async |error: &str| {
            shop.run("UPDATE subscriptions.periods SET leased_until = now(), next_at = now() WHERE number = 2")
                .await;
            shop.run(format!(
                "SELECT subscriptions.put_off_and_note(subscription_id, number, leased_until, interval '5 minutes', NULL, {error}) \
                 FROM subscriptions.periods WHERE number = 2"
            ))
            .await;
        };
        shop.run("UPDATE subscriptions.periods SET opened_at = now() - interval '2 days' WHERE number = 2")
            .await;
        put_off("'no answer'").await;
        assert_eq!(shop.attention().await, [""; 0]);
        shop.run("UPDATE subscriptions.failing_steps SET since = since - interval '61 minutes'")
            .await;
        put_off("'still no answer'").await;
        assert_eq!(shop.attention().await, ["last step failed"]);
        put_off("NULL").await;
        assert_eq!(shop.attention().await, [""; 0]);
        put_off("'no answer again'").await;
        assert_eq!(shop.attention().await, [""; 0], "a new row of failures");
    })
    .await;
}

#[tokio::test]
async fn a_delivery_that_was_not_begun_and_a_mail_nobody_took_are_listed() {
    on_own_database(async |pool| {
        let shop = Shop::new(pool, true).await;
        shop.delivered().await;
        shop.run("UPDATE subscriptions.mails SET sent_at = now()").await;
        shop.run("UPDATE subscriptions.subscriptions SET schedule_ask_at = NULL")
            .await;
        let today = "(now() AT TIME ZONE 'Europe/Warsaw')::date";
        for (next, state, listed) in [(0, "active", false), (-1, "active", true), (-1, "paused", false)] {
            shop.run(format!(
                "UPDATE subscriptions.subscriptions SET next_delivery = {today} + {next}, state = '{state}'"
            ))
            .await;
            let words: &[&str] = if listed { &["delivery not begun"] } else { &[] };
            assert_eq!(shop.attention().await, words, "{next} {state}");
        }
        shop.run("UPDATE subscriptions.subscriptions SET state = 'active'")
            .await;
        shop.run("UPDATE subscriptions.periods SET closed_at = NULL").await;
        assert_eq!(shop.attention().await, [""; 0], "it was begun");

        // Without the shop's address no mail is tried, so none has an error.
        shop.run(
            "UPDATE subscriptions.mails SET sent_at = NULL, created_at = now() - interval '61 minutes', \
             next_at = now() - interval '61 minutes'",
        )
        .await;
        assert_eq!(
            shop.attention().await,
            [""; 0],
            "it is no longer true and would be dropped"
        );
        shop.run("UPDATE subscriptions.subscriptions SET state_since = m.created_at FROM subscriptions.mails m")
            .await;
        assert_eq!(shop.attention().await, ["mail not sent"]);
        assert_eq!(panel(&shop, SUBSCRIPTIONS, None).await.note, None);
    })
    .await;
}

#[tokio::test]
async fn the_list_says_that_no_mail_can_go_out() {
    on_own_database(async |pool| {
        let shop = Shop::new(pool, false).await;
        let note = panel(&shop, SUBSCRIPTIONS, None).await.note;
        assert!(note.is_some_and(|n| n.contains("SUBSCRIPTIONS_SHOP_BASE_URL")));
    })
    .await;
}

#[tokio::test]
async fn the_list_has_tabs_pages_and_a_search_and_stands_without_the_store() {
    on_own_database(async |pool| {
        let shop = Shop::new(pool, true).await;
        let first = shop.delivered().await.subscription.id;
        shop.run(format!(
            "INSERT INTO subscriptions.subscriptions (id, user_id, start_key, state, product_id, quantity, rhythm_months, \
             discount_percent, delivery_method, language, consent_version, consent_text, schedule_first_day, \
             schedule_first_period, next_delivery, created_at) \
             SELECT 's' || n, 'bob', 's' || n, 'paused', product_id, 1, 1, 0, 'courier', 'pl', '1', '', current_date, 2, \
             current_date, now() - make_interval(secs => n / 2) \
             FROM subscriptions.subscriptions, generate_series(1, {PAGE_SIZE}) n"
        ))
        .await;
        shop.run(
            "INSERT INTO subscriptions.periods (subscription_id, number, day, zone, quantity, delivery_method, told_total, \
             currency, state, closed_at) SELECT id, 1, current_date, 'Europe/Warsaw', 1, 'courier', 100, 'PLN', 'paid', now() \
             FROM subscriptions.subscriptions WHERE user_id = 'bob'",
        )
        .await;
        let read = async |search: Option<&str>, tab: Option<&str>, cursor: Option<String>| {
            let asked = PanelQuery {
                search: search.map(str::to_owned),
                queue_state: tab.map(str::to_owned),
                cursor,
                ..query(SUBSCRIPTIONS, None)
            };
            page(&shop).panel(asked).await
        };
        let ids = |queue: &WorkQueue| queue.items.iter().map(|i| i.id.clone()).collect::<Vec<_>>();
        let page_one = queue_of(read(None, Some(ALL), None).await.unwrap());
        let counts: Vec<u64> = page_one.states.iter().map(|s| s.count).collect();
        assert_eq!(counts, [0, 1, PAGE_SIZE as u64, 0, 0, PAGE_SIZE as u64 + 1]);
        let cursor = page_one.page.next_cursor.clone();
        assert!(cursor.is_some());
        let page_two = queue_of(read(None, Some(ALL), cursor).await.unwrap());
        assert_eq!((page_one.items.len(), page_two.items.len()), (PAGE_SIZE, 1));
        assert_eq!(page_two.page.next_cursor, None);
        assert!(!ids(&page_one).contains(&ids(&page_two)[0]));

        shop.run(
            "INSERT INTO subscriptions.orders (subscription_id, number, attempt, order_id, total, currency) \
             SELECT id, 1, 1, 'order-1', 3300, 'PLN' FROM subscriptions.subscriptions WHERE user_id = 'ann'",
        )
        .await;
        for search in [&*first, ANN, "order-1", " ann "] {
            let found = queue_of(read(Some(search), None, None).await.unwrap());
            assert_eq!((ids(&found), &*found.selected), (vec![first.clone()], ALL), "{search}");
        }
        assert!(ids(&queue_of(read(Some(ANN), Some("paused"), None).await.unwrap())).is_empty());
        assert_eq!(read(Some("\0"), None, None).await.unwrap_err().status, Status::Invalid);
        assert_eq!(read(None, Some("lost"), None).await.unwrap_err().status, Status::Invalid);

        let found = queue_of(read(Some(ANN), None, None).await.unwrap()).items.remove(0);
        assert_eq!(cell_words(&found.cells[0]), ["Oil", "2 pcs, every month"]);
        assert_eq!(found.cells[1].link, Some(Link::Entity(EntityRef { kind: USER_KIND.into(), id: ANN.into() })));
        *shop.store.store_fails.lock().unwrap() = Some(Status::Unavailable);
        let body = read(Some(ANN), None, None).await.unwrap();
        assert!(body.note.as_deref().is_some_and(|n| n.starts_with("The store did not answer")));
        assert_eq!(queue_of(body).items[0].cells[0].value, shop.product);
    })
    .await;
}

#[tokio::test]
async fn the_page_of_a_user_links_their_subscriptions() {
    on_own_database(async |pool| {
        let shop = Shop::new(pool, true).await;
        let id = shop.delivered().await.subscription.id;
        let of = |user: &str| EntityRef {
            kind: USER_KIND.into(),
            id: user.into(),
        };
        let rows = table_of(panel(&shop, OF_USER, Some(of(ANN))).await).rows;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].cells[0].link, Some(Link::Entity(subscription_ref(&id))));
        let none = panel(&shop, OF_USER, Some(of("bob"))).await.primitive;
        assert!(matches!(none, Primitive::Empty { .. }), "{none:?}");
    })
    .await;
}

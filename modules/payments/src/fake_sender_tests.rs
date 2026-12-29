use testdb::test_pool;

use super::*;
use crate::registry::Registry;
use crate::test_support::{migrated, unique};
use crate::webhooks::HELD_CHARGE_SQL;

#[tokio::test]
async fn the_pretended_provider_forgets_what_is_old_and_nobody_asks_about() {
    let Some(pool) = test_pool().await else { return };
    migrated(&pool).await;
    let run = unique(&pool).await;
    // An event of 91 days ago that was not taken stays, as does what a day has not passed for.
    for sql in [
        "INSERT INTO payments.fake_keys (key, request, answer, made_at) \
         SELECT 'old-key/' || $1, '{}'::jsonb, '{}'::jsonb, now() - interval '25 hours' \
          UNION ALL SELECT 'new-key/' || $1, '{}', '{}', now() - interval '23 hours'",
        "INSERT INTO payments.fake_events (id, kind, data, created_at, sent_at) \
         SELECT name || $1, 'none', '{}', now() - interval '91 days', now() - make_interval(days => sent) \
           FROM (VALUES ('old-event/', 91), ('new-event/', 89), ('unsent-event/', NULL)) AS e (name, sent)",
        "INSERT INTO payments.fake_savings (ref, customer_ref, language, created_at, expires_at) \
         SELECT name || $1, 'c', 'pl', now() - make_interval(hours => age), now() - make_interval(hours => age - 24) \
           FROM (VALUES ('old-saving/', 25), ('done-saving/', 25), ('new-saving/', 23), ('unsent-saving/', 25), \
                        ('waiting-saving/', 25), ('asked-saving/', 25), ('ended-saving/', 25)) AS s (name, age)",
        "INSERT INTO payments.savings (user_id, customer_id, provider, account, mode, return_url, language, saving_ref, state) \
         SELECT 'u', 'c', 'fake', 'pretended', 'test', 'https://shop.test/', 'pl', name || $1, state \
           FROM (VALUES ('asked-saving/', 'open'), ('ended-saving/', 'ended')) AS s (name, state)",
        "INSERT INTO payments.fake_events (id, kind, data) \
         SELECT 'saving-event/' || $1, 'saving', jsonb_build_object('ref', 'unsent-saving/' || $1)",
        "INSERT INTO payments.webhook_facts (provider, account, mode, event_id, fact, done_at) \
         SELECT 'fake', 'pretended', 'test', name || $1, \
                jsonb_build_object('saving', jsonb_build_object('saving_ref', name || $1)), done_at \
           FROM (VALUES ('done-saving/', now()), ('waiting-saving/', NULL)) AS f (name, done_at)",
    ] {
        sqlx::query(sql).bind(&run).execute(&pool).await.unwrap();
    }
    let sender = FakeSender {
        fake: Fake { pool: pool.clone() },
        webhooks: Arc::new(Webhooks {
            registry: Arc::new(Registry::built_in(pool.clone(), None)),
            held_charge: HELD_CHARGE_SQL,
        }),
    };
    sender.forget_old().await.unwrap();
    let left: Vec<String> = sqlx::query_scalar(
        "SELECT split_part(id, '/', 1) FROM (SELECT key AS id FROM payments.fake_keys \
           UNION ALL SELECT id FROM payments.fake_events UNION ALL SELECT ref FROM payments.fake_savings) AS every \
          WHERE id LIKE '%/' || $1 ORDER BY 1",
    )
    .bind(&run)
    .fetch_all(&pool)
    .await
    .unwrap();
    let stay = [
        "asked-saving",
        "new-event",
        "new-key",
        "new-saving",
        "saving-event",
        "unsent-event",
        "unsent-saving",
        "waiting-saving",
    ];
    assert_eq!(left, stay);
}

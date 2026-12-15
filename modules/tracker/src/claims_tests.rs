//! The claim lease ops: the race, the states a claim takes, expiry and takeover, renew, release,
//! the discovered-from link of a create, the purge release, `ready` and `my_claims`, against the
//! local Postgres, the in-memory authz and directory.

use opsapi::{Error, Status};
use sqlx::PgPool;
use std::time::Duration;

use trackerapi::{
    Claim, Item, Items, CLOSED_STATES, CONTRIBUTOR_ROLE, LINK_DISCOVERED_FROM, SOURCE_DISCOVERED,
    STATE_DONE, STATE_IN_PROGRESS, STATE_OPEN,
};

use crate::claims::FOREIGN_CLAIMS_CURSOR;
use crate::items::{CreateItem, AGENT_FOR_OWNER};
use crate::purge::sweep_tx;
use crate::query::encode_cursor;
use crate::service::MALFORMED_CURSOR;
use crate::test_support::{assert_refused, fixture, new_item, who, Fixture, AGENT, AGENT2, ALICE, BOB, CAROL};

fn items(f: &Fixture) -> &dyn Items {
    &f.projects
}

async fn pool() -> PgPool {
    testdb::test_pool().await.expect("live Postgres required")
}

/// A project `KEY` of ALICE (so its admin) where BOB is a contributor; CAROL holds nothing there.
async fn project(f: &Fixture, key: &str) -> String {
    let id = f.create(ALICE, key, false).await.unwrap().id;
    f.authz.grants(BOB, &id, CONTRIBUTOR_ROLE);
    id
}

async fn item(f: &Fixture, project: &str, title: &str, set: impl FnOnce(&mut CreateItem)) -> Item {
    let mut new = new_item(project, title);
    new.distinct_because = "a test item".into();
    set(&mut new);
    f.create_item(ALICE, new).await.unwrap()
}

async fn claim(f: &Fixture, user: &str, key: &str, claimed_for: &str) -> Result<Claim, Error> {
    items(f)
        .claim(who(user), key.into(), claimed_for.into(), "opus".into(), 0)
        .await
}

async fn lapse(pool: &PgPool, item: &Item) {
    sqlx::query("UPDATE tracker.items SET claim_expires_at = now() - interval '1 minute' WHERE id = $1::uuid")
        .bind(&item.id)
        .execute(pool)
        .await
        .unwrap();
}

async fn token_of(pool: &PgPool, item: &Item) -> Option<String> {
    sqlx::query_scalar("SELECT claim_token::text FROM tracker.items WHERE id = $1::uuid")
        .bind(&item.id)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn history_rows(pool: &PgPool, item: &Item) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM tracker.item_history WHERE item_id = $1::uuid")
        .bind(&item.id)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// The seconds left on the item's lease, by the database clock.
async fn lease_left(pool: &PgPool, item: &Item) -> f64 {
    sqlx::query_scalar(
        "SELECT extract(epoch FROM claim_expires_at - now())::float8 FROM tracker.items WHERE id = $1::uuid",
    )
    .bind(&item.id)
    .fetch_one(pool)
    .await
    .unwrap()
}

fn status<T: std::fmt::Debug>(result: Result<T, Error>) -> Status {
    result.unwrap_err().status
}

#[tokio::test]
async fn of_two_claims_one_wins_and_the_other_is_conflict() {
    let f = fixture().await;
    let p = project(&f, "CLR").await;
    let it = item(&f, &p, "race wombat", |_| {}).await;
    let won = claim(&f, ALICE, &it.key, "").await.unwrap();
    assert_eq!(
        (won.item.state.as_str(), won.item.version),
        (STATE_IN_PROGRESS, it.version + 1)
    );
    assert_eq!(won.item.claimed_by, "Alice#0001");
    assert_eq!(won.item.claim_model, "opus");
    assert!(!won.item.claim_expires_at.is_empty());
    assert_eq!(
        token_of(&pool().await, &it).await.as_deref(),
        Some(won.token.as_str())
    );
    assert_eq!(status(claim(&f, BOB, &it.key, "").await), Status::Conflict);
    // The holder's own second claim is refused as well: a lease is taken once.
    assert_eq!(
        status(claim(&f, ALICE, &it.key, "").await),
        Status::Conflict
    );
}

#[tokio::test]
async fn a_claim_waiting_on_a_concurrent_lease_answers_conflict_once_it_commits() {
    let f = fixture().await;
    let pool = pool().await;
    let p = project(&f, "CLW").await;
    let it = item(&f, &p, "racing tapir", |_| {}).await;
    // The other claim: its row lock and its live lease, not yet committed.
    let mut raw = pool.begin().await.unwrap();
    let raw_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *raw)
        .await
        .unwrap();
    let raw_token: String = sqlx::query_scalar(
        "UPDATE tracker.items SET state = 'in-progress', claimed_by = $2::uuid, claim_token = gen_random_uuid(), \
         claim_expires_at = now() + interval '10 minutes', version = version + 1 \
         WHERE id = $1::uuid RETURNING claim_token::text",
    )
    .bind(&it.id)
    .bind(BOB)
    .fetch_one(&mut *raw)
    .await
    .unwrap();
    let racing = claim(&f, ALICE, &it.key, "");
    let commit_once_blocked = async {
        for _ in 0..1000 {
            let blocked: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM pg_stat_activity WHERE $1 = ANY(pg_blocking_pids(pid)))",
            )
            .bind(raw_pid)
            .fetch_one(&pool)
            .await
            .unwrap();
            if blocked {
                raw.commit().await.unwrap();
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("the claim never waited on the held item row");
    };
    let (answer, ()) = tokio::join!(racing, commit_once_blocked);
    assert_eq!(status(answer), Status::Conflict);
    assert_eq!(token_of(&pool, &it).await, Some(raw_token));
}

#[tokio::test]
async fn a_done_item_is_not_claimable_and_leaving_in_progress_clears_the_claim() {
    let f = fixture().await;
    let pool = pool().await;
    let p = project(&f, "CLD").await;
    let it = item(&f, &p, "done quokka", |_| {}).await;
    let held = claim(&f, ALICE, &it.key, "Bob#0002").await.unwrap();
    let none = String::new;
    let done = items(&f)
        .set_state(
            who(ALICE),
            it.key.clone(),
            held.item.version,
            STATE_DONE.into(),
            none(),
            none(),
            none(),
            none(),
            none(),
            none(),
        )
        .await
        .unwrap();
    assert_eq!(
        (
            done.claimed_by.as_str(),
            done.claimed_for.as_str(),
            done.claim_model.as_str(),
            done.claim_expires_at.as_str()
        ),
        ("", "", "", "")
    );
    assert_eq!(token_of(&pool, &it).await, None);
    assert_eq!(
        status(
            items(&f)
                .renew(who(ALICE), it.key.clone(), held.token.clone(), 0)
                .await
        ),
        Status::Conflict
    );
    assert_eq!(status(claim(&f, ALICE, &it.key, "").await), Status::Invalid);
    // Every closed state of the vocabulary refuses a claim, not only done.
    for closed in CLOSED_STATES {
        let shut = item(&f, &p, &format!("{closed} quoll"), |_| {}).await;
        sqlx::query("UPDATE tracker.items SET state = $2 WHERE id = $1::uuid")
            .bind(&shut.id)
            .bind(closed)
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(
            status(claim(&f, ALICE, &shut.key, "").await),
            Status::Invalid,
            "{closed}"
        );
        assert_eq!(token_of(&pool, &shut).await, None, "{closed}");
    }
}

#[tokio::test]
async fn claimed_for_must_hold_a_role_and_ttl_is_60_to_3600_seconds() {
    let f = fixture().await;
    let p = project(&f, "CLM").await;
    let it = item(&f, &p, "member numbat", |_| {}).await;
    assert_eq!(
        status(claim(&f, ALICE, &it.key, "Carol#0003").await),
        Status::Invalid
    );
    assert_eq!(
        status(claim(&f, ALICE, &it.key, "Nobody#9999").await),
        Status::Invalid
    );
    for ttl in [59, 3601, -1] {
        let refused = items(&f)
            .claim(
                who(ALICE),
                it.key.clone(),
                String::new(),
                String::new(),
                ttl,
            )
            .await;
        assert_eq!(status(refused), Status::Invalid, "{ttl}");
    }
    // CAROL cannot read the private project: NotFound, never Forbidden.
    assert_eq!(
        status(claim(&f, CAROL, &it.key, "").await),
        Status::NotFound
    );
    assert_eq!(
        items(&f)
            .get_item(who(ALICE), it.key.clone())
            .await
            .unwrap()
            .item
            .state,
        STATE_OPEN
    );
    let ok = claim(&f, ALICE, &it.key, "Bob#0002").await.unwrap();
    assert_eq!(ok.item.claimed_for, "Bob#0002");
    let pool = pool().await;
    for ttl in [60, 3600] {
        let edge = item(&f, &p, &format!("ttl {ttl} numbat"), |_| {}).await;
        items(&f)
            .claim(who(ALICE), edge.key.clone(), String::new(), String::new(), ttl)
            .await
            .unwrap();
        let left = lease_left(&pool, &edge).await;
        assert!(((ttl - 5) as f64..=ttl as f64).contains(&left), "{ttl}: {left}");
    }
}

#[tokio::test]
async fn a_lapsed_lease_renews_until_a_takeover_mints_a_new_token() {
    let f = fixture().await;
    let pool = pool().await;
    let p = project(&f, "CLE").await;
    let it = item(&f, &p, "lapse bilby", |_| {}).await;
    let first = claim(&f, ALICE, &it.key, "").await.unwrap();
    lapse(&pool, &it).await;
    // Renew after the lapse, before any takeover: it lands and writes neither version nor history.
    let rows = history_rows(&pool, &it).await;
    let renewed = items(&f)
        .renew(who(ALICE), it.key.clone(), first.token.clone(), 120)
        .await
        .unwrap();
    assert_eq!(renewed.version, first.item.version);
    assert_eq!(history_rows(&pool, &it).await, rows);
    let left = lease_left(&pool, &it).await;
    assert!((115.0..=125.0).contains(&left), "{left}");
    assert_eq!(status(claim(&f, BOB, &it.key, "").await), Status::Conflict);
    lapse(&pool, &it).await;
    let taken = claim(&f, BOB, &it.key, "").await.unwrap();
    assert_ne!(taken.token, first.token);
    assert_eq!(taken.item.claimed_by, "Bob#0002");
    assert_eq!(
        status(
            items(&f)
                .renew(who(ALICE), it.key.clone(), first.token.clone(), 0)
                .await
        ),
        Status::Conflict
    );
    assert_eq!(
        status(
            items(&f)
                .unclaim(who(ALICE), it.key.clone(), first.token.clone())
                .await
        ),
        Status::Conflict
    );
    items(&f)
        .renew(who(BOB), it.key.clone(), taken.token.clone(), 0)
        .await
        .unwrap();
    assert_eq!(
        status(
            items(&f)
                .renew(who(BOB), it.key.clone(), String::new(), 0)
                .await
        ),
        Status::Invalid
    );
}

#[tokio::test]
async fn release_by_token_by_claimed_for_and_by_admin_but_not_by_another() {
    let f = fixture().await;
    let pool = pool().await;
    let p = project(&f, "CLU").await;
    let by_token = item(&f, &p, "token wallaby", |_| {}).await;
    let held = claim(&f, BOB, &by_token.key, "").await.unwrap();
    let open = items(&f)
        .unclaim(who(BOB), by_token.key.clone(), held.token.clone())
        .await
        .unwrap();
    assert_eq!(
        (open.state.as_str(), open.claimed_by.as_str(), open.version),
        (STATE_OPEN, "", held.item.version + 1)
    );
    assert_eq!(token_of(&pool, &by_token).await, None);
    assert_eq!(
        status(
            items(&f)
                .unclaim(who(BOB), by_token.key.clone(), String::new())
                .await
        ),
        Status::Invalid
    );

    let for_bob = item(&f, &p, "for bob platypus", |_| {}).await;
    claim(&f, ALICE, &for_bob.key, "Bob#0002").await.unwrap();
    let released = items(&f)
        .unclaim(who(BOB), for_bob.key.clone(), String::new())
        .await
        .unwrap();
    assert_eq!(
        (released.state.as_str(), released.claimed_for.as_str()),
        (STATE_OPEN, "")
    );

    let foreign = item(&f, &p, "foreign echidna", |_| {}).await;
    let alice_held = claim(&f, ALICE, &foreign.key, "").await.unwrap();
    assert_eq!(
        status(
            items(&f)
                .unclaim(who(BOB), foreign.key.clone(), String::new())
                .await
        ),
        Status::Forbidden
    );
    assert_eq!(
        token_of(&pool, &foreign).await.as_deref(),
        Some(alice_held.token.as_str())
    );

    // The holder itself, with no token and no claimed_for or admin, may not release either.
    let holder = item(&f, &p, "holder bandicoot", |_| {}).await;
    let bob_held = claim(&f, BOB, &holder.key, "").await.unwrap();
    assert_eq!(
        status(
            items(&f)
                .unclaim(who(BOB), holder.key.clone(), String::new())
                .await
        ),
        Status::Forbidden
    );
    assert_eq!(
        token_of(&pool, &holder).await.as_deref(),
        Some(bob_held.token.as_str())
    );

    let by_admin = item(&f, &p, "admin dingo", |_| {}).await;
    claim(&f, BOB, &by_admin.key, "").await.unwrap();
    let freed = items(&f)
        .unclaim(who(ALICE), by_admin.key.clone(), String::new())
        .await
        .unwrap();
    assert_eq!(freed.state, STATE_OPEN);
}

/// The `discovered-from` links of `item` as `(to_id, source)`.
async fn discovered(pool: &PgPool, item: &Item) -> Vec<(String, String)> {
    sqlx::query_as(
        "SELECT to_id, source FROM tracker.links WHERE from_id IN ($1, $2) AND kind = $3",
    )
    .bind(&item.id)
    .bind(&item.key)
    .bind(LINK_DISCOVERED_FROM)
    .fetch_all(pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn a_create_naming_a_held_claim_links_discovered_from() {
    let f = fixture().await;
    let pool = pool().await;
    let p = project(&f, "CLK").await;
    let parent = item(&f, &p, "parent kookaburra", |_| {}).await;
    let held = claim(&f, ALICE, &parent.key, "").await.unwrap();
    let child = item(&f, &p, "child lyrebird", |new| {
        new.claim_token = held.token.clone()
    })
    .await;
    let links = discovered(&pool, &child).await;
    assert_eq!(links.len(), 1, "{links:?}");
    assert!(
        links[0].0 == parent.id || links[0].0 == parent.key,
        "{links:?}"
    );
    assert_eq!(links[0].1, SOURCE_DISCOVERED);
    let plain = item(&f, &p, "plain cassowary", |_| {}).await;
    assert_eq!(discovered(&pool, &plain).await, Vec::new());

    let stray = |token: &str| {
        let mut new = new_item(&p, "stray emu");
        new.distinct_because = "a test item".into();
        new.claim_token = token.into();
        new
    };
    assert_eq!(
        status(
            f.create_checked(ALICE, stray("00000000-0000-4000-8000-000000000999"))
                .await
        ),
        Status::Invalid
    );
    // A claim held by another caller is not the caller's to name.
    f.authz.grants(CAROL, &p, CONTRIBUTOR_ROLE);
    assert_eq!(
        status(f.create_checked(CAROL, stray(&held.token)).await),
        Status::Invalid
    );
    // A lapsed lease names nothing active.
    lapse(&pool, &parent).await;
    assert_eq!(
        status(f.create_checked(ALICE, stray(&held.token)).await),
        Status::Invalid
    );
}

#[tokio::test]
async fn a_live_token_in_another_uuid_spelling_is_invalid() {
    let f = fixture().await;
    let pool = pool().await;
    let p = project(&f, "CLS").await;
    let it = item(&f, &p, "spelled tenrec", |_| {}).await;
    let held = claim(&f, ALICE, &it.key, "").await.unwrap();
    let upper = held.token.to_uppercase();
    assert_ne!(upper, held.token, "a token of digits alone has no upper case");
    for token in [upper, format!("{{{}}}", held.token)] {
        let mut new = new_item(&p, "spelled solenodon");
        new.distinct_because = "a test item".into();
        new.claim_token = token.clone();
        assert_eq!(
            status(f.create_checked(ALICE, new).await),
            Status::Invalid,
            "{token}"
        );
        assert_eq!(
            status(
                items(&f)
                    .renew(who(ALICE), it.key.clone(), token.clone(), 0)
                    .await
            ),
            Status::Invalid,
            "{token}"
        );
        assert_eq!(
            status(
                items(&f)
                    .unclaim(who(ALICE), it.key.clone(), token.clone())
                    .await
            ),
            Status::Invalid,
            "{token}"
        );
    }
    assert_eq!(
        token_of(&pool, &it).await.as_deref(),
        Some(held.token.as_str())
    );
}

/// The history rows of `item` naming BOB as actor, on-behalf-of or anywhere in the changes.
async fn naming_bob(pool: &PgPool, item: &Item) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM tracker.item_history WHERE item_id = $1::uuid \
         AND (actor = $2::uuid OR on_behalf_of = $2::uuid OR position($2 in changes::text) > 0)",
    )
    .bind(&item.id)
    .bind(BOB)
    .fetch_one(pool)
    .await
    .unwrap()
}

/// The purge history rows of `item` releasing a claim: their claimed_by, claimed_for and
/// claim_model changes as JSON text.
async fn release_row(
    pool: &PgPool,
    item: &Item,
) -> Vec<(Option<String>, Option<String>, Option<String>)> {
    sqlx::query_as(
        "SELECT (changes -> 'claimed_by')::text, (changes -> 'claimed_for')::text, \
                (changes -> 'claim_model')::text \
         FROM tracker.item_history WHERE item_id = $1::uuid AND reason = 'purge' AND changes ? 'claimed_by'",
    )
    .bind(&item.id)
    .fetch_all(pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn the_purge_releases_a_purged_users_claims() {
    let f = fixture().await;
    let pool = pool().await;
    let p = project(&f, "CLP").await;
    let held_by = item(&f, &p, "held by bob", |_| {}).await;
    claim(&f, BOB, &held_by.key, "").await.unwrap();
    let held_for = item(&f, &p, "held for bob", |_| {}).await;
    let for_bob = claim(&f, ALICE, &held_for.key, "Bob#0002").await.unwrap();
    for it in [&held_by, &held_for] {
        assert!(naming_bob(&pool, it).await > 0, "{}", it.key);
    }
    sqlx::query("INSERT INTO tracker.purged_users (user_id) VALUES ($1::uuid)")
        .bind(BOB)
        .execute(&pool)
        .await
        .unwrap();
    let mut tx = pool.begin().await.unwrap();
    sweep_tx(&mut tx, 100).await.unwrap();
    tx.commit().await.unwrap();
    // The release's history row: a purged id is JSON null, a surviving one stays, the model's old value.
    let opus = Some(r#"["opus", ""]"#.to_string());
    assert_eq!(
        release_row(&pool, &held_by).await,
        vec![(Some("[null, null]".to_string()), None, opus.clone())]
    );
    assert_eq!(
        release_row(&pool, &held_for).await,
        vec![(
            Some(format!(r#"["{ALICE}", null]"#)),
            Some("[null, null]".to_string()),
            opus
        )]
    );
    for it in [&held_by, &held_for] {
        let now = items(&f)
            .get_item(who(ALICE), it.key.clone())
            .await
            .unwrap()
            .item;
        assert_eq!(
            (
                now.state.as_str(),
                now.claimed_by.as_str(),
                now.claimed_for.as_str()
            ),
            (STATE_OPEN, "", ""),
            "{}",
            it.key
        );
        assert_eq!(token_of(&pool, it).await, None);
        assert_eq!(naming_bob(&pool, it).await, 0, "{}", it.key);
    }
    let after = items(&f)
        .get_item(who(ALICE), held_for.key.clone())
        .await
        .unwrap()
        .item;
    assert!(after.version > for_bob.item.version);
}

/// Test priorities whose positions agree neither with their names' order nor with the order the
/// test creates their items in.
const READY_PRIORITIES: [(&str, i16); 3] = [("ready-alpha", 40), ("ready-beta", 20), ("ready-gamma", 30)];

#[tokio::test]
async fn ready_orders_by_priority_position_then_n_and_leaves_out_live_claims() {
    let f = fixture().await;
    let pool = pool().await;
    for (name, position) in READY_PRIORITIES {
        sqlx::query(
            "INSERT INTO tracker.priorities (name, position) VALUES ($1, $2) \
             ON CONFLICT (name) DO UPDATE SET position = EXCLUDED.position, archived = false",
        )
        .bind(name)
        .bind(position)
        .execute(&pool)
        .await
        .unwrap();
    }
    let (alpha, beta, gamma) = ("ready-alpha", "ready-beta", "ready-gamma");
    let p = project(&f, "CLQ").await;
    let unprioritized = item(&f, &p, "none aardvark", |_| {}).await;
    let alpha_first = item(&f, &p, "alpha badger", |new| new.priority = alpha.into()).await;
    let gamma_one = item(&f, &p, "gamma cheetah", |new| new.priority = gamma.into()).await;
    let beta_one = item(&f, &p, "beta caracal", |new| new.priority = beta.into()).await;
    let live = item(&f, &p, "live dugong", |new| new.priority = beta.into()).await;
    claim(&f, ALICE, &live.key, "").await.unwrap();
    let lapsed = item(&f, &p, "lapsed eland", |new| new.priority = gamma.into()).await;
    claim(&f, ALICE, &lapsed.key, "").await.unwrap();
    lapse(&pool, &lapsed).await;
    let done = item(&f, &p, "done fossa", |new| new.priority = beta.into()).await;
    let none = String::new;
    items(&f)
        .set_state(
            who(ALICE),
            done.key.clone(),
            done.version,
            STATE_DONE.into(),
            none(),
            none(),
            none(),
            none(),
            none(),
            none(),
        )
        .await
        .unwrap();
    let in_progress = item(&f, &p, "unclaimed gecko", |_| {}).await;
    items(&f)
        .set_state(
            who(ALICE),
            in_progress.key.clone(),
            in_progress.version,
            STATE_IN_PROGRESS.into(),
            none(),
            none(),
            none(),
            none(),
            none(),
            none(),
        )
        .await
        .unwrap();
    let alpha_second = item(&f, &p, "alpha hare", |new| new.priority = alpha.into()).await;
    // Archived, so no other test's vocabulary listing sees them; ready still orders by them.
    let names: Vec<&str> = READY_PRIORITIES.iter().map(|(name, _)| *name).collect();
    sqlx::query("UPDATE tracker.priorities SET archived = true WHERE name = ANY($1)")
        .bind(&names)
        .execute(&pool)
        .await
        .unwrap();
    let page = items(&f).ready(who(BOB), p.clone(), 0).await.unwrap();
    let keys: Vec<&str> = page.items.iter().map(|it| it.key.as_str()).collect();
    assert_eq!(
        keys,
        vec![
            beta_one.key.as_str(),
            gamma_one.key.as_str(),
            lapsed.key.as_str(),
            alpha_first.key.as_str(),
            alpha_second.key.as_str(),
            unprioritized.key.as_str(),
            in_progress.key.as_str()
        ]
    );
    assert_eq!(page.next, "");
    let first = &page.items[0];
    assert_eq!(first.title.as_deref(), Some("beta caracal"));
    assert!(first.body.is_none() && first.id.is_none());
    assert_eq!(
        items(&f)
            .ready(who(BOB), p.clone(), 2)
            .await
            .unwrap()
            .items
            .len(),
        2
    );
    assert_eq!(
        status(items(&f).ready(who(CAROL), p.clone(), 0).await),
        Status::NotFound
    );
    assert_eq!(
        status(items(&f).ready(who(BOB), p.clone(), -1).await),
        Status::Invalid
    );
    sqlx::query("SELECT tracker.delete_project($1::uuid)")
        .bind(&p)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM tracker.priorities WHERE name = ANY($1)")
        .bind(&names)
        .execute(&pool)
        .await
        .unwrap();
}

#[tokio::test]
async fn my_claims_pages_across_projects_and_refuses_another_callers_cursor() {
    let f = fixture().await;
    let one = project(&f, "CLA").await;
    let two = project(&f, "CLB").await;
    let mut created = Vec::new();
    for (p, title) in [
        (&one, "first hyrax"),
        (&one, "second ibex"),
        (&one, "third iguana"),
        (&two, "fourth jackal"),
    ] {
        created.push(item(&f, p, title, |_| {}).await);
    }
    // Claimed newest first, so the rows' write order is the reverse of their n.
    let mut mine = Vec::new();
    for it in created.iter().rev() {
        claim(&f, ALICE, &it.key, "").await.unwrap();
        mine.push(it.key.clone());
    }
    let for_alice = item(&f, &two, "for alice kudu", |_| {}).await;
    claim(&f, BOB, &for_alice.key, "Alice#0001").await.unwrap();
    mine.push(for_alice.key);
    let bobs = item(&f, &one, "bobs own lemur", |_| {}).await;
    claim(&f, BOB, &bobs.key, "").await.unwrap();
    let released = item(&f, &one, "released mole", |_| {}).await;
    let gone = claim(&f, ALICE, &released.key, "").await.unwrap();
    items(&f)
        .unclaim(who(ALICE), released.key.clone(), gone.token)
        .await
        .unwrap();

    let first = items(&f)
        .my_claims(who(ALICE), String::new(), 4)
        .await
        .unwrap();
    assert_eq!(first.items.len(), 4);
    assert!(!first.next.is_empty());
    let second = items(&f)
        .my_claims(who(ALICE), first.next.clone(), 4)
        .await
        .unwrap();
    assert_eq!(second.next, "");
    let mut seen: Vec<String> = first
        .items
        .iter()
        .chain(&second.items)
        .map(|it| it.key.clone())
        .collect();
    let in_order = seen.clone();
    seen.sort();
    mine.sort();
    assert_eq!(seen, mine);
    // By project then n: each project's items are together and ascending.
    let projects: Vec<&str> = in_order
        .iter()
        .map(|key| key.split('-').next().unwrap())
        .collect();
    let mut grouped = projects.clone();
    grouped.dedup();
    assert_eq!(grouped.len(), 2, "{in_order:?}");
    let n_of = |key: &str| key.rsplit('-').next().unwrap().parse::<i64>().unwrap();
    let project_of = |key: &str| key.split('-').next().unwrap().to_string();
    for pair in in_order.windows(2) {
        if project_of(&pair[0]) == project_of(&pair[1]) {
            assert!(n_of(&pair[0]) < n_of(&pair[1]), "{in_order:?}");
        }
    }
    assert!(first
        .items
        .iter()
        .all(|it| it.claimed_by.is_some() && it.claim_expires_at.is_some()));
    assert_eq!(
        status(items(&f).my_claims(who(BOB), first.next.clone(), 3).await),
        Status::Invalid,
    );
    let refused = items(&f)
        .my_claims(who(BOB), first.next, 3)
        .await
        .unwrap_err();
    assert_eq!(refused.msg, FOREIGN_CLAIMS_CURSOR);
    // A list cursor names a project alone, so it is no claims cursor.
    let list_cursor = items(&f)
        .my_claims(who(ALICE), encode_cursor(&one, 1), 3)
        .await
        .unwrap_err();
    assert_eq!(
        (list_cursor.status, list_cursor.msg.as_str()),
        (Status::Invalid, MALFORMED_CURSOR)
    );
    let bob = items(&f)
        .my_claims(who(BOB), String::new(), 0)
        .await
        .unwrap();
    let mut bob_keys: Vec<String> = bob.items.into_iter().map(|it| it.key).collect();
    bob_keys.sort();
    assert_eq!(bob_keys.len(), 2, "{bob_keys:?}");

    // A claim for BOB in a project he no longer reads is not his to list.
    let three = project(&f, "CLC").await;
    let scoped = item(&f, &three, "scoped marmot", |_| {}).await;
    claim(&f, ALICE, &scoped.key, "Bob#0002").await.unwrap();
    let bob_keys = |page: trackerapi::ItemPage| -> Vec<String> { page.items.into_iter().map(|it| it.key).collect() };
    let held = bob_keys(items(&f).my_claims(who(BOB), String::new(), 0).await.unwrap());
    assert!(held.contains(&scoped.key), "{held:?}");
    f.authz.revokes(BOB, &three);
    let unread = bob_keys(items(&f).my_claims(who(BOB), String::new(), 0).await.unwrap());
    assert_eq!(unread.len(), 2, "{unread:?}");
    assert!(!unread.contains(&scoped.key), "{unread:?}");
}

#[tokio::test]
async fn an_agent_claims_for_its_owner_only() {
    let f = fixture().await;
    let swg = project(&f, "SWG").await;
    f.authz.grants(AGENT, &swg, CONTRIBUTOR_ROLE);
    f.agents.owns(BOB, AGENT);
    let (one, two) = (item(&f, &swg, "one", |_| {}).await, item(&f, &swg, "two", |_| {}).await);
    let (three, four) = (item(&f, &swg, "three", |_| {}).await, item(&f, &swg, "four", |_| {}).await);

    assert_refused(claim(&f, AGENT, &one.key, "Alice#0001").await, Status::Invalid, &format!("claimed_for: {AGENT_FOR_OWNER}"));
    let unnamed = claim(&f, AGENT, &one.key, "").await.unwrap().item;
    assert_eq!((unnamed.claimed_by.as_str(), unnamed.claimed_for.as_str()), ("Agent#0004", "Bob#0002"));
    assert_eq!(claim(&f, AGENT, &two.key, "Bob#0002").await.unwrap().item.claimed_for, "Bob#0002");
    // A human caller is unchanged.
    assert_eq!(claim(&f, BOB, &three.key, "Alice#0001").await.unwrap().item.claimed_for, "Alice#0001");
    assert_eq!(claim(&f, BOB, &four.key, "").await.unwrap().item.claimed_for, "");
}

/// An agent's claim names it delegate; a person's claim, one for another member too, leaves delegate
/// as it is; a later agent's claim replaces it; delegate survives `done`.
#[tokio::test]
async fn an_agents_claim_names_it_delegate() {
    let (f, pool) = (fixture().await, pool().await);
    let swg = project(&f, "SWG").await;
    f.authz.grants(CAROL, &swg, CONTRIBUTOR_ROLE);
    for agent in [AGENT, AGENT2] {
        f.authz.grants(agent, &swg, CONTRIBUTOR_ROLE);
        f.agents.owns(BOB, agent);
    }
    // The delegate is neither the claimant nor the claimed_for user, so a claim that set it would show.
    let it = item(&f, &swg, "delegated", |new| new.delegate = "Carol#0003".into()).await;

    let by_person = claim(&f, BOB, &it.key, "Alice#0001").await.unwrap().item;
    assert_eq!((by_person.claimed_by.as_str(), by_person.claimed_for.as_str()), ("Bob#0002", "Alice#0001"));
    assert_eq!(by_person.delegate, "Carol#0003");
    lapse(&pool, &it).await;
    assert_eq!(claim(&f, AGENT, &it.key, "").await.unwrap().item.delegate, "Agent#0004");
    lapse(&pool, &it).await;
    assert_eq!(claim(&f, BOB, &it.key, "").await.unwrap().item.delegate, "Agent#0004");
    lapse(&pool, &it).await;
    let held = claim(&f, AGENT2, &it.key, "").await.unwrap();
    assert_eq!(held.item.delegate, "Agent#0005");

    let none = String::new;
    items(&f)
        .set_state(who(ALICE), it.key.clone(), held.item.version, STATE_DONE.into(), none(), none(), none(), none(), none(), none())
        .await
        .unwrap();
    let done = items(&f).get_item(who(ALICE), it.key.clone()).await.unwrap().item;
    assert_eq!((done.state.as_str(), done.claimed_by.as_str(), done.delegate.as_str()), (STATE_DONE, "", "Agent#0005"));
}

/// An agent's claim while the agent lookup is down is Unavailable and writes nothing: it is never
/// read as a person's claim, which would leave delegate unset.
#[tokio::test]
async fn an_agents_claim_with_the_agent_lookup_down_is_unavailable_and_writes_nothing() {
    let (f, pool) = (fixture().await, pool().await);
    let swg = project(&f, "SWG").await;
    f.authz.grants(AGENT, &swg, CONTRIBUTOR_ROLE);
    f.agents.owns(BOB, AGENT);
    let it = item(&f, &swg, "lookup down", |_| {}).await;
    let rows = history_rows(&pool, &it).await;

    f.agents.go_down();
    assert_refused(claim(&f, AGENT, &it.key, "").await, Status::Unavailable, crate::items::AGENTS_UNAVAILABLE);
    assert_eq!(token_of(&pool, &it).await, None);
    assert_eq!(history_rows(&pool, &it).await, rows);
    let (state, delegate): (String, Option<String>) =
        sqlx::query_as("SELECT state, delegate::text FROM tracker.items WHERE id = $1::uuid")
            .bind(&it.id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!((state.as_str(), delegate), (STATE_OPEN, None));
}

/// The actor and `on_behalf_of` of the item's `unclaim` history rows.
async fn unclaim_rows(pool: &PgPool, item: &Item) -> Vec<(Option<String>, Option<String>)> {
    sqlx::query_as(
        "SELECT actor::text, on_behalf_of::text FROM tracker.item_history \
         WHERE item_id = $1::uuid AND reason = 'unclaim' ORDER BY version",
    )
    .bind(&item.id)
    .fetch_all(pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn an_agents_release_is_on_behalf_of_its_owner() {
    let (f, pool) = (fixture().await, pool().await);
    let swg = project(&f, "SWG").await;
    f.authz.grants(AGENT, &swg, CONTRIBUTOR_ROLE);
    f.agents.owns(BOB, AGENT);
    let (by_agent, by_human) = (item(&f, &swg, "agent mole", |_| {}).await, item(&f, &swg, "human mole", |_| {}).await);

    let held = claim(&f, AGENT, &by_agent.key, "").await.unwrap();
    items(&f).unclaim(who(AGENT), by_agent.key.clone(), held.token).await.unwrap();
    assert_eq!(unclaim_rows(&pool, &by_agent).await, [(Some(AGENT.to_string()), Some(BOB.to_string()))]);

    let held = claim(&f, BOB, &by_human.key, "").await.unwrap();
    items(&f).unclaim(who(BOB), by_human.key.clone(), held.token).await.unwrap();
    assert_eq!(unclaim_rows(&pool, &by_human).await, [(Some(BOB.to_string()), None)]);

    let again = claim(&f, AGENT, &by_agent.key, "").await.unwrap();
    f.agents.go_down();
    assert_refused(
        items(&f).unclaim(who(AGENT), by_agent.key.clone(), again.token).await,
        Status::Unavailable,
        crate::items::AGENTS_UNAVAILABLE,
    );
}

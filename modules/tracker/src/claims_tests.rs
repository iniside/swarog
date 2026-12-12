//! The claim lease ops: the race, the states a claim takes, expiry and takeover, renew, release,
//! the discovered-from link of a create, the purge release, `ready` and `my_claims`, against the
//! local Postgres, the in-memory authz and directory.

use opsapi::{Error, Status};
use sqlx::PgPool;
use trackerapi::{
    Claim, Item, Items, CONTRIBUTOR_ROLE, LINK_DISCOVERED_FROM, SOURCE_DISCOVERED, STATE_DONE,
    STATE_IN_PROGRESS, STATE_OPEN,
};

use crate::claims::FOREIGN_CLAIMS_CURSOR;
use crate::items::CreateItem;
use crate::purge::sweep_tx;
use crate::query::encode_cursor;
use crate::service::MALFORMED_CURSOR;
use crate::test_support::{fixture, new_item, who, Fixture, ALICE, BOB, CAROL};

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
}

#[tokio::test]
async fn claimed_for_must_hold_a_role_and_the_caps_are_checked() {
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
    let unlapsed: bool = sqlx::query_scalar(
        "SELECT claim_expires_at > now() FROM tracker.items WHERE id = $1::uuid",
    )
    .bind(&it.id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(unlapsed);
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
async fn the_purge_releases_a_purged_users_claims() {
    let f = fixture().await;
    let pool = pool().await;
    let p = project(&f, "CLP").await;
    let held_by = item(&f, &p, "held by bob", |_| {}).await;
    claim(&f, BOB, &held_by.key, "").await.unwrap();
    let held_for = item(&f, &p, "held for bob", |_| {}).await;
    let for_bob = claim(&f, ALICE, &held_for.key, "Bob#0002").await.unwrap();
    sqlx::query("INSERT INTO tracker.purged_users (user_id) VALUES ($1::uuid)")
        .bind(BOB)
        .execute(&pool)
        .await
        .unwrap();
    let mut tx = pool.begin().await.unwrap();
    sweep_tx(&mut tx, 100).await.unwrap();
    tx.commit().await.unwrap();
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
        let naming: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM tracker.item_history WHERE item_id = $1::uuid \
             AND (actor = $2::uuid OR on_behalf_of = $2::uuid OR position($2 in changes::text) > 0)",
        )
        .bind(&it.id)
        .bind(BOB)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(naming, 0, "{}", it.key);
    }
    let after = items(&f)
        .get_item(who(ALICE), held_for.key.clone())
        .await
        .unwrap()
        .item;
    assert!(after.version > for_bob.item.version);
}

#[tokio::test]
async fn ready_orders_by_priority_then_n_and_leaves_out_live_claims() {
    let f = fixture().await;
    let pool = pool().await;
    let p = project(&f, "CLQ").await;
    let unprioritized = item(&f, &p, "none aardvark", |_| {}).await;
    let later = item(&f, &p, "later badger", |new| new.priority = "later".into()).await;
    let now = item(&f, &p, "now cheetah", |new| new.priority = "now".into()).await;
    let live = item(&f, &p, "live dugong", |new| new.priority = "now".into()).await;
    claim(&f, ALICE, &live.key, "").await.unwrap();
    let lapsed = item(&f, &p, "lapsed eland", |new| new.priority = "later".into()).await;
    claim(&f, ALICE, &lapsed.key, "").await.unwrap();
    lapse(&pool, &lapsed).await;
    let done = item(&f, &p, "done fossa", |new| new.priority = "now".into()).await;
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
        )
        .await
        .unwrap();
    let page = items(&f).ready(who(BOB), p.clone(), 0).await.unwrap();
    let keys: Vec<&str> = page.items.iter().map(|it| it.key.as_str()).collect();
    assert_eq!(
        keys,
        vec![
            now.key.as_str(),
            later.key.as_str(),
            lapsed.key.as_str(),
            unprioritized.key.as_str(),
            in_progress.key.as_str()
        ]
    );
    assert_eq!(page.next, "");
    let first = &page.items[0];
    assert_eq!(first.title.as_deref(), Some("now cheetah"));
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
        status(items(&f).ready(who(BOB), p, -1).await),
        Status::Invalid
    );
}

#[tokio::test]
async fn my_claims_pages_across_projects_and_refuses_another_callers_cursor() {
    let f = fixture().await;
    let one = project(&f, "CLA").await;
    let two = project(&f, "CLB").await;
    let mut mine = Vec::new();
    for (p, title) in [
        (&one, "first hyrax"),
        (&one, "second ibex"),
        (&two, "third jackal"),
    ] {
        let it = item(&f, p, title, |_| {}).await;
        claim(&f, ALICE, &it.key, "").await.unwrap();
        mine.push(it.key);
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
        .my_claims(who(ALICE), String::new(), 3)
        .await
        .unwrap();
    assert_eq!(first.items.len(), 3);
    assert!(!first.next.is_empty());
    let second = items(&f)
        .my_claims(who(ALICE), first.next.clone(), 3)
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
}

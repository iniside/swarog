//! Admin tests. The pure helpers run with no DB. The session-auth matrix —
//! login/lockout/CSRF/logout/cookie flags plus the durable `admin.action` emits — targets
//! the local Postgres (the test DB) and gets its pool from `testdb`: an unreachable
//! cluster FAILS the run.

mod auth;
mod env;
mod labels;
mod panels;
mod resolve;
mod support;

use super::*;
use self::support::*;

// ---- shared helpers -----------------------------------------------------------

// ---- claim and click-claim concurrency and windows -----------------------------------
//
// No test races a real clock: a window is crossed by setting `claimed_at` or `consumed_at`
// in the row, and an overlap is held open by a provider waiting on a `Notify`.

/// Two POSTs of one form instance invoke once: while the first holds the claim (its invoke
/// held open) the second gets the repeated answer, a toast to htmx and a bare 303 without a
/// flash otherwise, and so does a POST after completion (the tombstone). A claim abandoned
/// 31 s ago is taken over; one 1 s old still holds.
#[tokio::test(flavor = "multi_thread")]
async fn one_form_instance_posted_twice_invokes_once() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-form-claim");
    let cookie = operator_cookie(&pool, &user).await;
    let ledger = Held::new(player_owner(module("ledger", Vec::new(), vec![modal_form("adjust")], true)), &user);
    let engine = Arc::new(sourced(vec![ledger.clone() as Arc<dyn controlplane::Provider>]).await);
    let modal = "/admin/_action/ledger/adjust?entity=player:p-1";
    let post = "/admin/_action/ledger/adjust";

    let (_, raw) = portal_get(&engine, &st, &cookie, modal).await;
    let body = format!("_csrf=csrf&_form={}", form_id_of(&raw));
    ledger.hold.store(true, Ordering::SeqCst);
    let first = spawn_post(&engine, &st, &cookie, post, &body);
    ledger.wait_entered().await;
    for htmx in [true, false] {
        let resp = portal_send(&engine, &st, &cookie, post, &body, htmx);
        assert_repeated(&pool, &user, resp, htmx, "a POST while the first holds the claim").await;
    }
    ledger.release.notify_one();
    assert_completed(&first.await.unwrap(), "the first POST");
    for htmx in [true, false] {
        let resp = portal_send(&engine, &st, &cookie, post, &body, htmx);
        assert_repeated(&pool, &user, resp, htmx, "a POST after completion").await;
    }
    assert_eq!(ledger.calls().len(), 1, "one form instance invokes once");

    let (_, raw) = portal_get(&engine, &st, &cookie, modal).await;
    let held = form_id_of(&raw);
    set_ago(&pool, &held, "claimed_at", 1).await;
    let held_body = format!("_csrf=csrf&_form={held}");
    let resp = portal_send(&engine, &st, &cookie, post, &held_body, false);
    assert_repeated(&pool, &user, resp, false, "a claim taken 1 s ago").await;
    assert_eq!(ledger.calls().len(), 1, "a claim taken 1 s ago still holds");
    set_ago(&pool, &held, "claimed_at", 31).await;
    let resp = portal_send(&engine, &st, &cookie, post, &held_body, false).await;
    assert_completed(&resp, "a claim taken 31 s ago");
    assert_eq!(ledger.calls().len(), 2, "a claim abandoned 31 s ago is taken over");

    cleanup_user(&pool, &user).await;
}

/// A `multi` modal stores the set it was opened on, repeats dropped; a POST naming an item set
/// of its own is refused before the provider, and the submit invokes on exactly the stored set.
#[tokio::test(flavor = "multi_thread")]
async fn a_multi_submit_invokes_on_the_stored_set_and_never_the_posted_one() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-multi-set");
    let cookie = operator_cookie(&pool, &user).await;
    let ledger = Held::new(player_owner(module("ledger", Vec::new(), vec![multi_confirm("unlock")], true)), &user);
    *ledger.prepared.lock().unwrap() = Ok(Then::Confirm(confirm_spec(None)));
    let engine = Arc::new(sourced(vec![ledger.clone() as Arc<dyn controlplane::Provider>]).await);
    let post = "/admin/_action/ledger/unlock";

    let (status, raw) = portal_get(&engine, &st, &cookie, &items_url("unlock", &["l-1", "l-2", "l-1"])).await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    let form_id = form_id_of(&raw);
    for extra in ["items=l-9", "_item=l-9"] {
        let body = format!("_csrf=csrf&_form={form_id}&{extra}");
        let (status, raw) = portal_post(&engine, &st, &cookie, post, &body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{extra}: {raw}");
        assert!(ledger.calls().is_empty(), "{extra}: never reaches the provider");
    }
    let resp = portal_send(&engine, &st, &cookie, post, &format!("_csrf=csrf&_form={form_id}"), false).await;
    assert_completed(&resp, "the confirmed set");
    let calls = ledger.calls();
    assert_eq!(calls.len(), 1, "one invoke");
    assert_eq!(calls[0].items, vec!["l-1".to_string(), "l-2".to_string()], "the stored set, repeats dropped");
    assert_eq!(calls[0].item, None, "a set carries no single item");

    cleanup_user(&pool, &user).await;
}

/// A `multi` modal opened on an empty item or more than `MAX_SELECTED` distinct items is a 400
/// before `prepare`; repeats are dropped before the cap, so a set at the cap opens.
#[tokio::test(flavor = "multi_thread")]
async fn a_multi_modal_refuses_an_empty_or_over_cap_set_before_the_provider() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-multi-cap");
    let cookie = operator_cookie(&pool, &user).await;
    let unlock = ActionDecl { prepare: true, ..multi_confirm("unlock") };
    let ledger = Held::new(player_owner(module("ledger", Vec::new(), vec![unlock], true)), &user);
    *ledger.prepared.lock().unwrap() = Ok(Then::Confirm(confirm_spec(None)));
    let engine = Arc::new(sourced(vec![ledger.clone() as Arc<dyn controlplane::Provider>]).await);
    let ids: Vec<String> = (0..=controlplane::MAX_SELECTED).map(|i| format!("l-{i}")).collect();
    let ids: Vec<&str> = ids.iter().map(String::as_str).collect();

    let (status, raw) = portal_get(&engine, &st, &cookie, &items_url("unlock", &[""])).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "an empty item: {raw}");
    assert!(raw.contains("an item is empty"), "the portal refuses the set itself: {raw}");
    let (status, raw) = portal_get(&engine, &st, &cookie, &items_url("unlock", &ids)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "MAX_SELECTED + 1 items: {raw}");
    assert!(raw.contains("select at most"), "the portal refuses the set itself: {raw}");
    assert_eq!(ledger.prepares.load(Ordering::SeqCst), 0, "a refused set never reaches the provider");
    assert!(crate::engine::actions::item_set(Vec::new()).is_err(), "an empty set is refused");

    let mut at_cap = ids[..controlplane::MAX_SELECTED].to_vec();
    at_cap.push(ids[0]);
    let (status, raw) = portal_get(&engine, &st, &cookie, &items_url("unlock", &at_cap)).await;
    assert_eq!(status, StatusCode::OK, "MAX_SELECTED items and a repeat: {raw}");
    assert_eq!(ledger.prepares.load(Ordering::SeqCst), 1, "a set at the cap is prepared");
    assert!(ledger.calls().is_empty());

    cleanup_user(&pool, &user).await;
}

/// An item set is refused on an action that is not `multi`: at modal open (400, no
/// `prepare`), and at submit when the action stopped being `multi` after the modal opened
/// (400, no invoke).
#[tokio::test(flavor = "multi_thread")]
async fn an_item_set_on_a_non_multi_action_is_a_400_without_a_provider_call() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-multi-admit");
    let cookie = operator_cookie(&pool, &user).await;
    let single = || ActionDecl { multi: false, prepare: true, ..multi_confirm("unlock") };
    let plain = Held::new(player_owner(module("ledger", Vec::new(), vec![single()], true)), &user);
    *plain.prepared.lock().unwrap() = Ok(Then::Confirm(confirm_spec(None)));
    let plain_engine = Arc::new(sourced(vec![plain.clone() as Arc<dyn controlplane::Provider>]).await);
    let multi = Held::new(player_owner(module("ledger", Vec::new(), vec![multi_confirm("unlock")], true)), &user);
    *multi.prepared.lock().unwrap() = Ok(Then::Confirm(confirm_spec(None)));
    let multi_engine = Arc::new(sourced(vec![multi.clone() as Arc<dyn controlplane::Provider>]).await);

    let (status, raw) = portal_get(&plain_engine, &st, &cookie, &items_url("unlock", &["l-1"])).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{raw}");
    assert!(raw.contains("does not run on selected rows"), "the portal refuses the open: {raw}");
    assert_eq!(plain.prepares.load(Ordering::SeqCst), 0, "a refused open never prepares");

    let (status, raw) = portal_get(&multi_engine, &st, &cookie, &items_url("unlock", &["l-1", "l-2"])).await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    let body = format!("_csrf=csrf&_form={}", form_id_of(&raw));
    let (status, raw) = portal_post(&plain_engine, &st, &cookie, "/admin/_action/ledger/unlock", &body).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{raw}");
    assert!(raw.contains("does not run on selected rows"), "the portal refuses the submit: {raw}");
    assert!(plain.calls().is_empty() && multi.calls().is_empty(), "a refused submit never invokes");

    cleanup_user(&pool, &user).await;
}

/// A `multi` action that is not a valid one (a `Then::Confirm` off a table row, one without
/// `prepare`, a `Then::Form` with modes) answers 503 at modal open, and so does a prepared form
/// with modes on a set; a `multi` `Then::Invoke` opens no modal at all (400). A modal opened
/// while the action was valid is refused at submit once it is not. None invokes the provider.
#[tokio::test(flavor = "multi_thread")]
async fn an_invalid_multi_decl_opens_no_modal() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-multi-decl");
    let cookie = operator_cookie(&pool, &user).await;
    let row = ActionPoint::RowAction("player".to_string());
    let off_table = ActionDecl { point: row, ..multi_confirm("wipe") };
    let invoke = ActionDecl { then: Then::Invoke, ..multi_confirm("unlock") };
    let unprepared = ActionDecl { prepare: false, ..multi_confirm("bare") };
    let moded = ActionDecl { then: Then::Form(moded_spec(vec![form_mode("tag", "Tag")])), ..multi_confirm("tag") };
    let actions = vec![off_table, invoke, unprepared, moded];
    let ledger = Held::new(player_owner(module("ledger", Vec::new(), actions, true)), &user);
    *ledger.prepared.lock().unwrap() = Ok(Then::Confirm(confirm_spec(None)));
    let engine = Arc::new(sourced(vec![ledger.clone() as Arc<dyn controlplane::Provider>]).await);

    let (status, raw) = portal_get(&engine, &st, &cookie, &items_url("wipe", &["l-1"])).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{raw}");
    let (status, raw) = portal_get(&engine, &st, &cookie, &items_url("unlock", &["l-1"])).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{raw}");
    assert!(raw.contains("has no modal"), "{raw}");
    let (status, raw) = portal_get(&engine, &st, &cookie, &items_url("bare", &["l-1"])).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{raw}");
    assert!(raw.contains("not prepare"), "{raw}");
    let (status, raw) = portal_get(&engine, &st, &cookie, &items_url("tag", &["l-1"])).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{raw}");
    assert!(raw.contains("has modes"), "{raw}");
    assert_eq!(ledger.prepares.load(Ordering::SeqCst), 0, "an invalid decl never prepares");
    assert!(ledger.calls().is_empty());

    let pick = ActionDecl { then: Then::Form(moded_spec(Vec::new())), ..multi_confirm("pick") };
    let picked = Held::new(player_owner(module("ledger", Vec::new(), vec![pick], true)), &user);
    *picked.prepared.lock().unwrap() = Ok(Then::Form(moded_spec(vec![form_mode("pick", "Pick")])));
    let picked_engine = Arc::new(sourced(vec![picked.clone() as Arc<dyn controlplane::Provider>]).await);
    let (status, raw) = portal_get(&picked_engine, &st, &cookie, &items_url("pick", &["l-1"])).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{raw}");
    assert!(raw.contains("prepared a form with modes for selected rows"), "{raw}");

    let valid = Held::new(player_owner(module("ledger", Vec::new(), vec![multi_confirm("bare")], true)), &user);
    *valid.prepared.lock().unwrap() = Ok(Then::Confirm(confirm_spec(None)));
    let valid_engine = Arc::new(sourced(vec![valid.clone() as Arc<dyn controlplane::Provider>]).await);
    let (status, raw) = portal_get(&valid_engine, &st, &cookie, &items_url("bare", &["l-1", "l-2"])).await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    let body = format!("_csrf=csrf&_form={}", form_id_of(&raw));
    let (status, raw) = portal_post(&engine, &st, &cookie, "/admin/_action/ledger/bare", &body).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{raw}");
    assert!(raw.contains("does not run on selected rows"), "the portal refuses the submit: {raw}");
    assert!(ledger.calls().is_empty() && picked.calls().is_empty() && valid.calls().is_empty());

    cleanup_user(&pool, &user).await;
}

/// A confirmed `multi` submit writes one `admin.action` whose detail counts the set and
/// carries the Ok message; a single-item submit still records only `ok`.
#[tokio::test(flavor = "multi_thread")]
async fn a_multi_invoke_records_one_audit_row_with_the_count_and_message() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-multi-audit");
    let cookie = operator_cookie(&pool, &user).await;
    let single = ActionDecl { multi: false, ..multi_confirm("wipe") };
    let actions = vec![multi_confirm("unlock"), single];
    let ledger = Held::new(player_owner(module("ledger", Vec::new(), actions, true)), &user);
    *ledger.prepared.lock().unwrap() = Ok(Then::Confirm(confirm_spec(None)));
    let engine = Arc::new(sourced(vec![ledger.clone() as Arc<dyn controlplane::Provider>]).await);

    let (_, raw) = portal_get(&engine, &st, &cookie, &items_url("unlock", &["l-1", "l-2"])).await;
    let body = format!("_csrf=csrf&_form={}", form_id_of(&raw));
    let resp = portal_send(&engine, &st, &cookie, "/admin/_action/ledger/unlock", &body, false).await;
    assert_completed(&resp, "the multi submit");
    assert_eq!(action_rows(&pool, "actor", &user, "ledger.unlock").await, 1, "one admin.action per submit");
    assert_eq!(action_detail(&pool, &user, "ledger.unlock").await, format!("2 items: ok: {user}"));

    let (_, raw) = portal_get(&engine, &st, &cookie, "/admin/_action/ledger/wipe?item=l-1").await;
    let body = format!("_csrf=csrf&_form={}", form_id_of(&raw));
    let resp = portal_send(&engine, &st, &cookie, "/admin/_action/ledger/wipe", &body, false).await;
    assert_completed(&resp, "the single submit");
    assert_eq!(action_detail(&pool, &user, "ledger.wipe").await, "ok");

    cleanup_user(&pool, &user).await;
}

/// A release by a claim that was taken over matches only its own `claimed_at`: it leaves
/// the new claim held and unconsumed, and the new holder's release still ends it.
#[tokio::test(flavor = "multi_thread")]
async fn a_late_release_after_a_takeover_leaves_the_new_claim() {
    use crate::engine::{actions, forms};
    let Some(pool) = test_pool().await else { return };
    ensure_schema(&pool).await;
    let who = actions::Claimant {
        login: uniq("t-late-release"),
        module: "ledger".to_string(),
        action: "kick".to_string(),
    };
    let id = actions::click_row_id(&who, None, None);
    forms::upsert_click(&pool, &id, &who, None, None).await.unwrap();
    forms::claim_click(&pool, &id, &who).await.unwrap().expect("a free row is claimed");
    // The first claim as its holder saw it, taken 31 s ago and so open to a takeover.
    set_ago(&pool, &id, "claimed_at", 31).await;
    let late = forms::lookup(&pool, &id).await.unwrap().0.expect("the row");
    let taken = forms::claim_click(&pool, &id, &who).await.unwrap().expect("an abandoned claim is taken over");
    assert_ne!(taken.claimed_at, late.claimed_at);
    let state = || async {
        sqlx::query_as::<_, (Option<i64>, bool)>(
            "SELECT (extract(epoch FROM claimed_at) * 1000000)::bigint, consumed_at IS NOT NULL \
             FROM admin.forms WHERE id = $1",
        )
        .bind(&id)
        .fetch_one(&pool)
        .await
        .unwrap()
    };

    forms::settle(&pool, &late, false).await;
    assert_eq!(state().await, (taken.claimed_at, false), "a late release leaves the takeover held");
    forms::settle(&pool, &late, true).await;
    assert_eq!(state().await, (taken.claimed_at, false), "a late consume leaves the takeover unconsumed");
    forms::settle(&pool, &taken, false).await;
    assert_eq!(state().await, (None, false), "the holder's own release ends the claim");

    let _ = sqlx::query("DELETE FROM admin.forms WHERE id = $1").bind(&id).execute(&pool).await;
}

/// The token-less click claim: a burst on one button invokes once and the rest get the
/// repeated answer. Past the 5 s repeat window the next click invokes as the next
/// `generation` with a new `request_id`; the retry of a released claim keeps its
/// `request_id`; an expired row invokes rather than refusing; a deleted row's next click
/// has a `request_id` no earlier click had.
#[tokio::test(flavor = "multi_thread")]
async fn a_click_claim_invokes_once_per_burst_and_keys_its_request_id() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-click-claim");
    let cookie = operator_cookie(&pool, &user).await;
    let kick = vec![action_decl("kick", ActionPoint::RowAction("player".to_string()), true)];
    let ledger = Held::new(player_owner(module("ledger", Vec::new(), kick, true)), &user);
    let engine = Arc::new(sourced(vec![ledger.clone() as Arc<dyn controlplane::Provider>]).await);
    let (post, body) = ("/admin/_action/ledger/kick", "_csrf=csrf&_entity=player:p-1");
    let who = crate::engine::actions::Claimant {
        login: user.clone(),
        module: "ledger".to_string(),
        action: "kick".to_string(),
    };
    let id = crate::engine::actions::click_row_id(&who, Some(&player_ref("p-1")), None);

    ledger.hold.store(true, Ordering::SeqCst);
    let first = spawn_post(&engine, &st, &cookie, post, body);
    ledger.wait_entered().await;
    for htmx in [true, false] {
        let resp = portal_send(&engine, &st, &cookie, post, body, htmx);
        assert_repeated(&pool, &user, resp, htmx, "a click while the first holds the claim").await;
    }
    ledger.release.notify_one();
    assert_completed(&first.await.unwrap(), "the first click");
    assert_eq!(ledger.calls().len(), 1, "a burst on one button invokes once");
    let (first_id, first_generation) = (ledger.last_request_id(), generation_of(&pool, &id).await);

    set_ago(&pool, &id, "consumed_at", 6).await;
    assert_completed(&portal_send(&engine, &st, &cookie, post, body, false).await, "a click past 5 s");
    assert_eq!(ledger.calls().len(), 2, "a click past the repeat window invokes again");
    assert_eq!(generation_of(&pool, &id).await, first_generation + 1, "as the next generation");
    let again_id = ledger.last_request_id();
    assert_ne!(again_id, first_id, "a deliberate repeat has a new request id");

    let refused = BTreeMap::from([("why".to_string(), "refused".to_string())]);
    *ledger.outcome.lock().unwrap() = InvokeOutcome::FieldErrors(refused);
    set_ago(&pool, &id, "consumed_at", 6).await;
    let resp = portal_send(&engine, &st, &cookie, post, body, true).await;
    assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY, "field errors release the claim");
    let released_id = ledger.last_request_id();
    assert_ne!(released_id, again_id, "a click past the window is the next generation");
    let resp = portal_send(&engine, &st, &cookie, post, body, true).await;
    assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(ledger.calls().len(), 4, "the retry of a released claim invokes");
    assert_eq!(ledger.last_request_id(), released_id, "the retry of a released claim keeps its request id");

    *ledger.outcome.lock().unwrap() = done(&user);
    sqlx::query("UPDATE admin.forms SET expires_at = now() - interval '1 second' WHERE id = $1")
        .bind(&id)
        .execute(&pool)
        .await
        .unwrap();
    assert_completed(&portal_send(&engine, &st, &cookie, post, body, false).await, "a click on an expired row");
    assert_eq!(ledger.calls().len(), 5, "a click on an expired row invokes");

    let earlier: Vec<String> = ledger.calls().iter().filter_map(|c| c.request_id.clone()).collect();
    sqlx::query("DELETE FROM admin.forms WHERE id = $1").bind(&id).execute(&pool).await.unwrap();
    assert_completed(&portal_send(&engine, &st, &cookie, post, body, false).await, "a click on a deleted row");
    assert_eq!(ledger.calls().len(), 6, "a click on a deleted row invokes");
    let fresh = ledger.last_request_id();
    assert!(!earlier.contains(&fresh), "a re-inserted row's request id is new: {fresh} in {earlier:?}");

    cleanup_user(&pool, &user).await;
}

/// A claim whose `Retry` fails again answers repeated-click without a third attempt, on the
/// form path and the click path: the row stays free, so the classify reads `Retry`, while a
/// trigger skips (and counts) every claim of it; the provider is never called.
#[tokio::test(flavor = "multi_thread")]
async fn a_retry_that_fails_again_answers_repeated_without_a_third_attempt() {
    use crate::engine::{actions, forms};
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-retry-again");
    let cookie = operator_cookie(&pool, &user).await;
    let kick = action_decl("kick", ActionPoint::RowAction("player".to_string()), true);
    let ledger = Held::new(player_owner(module("ledger", Vec::new(), vec![modal_form("adjust"), kick], true)), &user);
    let engine = Arc::new(sourced(vec![ledger.clone() as Arc<dyn controlplane::Provider>]).await);
    let tally = actions::Claimant { login: user.clone(), module: "ledger".to_string(), action: "tally".to_string() };
    let claimant = |action: &str| actions::Claimant {
        login: user.clone(),
        module: "ledger".to_string(),
        action: action.to_string(),
    };

    let (_, raw) = portal_get(&engine, &st, &cookie, "/admin/_action/ledger/adjust?entity=player:p-1").await;
    let form_id = form_id_of(&raw);
    let entity = player_ref("p-1");
    let click_id = actions::click_row_id(&claimant("kick"), Some(&entity), None);
    let paths = [
        ("adjust", form_id.clone(), format!("_csrf=csrf&_form={form_id}"), "the form path"),
        ("kick", click_id, "_csrf=csrf&_entity=player:p-1".to_string(), "the click path"),
    ];
    for (action, id, body, why) in paths {
        let counter = actions::click_row_id(&tally, None, Some(action));
        forms::upsert_click(&pool, &counter, &tally, None, Some(action)).await.unwrap();
        let stall = stall_claims(&pool, &uniq("t-stall"), &id, &counter).await;
        let uri = format!("/admin/_action/ledger/{action}");
        assert_repeated(&pool, &user, portal_send(&engine, &st, &cookie, &uri, &body, true), true, why).await;
        drop(stall);
        assert_eq!(generation_of(&pool, &counter).await, 2, "{why}: one claim and one retry, no third");
    }
    assert!(ledger.calls().is_empty(), "a stalled claim never reaches the provider");

    cleanup_user(&pool, &user).await;
}

/// A `_form` that is missing, expired, another login's or minted for another action is
/// refused with 400 before the provider runs; so is a computed `click:` row id posted as
/// `_form`, whether its click row is free, claimed or consumed. A fresh instance posted to
/// its own action still invokes.
#[tokio::test(flavor = "multi_thread")]
async fn a_form_id_classified_as_reject_is_a_400_with_no_call() {
    use crate::engine::{actions, forms};
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let (user, other) = (uniq("t-form-reject"), uniq("t-form-reject-other"));
    let (cookie, other_cookie) = (operator_cookie(&pool, &user).await, operator_cookie(&pool, &other).await);
    let kick = action_decl("kick", ActionPoint::RowAction("player".to_string()), true);
    let actions_ = vec![modal_form("adjust"), modal_form("credit"), kick];
    let ledger = Held::new(player_owner(module("ledger", Vec::new(), actions_, true)), &user);
    let engine = Arc::new(sourced(vec![ledger.clone() as Arc<dyn controlplane::Provider>]).await);
    let modal = "/admin/_action/ledger/adjust?entity=player:p-1";

    let (_, raw) = portal_get(&engine, &st, &cookie, modal).await;
    let expired = form_id_of(&raw);
    sqlx::query("UPDATE admin.forms SET expires_at = now() - interval '1 second' WHERE id = $1")
        .bind(&expired)
        .execute(&pool)
        .await
        .unwrap();
    let (_, raw) = portal_get(&engine, &st, &cookie, modal).await;
    let fresh = form_id_of(&raw);
    let cases = [
        (cookie.as_str(), "adjust", uniq("f-missing"), "a missing form id"),
        (cookie.as_str(), "adjust", expired, "an expired form id"),
        (other_cookie.as_str(), "adjust", fresh.clone(), "another login's form id"),
        (cookie.as_str(), "credit", fresh.clone(), "a form id minted for another action"),
    ];
    for (cookie, action, id, why) in cases {
        let (uri, body) = (format!("/admin/_action/ledger/{action}"), format!("_csrf=csrf&_form={id}"));
        let (status, raw) = portal_post(&engine, &st, cookie, &uri, &body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{why}: {raw}");
    }

    let who = actions::Claimant { login: user.clone(), module: "ledger".to_string(), action: "kick".to_string() };
    let entity = player_ref("p-1");
    let click_id = actions::click_row_id(&who, Some(&entity), None);
    let as_form = format!("_csrf=csrf&_form={click_id}");
    forms::upsert_click(&pool, &click_id, &who, Some(&entity), None).await.unwrap();
    let (status, raw) = portal_post(&engine, &st, &cookie, "/admin/_action/ledger/kick", &as_form).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "a free click row posted as a form: {raw}");
    let row = forms::claim_click(&pool, &click_id, &who).await.unwrap().expect("a free click row is claimed");
    let (status, raw) = portal_post(&engine, &st, &cookie, "/admin/_action/ledger/kick", &as_form).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "a claimed click row posted as a form: {raw}");
    forms::settle(&pool, &row, true).await;
    let (status, raw) = portal_post(&engine, &st, &cookie, "/admin/_action/ledger/kick", &as_form).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "a consumed click row posted as a form: {raw}");
    assert!(ledger.calls().is_empty(), "a refused form id never reaches the provider");

    let body = format!("_csrf=csrf&_form={fresh}");
    let resp = portal_send(&engine, &st, &cookie, "/admin/_action/ledger/adjust", &body, false).await;
    assert_completed(&resp, "the fresh instance on its own action");
    assert_eq!(ledger.calls().len(), 1, "the refusals left the fresh instance claimable");

    cleanup_user(&pool, &user).await;
    cleanup_user(&pool, &other).await;
}

/// The invoke of a form instance takes `item`, `expected_revision` and `entity` from the row,
/// and a readonly field its stored default over a posted value (its `request_id` is pinned by
/// `a_modal_form_s_request_id_is_its_instance_id_and_never_its_input`).
#[tokio::test(flavor = "multi_thread")]
async fn a_form_s_invoke_call_is_built_from_its_row() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-call-from-row");
    let cookie = operator_cookie(&pool, &user).await;
    let field = |key: &str, readonly: bool, default: Option<&str>| controlplane::Field {
        key: key.to_string(),
        label: key.to_string(),
        kind: controlplane::FieldKind::String,
        required: false,
        help: None,
        default: default.map(str::to_string),
        readonly,
        mono: false,
        placeholder: None,
    };
    let spec = controlplane::FormSpec {
        fields: vec![field("note", false, None), field("lock", true, Some("kept"))],
        revision: Some(7),
        ..moded_spec(Vec::new())
    };
    let point = ActionPoint::RowAction("player".to_string());
    let adjust = ActionDecl { then: Then::Form(spec), ..action_decl("adjust", point, true) };
    let ledger = Recording::new(player_owner(module("ledger", Vec::new(), vec![adjust], true)), &[]);
    let engine = Arc::new(sourced(vec![ledger.clone() as Arc<dyn controlplane::Provider>]).await);

    let modal = "/admin/_action/ledger/adjust?entity=player:p-1&item=slot-3";
    let (status, raw) = portal_get(&engine, &st, &cookie, modal).await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    let form_id = form_id_of(&raw);
    let body = format!("_csrf=csrf&_form={form_id}&note=hi&lock=forged");
    let _ = portal_post(&engine, &st, &cookie, "/admin/_action/ledger/adjust", &body).await;
    let calls = ledger.invoked.lock().unwrap().clone();
    assert_eq!(calls.len(), 1, "one invoke");
    assert_eq!(calls[0].item.as_deref(), Some("slot-3"), "the item is the row's");
    assert_eq!(calls[0].expected_revision, Some(7), "the expected revision is the stored spec's");
    assert_eq!(calls[0].entity, Some(player_ref("p-1")), "the entity is the row's");
    let want = BTreeMap::from([("note".to_string(), "hi".to_string()), ("lock".to_string(), "kept".to_string())]);
    assert_eq!(calls[0].input, want, "a readonly field takes its stored default");

    cleanup_user(&pool, &user).await;
}

// ---- settle, re-renders, toasts and pre-invoke releases -------------------------------

/// Settle: an `Ok`, a `NoOp`, a `Conflict` and a conflict error consume the form instance,
/// so its resubmit is a repeat that never invokes; `FieldErrors` and a failed invoke release
/// it, so its resubmit invokes.
#[tokio::test(flavor = "multi_thread")]
async fn settle_consumes_applied_and_conflicting_invokes_and_releases_the_rest() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-settle");
    let cookie = operator_cookie(&pool, &user).await;
    let ledger = Held::new(player_owner(module("ledger", Vec::new(), vec![modal_form("adjust")], true)), &user);
    let engine = Arc::new(sourced(vec![ledger.clone() as Arc<dyn controlplane::Provider>]).await);
    let (modal, post) = ("/admin/_action/ledger/adjust?entity=player:p-1", "/admin/_action/ledger/adjust");
    let refused = BTreeMap::from([("why".to_string(), "refused".to_string())]);
    let cases: Vec<(Result<InvokeOutcome, opsapi::Error>, bool, &str)> = vec![
        (Ok(done(&user)), true, "Ok"),
        (Ok(InvokeOutcome::NoOp { message: "unchanged".to_string() }), true, "NoOp"),
        (Ok(InvokeOutcome::Conflict { current_revision: 4 }), true, "Conflict"),
        (Err(opsapi::Error::conflict("stale")), true, "a conflict error"),
        (Ok(InvokeOutcome::FieldErrors(refused)), false, "FieldErrors"),
        (Err(opsapi::Error::internal("ledger down")), false, "a failed invoke"),
    ];
    for (outcome, consumed, why) in cases {
        let (_, raw) = portal_get(&engine, &st, &cookie, modal).await;
        let form_id = form_id_of(&raw);
        match outcome {
            Ok(outcome) => *ledger.outcome.lock().unwrap() = outcome,
            Err(error) => *ledger.failure.lock().unwrap() = Some(error),
        }
        let body = format!("_csrf=csrf&_form={form_id}");
        let before = ledger.calls().len();
        let _ = portal_send(&engine, &st, &cookie, post, &body, false).await;
        assert_eq!(ledger.calls().len(), before + 1, "{why}: invokes");
        let want = if consumed { (true, true) } else { (false, false) };
        assert_eq!(claim_state(&pool, &form_id).await, want, "{why}: (claimed, consumed)");

        *ledger.outcome.lock().unwrap() = done(&user);
        let resend = portal_send(&engine, &st, &cookie, post, &body, false);
        if consumed {
            assert_repeated(&pool, &user, resend, false, why).await;
            assert_eq!(ledger.calls().len(), before + 1, "{why}: a consumed instance never invokes again");
        } else {
            assert_completed(&resend.await, why);
            assert_eq!(ledger.calls().len(), before + 2, "{why}: a released instance invokes again");
        }
    }

    cleanup_user(&pool, &user).await;
}

/// An `Ok` whose `admin.action` append fails answers the 500 toast and is still consumed:
/// the action applied, so a resubmit of the instance is a repeat and never invokes twice.
#[tokio::test(flavor = "multi_thread")]
async fn an_ok_whose_audit_append_fails_is_still_consumed() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-audit-fails");
    let cookie = operator_cookie(&pool, &user).await;
    let ledger = Held::new(player_owner(module("ledger", Vec::new(), vec![modal_form("adjust")], true)), &user);
    let engine = Arc::new(sourced(vec![ledger.clone() as Arc<dyn controlplane::Provider>]).await);
    let post = "/admin/_action/ledger/adjust";

    let (_, raw) = portal_get(&engine, &st, &cookie, "/admin/_action/ledger/adjust?entity=player:p-1").await;
    let form_id = form_id_of(&raw);
    let body = format!("_csrf=csrf&_form={form_id}");
    let refusal = refuse_audit(&pool, &uniq("t-refuse-audit"), &user).await;
    let (status, retarget, raw) = answered(portal_send(&engine, &st, &cookie, post, &body, true).await).await;
    drop(refusal);
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{raw}");
    assert!(raw.contains("action applied but audit append failed"), "{raw}");
    assert_eq!(retarget.as_deref(), Some("#modal-root"), "the toast lands in the modal root");
    assert_eq!(claim_state(&pool, &form_id).await, (true, true), "the applied instance is consumed");
    let resend = portal_send(&engine, &st, &cookie, post, &body, false);
    assert_repeated(&pool, &user, resend, false, "a resubmit after the failed append").await;
    assert_eq!(ledger.calls().len(), 1, "an applied instance invokes once");

    cleanup_user(&pool, &user).await;
}

/// A token-less click answered `FieldErrors` is a 422 toast and released, so the next click
/// invokes; one answered `Conflict` is a 409 toast and consumes the click. Neither draws a
/// modal, and both toasts land in `#modal-root`.
#[tokio::test(flavor = "multi_thread")]
async fn a_token_less_field_errors_or_conflict_is_a_toast_settled_by_the_table() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-click-toasts");
    let cookie = operator_cookie(&pool, &user).await;
    let kick = vec![action_decl("kick", ActionPoint::RowAction("player".to_string()), true)];
    let ledger = Held::new(player_owner(module("ledger", Vec::new(), kick, true)), &user);
    let engine = Arc::new(sourced(vec![ledger.clone() as Arc<dyn controlplane::Provider>]).await);
    let (post, body) = ("/admin/_action/ledger/kick", "_csrf=csrf&_entity=player:p-1");
    let who = crate::engine::actions::Claimant {
        login: user.clone(),
        module: "ledger".to_string(),
        action: "kick".to_string(),
    };
    let id = crate::engine::actions::click_row_id(&who, Some(&player_ref("p-1")), None);

    let refused = BTreeMap::from([("why".to_string(), "refused".to_string())]);
    *ledger.outcome.lock().unwrap() = InvokeOutcome::FieldErrors(refused);
    let (status, retarget, raw) = answered(portal_send(&engine, &st, &cookie, post, body, true).await).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{raw}");
    assert!(raw.contains("why: refused"), "the field errors are the toast: {raw}");
    assert!(!raw.contains(r#"class="modal""#), "a click's field errors draw no modal: {raw}");
    assert_eq!(retarget.as_deref(), Some("#modal-root"));
    assert_eq!(claim_state(&pool, &id).await, (false, false), "field errors release the click");

    *ledger.outcome.lock().unwrap() = InvokeOutcome::Conflict { current_revision: 2 };
    let (status, retarget, raw) = answered(portal_send(&engine, &st, &cookie, post, body, true).await).await;
    assert_eq!(status, StatusCode::CONFLICT, "{raw}");
    assert!(raw.contains("This changed since you opened it"), "{raw}");
    assert!(!raw.contains(r#"class="modal""#), "a click's conflict draws no modal: {raw}");
    assert_eq!(retarget.as_deref(), Some("#modal-root"));
    assert_eq!(ledger.calls().len(), 2, "the released click invoked again");
    assert_eq!(claim_state(&pool, &id).await, (true, true), "a conflict consumes the click");

    cleanup_user(&pool, &user).await;
}

/// A panel form drawn by the portal carries `_csrf` and `_form`, and a Multi default
/// `["a,b"]` ticks exactly one box. Posting back exactly what it draws takes the form path
/// and invokes. A failed invoke is a toast retargeted to `#modal-root`; a 422 re-render
/// replaces the panel with the same `_csrf` and `_form`, every ticked Multi box still
/// ticked and Save enabled; posting that back answered `Conflict` is a 409 re-render with
/// Save disabled, and the consumed instance's repeat is a retargeted toast.
#[tokio::test(flavor = "multi_thread")]
async fn a_panel_form_posts_its_own_inputs_and_re_renders_its_422_and_409() {
    use controlplane::FieldKind;
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-panel-rerender");
    let cookie = operator_cookie(&pool, &user).await;
    let save = vec![action_decl("save", ActionPoint::PanelForm("funds".to_string()), true)];
    let ledger = Held::new(player_owner(module("ledger", vec![player_tab("funds", "funds")], save, true)), &user);
    let options = |o: &[&str]| o.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let fields = vec![
        plain_field("note", FieldKind::String, Some("hi")),
        plain_field("regions", FieldKind::Multi(options(&["a", "b", "c"])), Some(r#"["a"]"#)),
        plain_field("tags", FieldKind::Multi(options(&["a", "b", "a,b"])), Some(r#"["a,b"]"#)),
    ];
    let spec = controlplane::FormSpec { fields, ..moded_spec(Vec::new()) };
    *ledger.form.lock().unwrap() = Some(Primitive::Form(spec));
    let engine = Arc::new(sourced(vec![ledger.clone() as Arc<dyn controlplane::Provider>]).await);
    let post = "/admin/_action/ledger/save";
    let save_enabled = r#"<button type="submit" class="btn primary">"#;
    let save_disabled = r#"<button type="submit" class="btn primary" disabled>"#;

    let (status, raw) = portal_get(&engine, &st, &cookie, "/admin/_panel/ledger/funds?entity=player:p-1").await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    let drawn = own_inputs(&raw);
    let form_id = form_id_of(&raw);
    assert_eq!(values_of(&drawn, "_csrf"), vec!["csrf".to_string()], "the form carries _csrf: {raw}");
    assert_eq!(values_of(&drawn, "_form"), vec![form_id.clone()], "the form carries _form: {raw}");
    assert_eq!(values_of(&drawn, "tags"), vec!["a,b".to_string()], "a default [\"a,b\"] ticks one box: {raw}");
    let mut posted: Vec<(String, String)> = drawn.into_iter().filter(|(k, _)| k != "regions").collect();
    posted.extend(["a", "c"].map(|v| ("regions".to_string(), v.to_string())));

    *ledger.failure.lock().unwrap() = Some(opsapi::Error::internal("ledger down"));
    let resp = portal_send(&engine, &st, &cookie, post, &urlencode(&posted), true).await;
    let (status, retarget, raw) = answered(resp).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{raw}");
    assert!(raw.contains("ledger down"), "{raw}");
    assert_eq!(retarget.as_deref(), Some("#modal-root"), "a panel form's toast lands in the modal root");
    let calls = ledger.calls();
    assert_eq!(calls.len(), 1, "posting its own inputs back invokes");
    assert_eq!(calls[0].request_id.as_deref(), Some(form_id.as_str()), "on the form path");
    let want = BTreeMap::from([
        ("note".to_string(), "hi".to_string()),
        ("regions".to_string(), r#"["a","c"]"#.to_string()),
        ("tags".to_string(), r#"["a,b"]"#.to_string()),
    ]);
    assert_eq!(calls[0].input, want, "the drawn inputs reach the module");

    let errors = BTreeMap::from([("regions".to_string(), "pick fewer".to_string())]);
    *ledger.outcome.lock().unwrap() = InvokeOutcome::FieldErrors(errors);
    let resp = portal_send(&engine, &st, &cookie, post, &urlencode(&posted), true).await;
    let (status, retarget, raw) = answered(resp).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{raw}");
    assert_eq!(retarget, None, "a re-render replaces the panel");
    assert!(raw.contains("pick fewer"), "{raw}");
    let shown = own_inputs(&raw);
    assert_eq!(values_of(&shown, "_csrf"), vec!["csrf".to_string()], "the 422 keeps _csrf: {raw}");
    assert_eq!(values_of(&shown, "_form"), vec![form_id.clone()], "the 422 keeps _form: {raw}");
    assert_eq!(values_of(&shown, "regions"), vec!["a".to_string(), "c".to_string()], "every ticked box: {raw}");
    assert_eq!(values_of(&shown, "tags"), vec!["a,b".to_string()], "{raw}");
    assert!(raw.contains(save_enabled), "a 422 leaves Save enabled: {raw}");

    *ledger.outcome.lock().unwrap() = InvokeOutcome::Conflict { current_revision: 9 };
    let resp = portal_send(&engine, &st, &cookie, post, &urlencode(&shown), true).await;
    let (status, retarget, raw) = answered(resp).await;
    assert_eq!(status, StatusCode::CONFLICT, "{raw}");
    assert_eq!(retarget, None, "a re-render replaces the panel");
    assert_eq!(ledger.calls().len(), 3, "the re-rendered inputs posted back invoke");
    assert!(raw.contains("now revision 9"), "the conflict banner: {raw}");
    assert_eq!(form_id_of(&raw), form_id, "the 409 keeps _form");
    assert!(raw.contains(save_disabled) && !raw.contains(save_enabled), "a 409 disables Save: {raw}");
    assert_eq!(claim_state(&pool, &form_id).await, (true, true), "a conflict consumes the instance");

    let resp = portal_send(&engine, &st, &cookie, post, &urlencode(&shown), true).await;
    let (status, retarget, raw) = answered(resp).await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    assert!(raw.contains("Already submitted"), "{raw}");
    assert_eq!(retarget.as_deref(), Some("#modal-root"), "the repeat toast lands in the modal root");
    assert_eq!(ledger.calls().len(), 3, "a consumed instance never invokes again");

    cleanup_user(&pool, &user).await;
}

/// A modal drawn by the portal carries `_csrf` and `_form`; posting back exactly what it
/// draws takes the form path and invokes with its fields' values.
#[tokio::test(flavor = "multi_thread")]
async fn a_modal_form_posts_its_own_inputs_back_and_invokes() {
    use controlplane::FieldKind;
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-modal-own");
    let cookie = operator_cookie(&pool, &user).await;
    let fields = vec![plain_field("note", FieldKind::String, Some("hi")), plain_field("qty", FieldKind::Int, Some("3"))];
    let ledger = Held::new(player_owner(module("ledger", Vec::new(), vec![modal_form_of("adjust", fields)], true)), &user);
    let engine = Arc::new(sourced(vec![ledger.clone() as Arc<dyn controlplane::Provider>]).await);

    let (status, raw) = portal_get(&engine, &st, &cookie, "/admin/_action/ledger/adjust?entity=player:p-1").await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    let drawn = own_inputs(&raw);
    let form_id = form_id_of(&raw);
    assert_eq!(values_of(&drawn, "_csrf"), vec!["csrf".to_string()], "the modal carries _csrf: {raw}");
    assert_eq!(values_of(&drawn, "_form"), vec![form_id.clone()], "the modal carries _form: {raw}");
    let resp = portal_send(&engine, &st, &cookie, "/admin/_action/ledger/adjust", &urlencode(&drawn), false).await;
    assert_completed(&resp, "the modal's own inputs");
    let calls = ledger.calls();
    assert_eq!(calls.len(), 1, "one invoke");
    assert_eq!(calls[0].request_id.as_deref(), Some(form_id.as_str()), "on the form path");
    let want = BTreeMap::from([("note".to_string(), "hi".to_string()), ("qty".to_string(), "3".to_string())]);
    assert_eq!(calls[0].input, want, "the drawn inputs reach the module");

    cleanup_user(&pool, &user).await;
}

/// A pre-invoke refusal releases the claim, so the corrected resubmit of the same instance
/// invokes: a field that does not decode (422), a wrong type-to-confirm (422) and an action
/// `admit` refuses (403; the action's role raised between the GET and the POST).
#[tokio::test(flavor = "multi_thread")]
async fn a_pre_invoke_refusal_releases_and_the_corrected_resubmit_invokes() {
    use controlplane::FieldKind;
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-pre-invoke");
    let cookie = operator_cookie(&pool, &user).await;
    let confirm = controlplane::ConfirmSpec {
        title: "Wipe".to_string(),
        body: "Wipe the player.".to_string(),
        tone: controlplane::ConfirmTone::Danger,
        impact: Vec::new(),
        reason: controlplane::ReasonReq::None,
        reason_hint: None,
        type_to_confirm: Some("p-1".to_string()),
        confirm_label: "Wipe".to_string(),
    };
    let row = ActionPoint::RowAction("player".to_string());
    let wipe = ActionDecl { then: Then::Confirm(confirm), ..action_decl("wipe", row, true) };
    let actions = |min_role: Role| {
        let count = modal_form_of("count", vec![plain_field("qty", FieldKind::Int, None)]);
        vec![count, wipe.clone(), ActionDecl { min_role, ..modal_form("adjust") }]
    };
    let ledger = Held::new(player_owner(module("ledger", Vec::new(), actions(Role::Viewer), true)), &user);
    let engine = Arc::new(sourced(vec![ledger.clone() as Arc<dyn controlplane::Provider>]).await);
    let raised = Held::new(player_owner(module("ledger", Vec::new(), actions(Role::Admin), true)), &user);
    let raised_engine = Arc::new(sourced(vec![raised.clone() as Arc<dyn controlplane::Provider>]).await);

    let cases = [
        ("count", "&qty=x", "&qty=2", StatusCode::UNPROCESSABLE_ENTITY, "a field that does not decode"),
        ("wipe", "&_confirm=p-2", "&_confirm=p-1", StatusCode::UNPROCESSABLE_ENTITY, "a wrong type-to-confirm"),
    ];
    for (action, wrong, right, refusal, why) in cases {
        let (_, raw) = portal_get(&engine, &st, &cookie, &format!("/admin/_action/ledger/{action}?entity=player:p-1")).await;
        let form_id = form_id_of(&raw);
        let (post, before) = (format!("/admin/_action/ledger/{action}"), ledger.calls().len());
        let (status, raw) = portal_post(&engine, &st, &cookie, &post, &format!("_csrf=csrf&_form={form_id}{wrong}")).await;
        assert_eq!(status, refusal, "{why}: {raw}");
        assert_eq!(ledger.calls().len(), before, "{why}: never invokes");
        assert_eq!(claim_state(&pool, &form_id).await, (false, false), "{why}: releases the claim");
        let resp = portal_send(&engine, &st, &cookie, &post, &format!("_csrf=csrf&_form={form_id}{right}"), false).await;
        assert_completed(&resp, why);
        assert_eq!(ledger.calls().len(), before + 1, "{why}: the corrected resubmit invokes");
    }

    let (_, raw) = portal_get(&engine, &st, &cookie, "/admin/_action/ledger/adjust?entity=player:p-1").await;
    let form_id = form_id_of(&raw);
    let body = format!("_csrf=csrf&_form={form_id}");
    let (status, raw) = portal_post(&raised_engine, &st, &cookie, "/admin/_action/ledger/adjust", &body).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "an action admit refuses: {raw}");
    assert!(raised.calls().is_empty(), "a refused admit never invokes");
    assert_eq!(claim_state(&pool, &form_id).await, (false, false), "a refused admit releases the claim");
    let resp = portal_send(&engine, &st, &cookie, "/admin/_action/ledger/adjust", &body, false).await;
    assert_completed(&resp, "the resubmit once admitted");
    assert_eq!(ledger.calls().len(), 3, "the admitted resubmit invokes");

    cleanup_user(&pool, &user).await;
}

/// A Money field drawn by the portal and posted back as drawn, its currency picked in a
/// select keyed `<key>__currency`, reaches the module as one Money object.
#[tokio::test(flavor = "multi_thread")]
async fn a_money_field_drawn_by_the_portal_posts_back_as_one_money_object() {
    use controlplane::{FieldKind, FieldValue};
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-money-own");
    let cookie = operator_cookie(&pool, &user).await;
    let kind = FieldKind::Money(vec!["gold".to_string(), "gems".to_string()]);
    let price = plain_field("price", kind.clone(), Some(r#"{"amount":"12.5","currency":"gems"}"#));
    let grant = vec![modal_form_of("grant", vec![price])];
    let ledger = Held::new(player_owner(module("ledger", Vec::new(), grant, true)), &user);
    let engine = Arc::new(sourced(vec![ledger.clone() as Arc<dyn controlplane::Provider>]).await);

    let (status, raw) = portal_get(&engine, &st, &cookie, "/admin/_action/ledger/grant?entity=player:p-1").await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    let drawn = own_inputs(&raw);
    assert_eq!(values_of(&drawn, "price__currency"), vec!["gems".to_string()], "the default's currency: {raw}");
    let resp = portal_send(&engine, &st, &cookie, "/admin/_action/ledger/grant", &urlencode(&drawn), false).await;
    assert_completed(&resp, "the Money form's own inputs");
    let calls = ledger.calls();
    assert_eq!(calls.len(), 1, "one invoke");
    assert_eq!(calls[0].input.keys().collect::<Vec<_>>(), vec!["price"], "the currency key never reaches the module");
    let want = FieldValue::Money { amount: "12.5".to_string(), currency: "gems".to_string() };
    assert_eq!(controlplane::decode_field(&kind, &calls[0].input["price"]), Ok(want));

    cleanup_user(&pool, &user).await;
}

/// A form body carrying a key its spec does not draw, or a non-Multi key twice, is a 400 that
/// never invokes and releases the claim, so the corrected resubmit invokes.
#[tokio::test(flavor = "multi_thread")]
async fn an_unknown_or_repeated_key_is_a_400_that_releases_the_claim() {
    use controlplane::FieldKind;
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-form-keys");
    let cookie = operator_cookie(&pool, &user).await;
    let count = modal_form_of("count", vec![plain_field("qty", FieldKind::Int, None)]);
    let ledger = Held::new(player_owner(module("ledger", Vec::new(), vec![count], true)), &user);
    let engine = Arc::new(sourced(vec![ledger.clone() as Arc<dyn controlplane::Provider>]).await);
    let (_, raw) = portal_get(&engine, &st, &cookie, "/admin/_action/ledger/count?entity=player:p-1").await;
    let form_id = form_id_of(&raw);
    let post = "/admin/_action/ledger/count";

    for (wrong, why) in [("&qty=1&bogus=1", "an unknown key"), ("&qty=1&qty=2", "a repeated key")] {
        let body = format!("_csrf=csrf&_form={form_id}{wrong}");
        let (status, raw) = portal_post(&engine, &st, &cookie, post, &body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{why}: {raw}");
        assert!(ledger.calls().is_empty(), "{why}: never invokes");
        assert_eq!(claim_state(&pool, &form_id).await, (false, false), "{why}: releases the claim");
    }
    let resp = portal_send(&engine, &st, &cookie, post, &format!("_csrf=csrf&_form={form_id}&qty=2"), false).await;
    assert_completed(&resp, "the corrected resubmit");
    let calls = ledger.calls();
    assert_eq!(calls.len(), 1, "the corrected resubmit invokes");
    assert_eq!(calls[0].input, BTreeMap::from([("qty".to_string(), "2".to_string())]));

    cleanup_user(&pool, &user).await;
}

/// A token-less click sends an empty `input`. It is a 400 with zero calls when it posts a field
/// key, names an action that must be submitted from its form (`Then::Form`, `Then::Confirm`, a
/// `PanelForm`) or carries an `_item` over `controlplane::MAX_ITEM_BYTES`; an action that is not
/// implemented is a 403 with zero calls.
#[tokio::test(flavor = "multi_thread")]
async fn token_less_refusals_never_invoke() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-click-refusals");
    let cookie = operator_cookie(&pool, &user).await;
    let row = ActionPoint::RowAction("player".to_string());
    let actions = vec![
        action_decl("kick", row.clone(), true),
        action_decl("off", row.clone(), false),
        modal_form("adjust"),
        ActionDecl { then: Then::Confirm(confirm_spec(None)), ..action_decl("wipe", row, true) },
        action_decl("save", ActionPoint::PanelForm("funds".to_string()), true),
    ];
    let ledger = Held::new(player_owner(module("ledger", vec![player_tab("funds", "funds")], actions, true)), &user);
    let engine = Arc::new(sourced(vec![ledger.clone() as Arc<dyn controlplane::Provider>]).await);
    let long = "x".repeat(controlplane::MAX_ITEM_BYTES + 1);
    let cases = [
        ("kick", "&qty=1".to_string(), StatusCode::BAD_REQUEST, "a field key"),
        ("adjust", String::new(), StatusCode::BAD_REQUEST, "a Then::Form action"),
        ("wipe", String::new(), StatusCode::BAD_REQUEST, "a Then::Confirm action"),
        ("save", String::new(), StatusCode::BAD_REQUEST, "a PanelForm action"),
        ("kick", format!("&_item={long}"), StatusCode::BAD_REQUEST, "an over-cap _item"),
        ("off", String::new(), StatusCode::FORBIDDEN, "an action that is not implemented"),
    ];
    for (action, extra, want, why) in cases {
        let body = format!("_csrf=csrf&_entity=player:p-1{extra}");
        let (status, raw) = portal_post(&engine, &st, &cookie, &format!("/admin/_action/ledger/{action}"), &body).await;
        assert_eq!(status, want, "{why}: {raw}");
        assert!(ledger.calls().is_empty(), "{why}: never invokes");
    }

    let resp = portal_send(&engine, &st, &cookie, "/admin/_action/ledger/kick", "_csrf=csrf&_entity=player:p-1", false);
    assert_completed(&resp.await, "a plain click");
    let calls = ledger.calls();
    assert_eq!(calls.len(), 1, "a plain click invokes");
    assert!(calls[0].input.is_empty(), "a click's input is empty");

    cleanup_user(&pool, &user).await;
}

/// A modal GET of a `Then::Link` action answers `HX-Redirect` to the link; of a `Then::Invoke`
/// action, or with an over-cap `?item=`, a 400. None of them mints a row.
#[tokio::test(flavor = "multi_thread")]
async fn a_modal_get_of_a_link_redirects_and_of_an_invoke_is_a_400_minting_no_row() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-modal-get");
    let cookie = operator_cookie(&pool, &user).await;
    let row = ActionPoint::RowAction("player".to_string());
    let actions = vec![
        ActionDecl { then: Then::Link(Link::Entity(player_ref("p-2"))), ..action_decl("open", row.clone(), true) },
        action_decl("kick", row, true),
        modal_form("adjust"),
    ];
    let ledger = Held::new(player_owner(module("ledger", Vec::new(), actions, true)), &user);
    let engine = Arc::new(sourced(vec![ledger.clone() as Arc<dyn controlplane::Provider>]).await);

    let resp = portal_get_htmx(&engine, &st, &cookie, "/admin/_action/ledger/open?entity=player:p-1").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let to = resp.headers().get("hx-redirect").map(|v| v.to_str().unwrap().to_string());
    assert_eq!(to.as_deref(), Some("/admin/e/player/p-2"), "a link action redirects to its link");
    let (status, raw) = portal_get(&engine, &st, &cookie, "/admin/_action/ledger/kick?entity=player:p-1").await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "a Then::Invoke action has no modal: {raw}");
    let long = format!("/admin/_action/ledger/adjust?entity=player:p-1&item={}", "x".repeat(controlplane::MAX_ITEM_BYTES + 1));
    let (status, raw) = portal_get(&engine, &st, &cookie, &long).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "an over-cap item: {raw}");
    assert_eq!(forms_of(&pool, &user).await, 0, "no modal GET above mints a row");

    cleanup_user(&pool, &user).await;
}

/// A modal GET asks `prepare` only for an admitted action declaring it: a denied, not
/// implemented or read-only one is refused first, and one without `prepare` is never asked.
/// The prepared confirm's `type_to_confirm`, not the declared one, is what the submit
/// enforces; a failed `prepare` or one answering another variant is a toast minting no row.
#[tokio::test(flavor = "multi_thread")]
async fn a_modal_prepares_only_an_admitted_action_and_submits_against_the_prepared_spec() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-modal-prepare");
    let cookie = operator_cookie(&pool, &user).await;
    let row = ActionPoint::RowAction("player".to_string());
    let prepared = |id: &str, point: ActionPoint| ActionDecl {
        then: Then::Confirm(confirm_spec(None)),
        prepare: true,
        ..action_decl(id, point, true)
    };
    let saves = ContributionDecl { readonly: Some("inspection only".to_string()), ..player_tab("saves", "saves") };
    let actions = vec![
        prepared("skip", row.clone()),
        ActionDecl { min_role: Role::Admin, ..prepared("purge", row.clone()) },
        ActionDecl { implemented: false, ..prepared("later", row.clone()) },
        prepared("wipe", ActionPoint::PanelTool("saves".to_string())),
        ActionDecl { prepare: false, ..prepared("plain", row) },
    ];
    let ledger = Held::new(player_owner(module("ledger", vec![saves], actions, true)), &user);
    let engine = Arc::new(sourced(vec![ledger.clone() as Arc<dyn controlplane::Provider>]).await);
    let modal = |action: &str| format!("/admin/_action/ledger/{action}?entity=player:p-1&item=evt-9");
    let prepares = || ledger.prepares.load(Ordering::SeqCst);

    let refused = [("purge", "a denied action"), ("later", "an action not implemented"), ("wipe", "a read-only one")];
    for (action, why) in refused {
        let (status, raw) = portal_get(&engine, &st, &cookie, &modal(action)).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{why}: {raw}");
    }
    assert_eq!(prepares(), 0, "a refused action is never prepared");
    let (status, raw) = portal_get(&engine, &st, &cookie, &modal("plain")).await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    assert_eq!(prepares(), 0, "an action without prepare is never prepared");
    let minted = forms_of(&pool, &user).await;

    *ledger.prepared.lock().unwrap() = Err(opsapi::Error::unavailable("plane down"));
    let (status, raw) = portal_get(&engine, &st, &cookie, &modal("skip")).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{raw}");
    assert!(raw.contains("plane down"), "a failed prepare is the toast: {raw}");
    *ledger.prepared.lock().unwrap() = Ok(Then::Form(moded_spec(Vec::new())));
    let (status, raw) = portal_get(&engine, &st, &cookie, &modal("skip")).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "another variant: {raw}");
    assert_eq!(prepares(), 2);
    assert_eq!(forms_of(&pool, &user).await, minted, "a failed prepare mints no row");

    *ledger.prepared.lock().unwrap() = Ok(Then::Confirm(confirm_spec(Some("evt-9"))));
    let (status, raw) = portal_get(&engine, &st, &cookie, &modal("skip")).await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    let body = format!("_csrf=csrf&_form={}", form_id_of(&raw));
    let (status, raw) = portal_post(&engine, &st, &cookie, "/admin/_action/ledger/skip", &body).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "the prepared type-to-confirm is required: {raw}");
    let typed = format!("{body}&_confirm=evt-9");
    let resp = portal_send(&engine, &st, &cookie, "/admin/_action/ledger/skip", &typed, false).await;
    assert_completed(&resp, "the prepared type-to-confirm typed");
    assert_eq!(ledger.calls().len(), 1, "only the confirmed submit invokes");

    cleanup_user(&pool, &user).await;
}

/// A failed mint is the 503 "Form unavailable" toast on a modal and an error panel saying
/// "Form unavailable" on a panel form; neither draws a form instance.
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_mint_is_a_toast_on_a_modal_and_an_error_panel_on_a_panel() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-mint-fails");
    let cookie = operator_cookie(&pool, &user).await;
    let actions = vec![modal_form("adjust"), action_decl("save", ActionPoint::PanelForm("funds".to_string()), true)];
    let ledger = Held::new(player_owner(module("ledger", vec![player_tab("funds", "funds")], actions, true)), &user);
    *ledger.form.lock().unwrap() = Some(Primitive::Form(moded_spec(Vec::new())));
    let engine = Arc::new(sourced(vec![ledger.clone() as Arc<dyn controlplane::Provider>]).await);
    let refusal = refuse_mint(&pool, &uniq("t-refuse-mint"), &user).await;

    let resp = portal_get_htmx(&engine, &st, &cookie, "/admin/_action/ledger/adjust?entity=player:p-1").await;
    let (status, retarget, raw) = answered(resp).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{raw}");
    assert!(raw.contains("Form unavailable"), "{raw}");
    assert_eq!(retarget.as_deref(), Some("#modal-root"), "the toast lands in the modal root");
    let panel = "/admin/_panel/ledger/funds?entity=player:p-1";
    let (status, raw) = portal_get(&engine, &st, &cookie, panel).await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    assert!(raw.contains(r#"data-state="error""#) && raw.contains("Form unavailable"), "{raw}");
    assert!(!raw.contains("Form unavailable:"), "the mint failure, not a spec error: {raw}");
    assert!(!raw.contains(r#"name="_form""#), "no form instance is drawn: {raw}");
    assert_eq!(forms_of(&pool, &user).await, 0);

    drop(refusal);
    let (status, raw) = portal_get(&engine, &st, &cookie, panel).await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    assert!(raw.contains(r#"name="_form""#), "with the mint admitted the same panel serves a form: {raw}");
    assert_eq!(forms_of(&pool, &user).await, 1);

    cleanup_user(&pool, &user).await;
}

/// An `ok` Form panel whose spec cannot be served (a `__` field key, an undecodable readonly
/// default) renders an error panel; one whose `PanelForm` action the viewer may not use, or
/// that has none, renders readonly. None of them mints a row.
#[tokio::test(flavor = "multi_thread")]
async fn a_panel_form_that_cannot_be_served_or_used_mints_no_row() {
    use controlplane::{Field, FieldKind};
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-panel-unserved");
    let cookie = operator_cookie(&pool, &user).await;
    let save = || action_decl("save", ActionPoint::PanelForm("funds".to_string()), true);
    let spec = |field: Field| controlplane::FormSpec { fields: vec![field], ..moded_spec(Vec::new()) };
    let undecodable = Field { readonly: true, ..plain_field("qty", FieldKind::Int, Some("x")) };
    let cases = [
        (spec(plain_field("a__b", FieldKind::String, None)), vec![save()], "error", "a __ field key"),
        (spec(undecodable), vec![save()], "error", "an undecodable readonly default"),
        (
            spec(plain_field("note", FieldKind::String, None)),
            vec![ActionDecl { min_role: Role::Admin, ..save() }],
            "readonly",
            "a PanelForm action the viewer may not use",
        ),
        (spec(plain_field("note", FieldKind::String, None)), Vec::new(), "readonly", "no PanelForm action"),
    ];
    for (form, actions, state, why) in cases {
        let manifest = player_owner(module("ledger", vec![player_tab("funds", "funds")], actions, true));
        let ledger = Recording::new(manifest, &[("funds", answer(Primitive::Form(form)))]);
        let engine = Arc::new(sourced(vec![ledger as Arc<dyn controlplane::Provider>]).await);
        let (status, raw) = portal_get(&engine, &st, &cookie, "/admin/_panel/ledger/funds?entity=player:p-1").await;
        assert_eq!(status, StatusCode::OK, "{why}: {raw}");
        assert!(raw.contains(&format!(r#"data-state="{state}""#)), "{why} renders {state}: {raw}");
        assert!(!raw.contains(r#"name="_form""#), "{why}: no form instance: {raw}");
    }
    assert_eq!(forms_of(&pool, &user).await, 0, "no panel above mints a row");

    cleanup_user(&pool, &user).await;
}

/// A `NoOp` answers a 303 whose flash is an `Info` toast of its message, and its
/// `admin.action` detail is `noop: <message>`.
#[tokio::test(flavor = "multi_thread")]
async fn a_noop_is_a_303_with_an_info_flash_and_a_noop_audit() {
    use crate::engine::actions::{take_flash, FlashTone};
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-noop");
    let cookie = operator_cookie(&pool, &user).await;
    let kick = vec![action_decl("kick", ActionPoint::RowAction("player".to_string()), true)];
    let ledger = Held::new(player_owner(module("ledger", Vec::new(), kick, true)), &user);
    *ledger.outcome.lock().unwrap() = InvokeOutcome::NoOp { message: "already kicked".to_string() };
    let engine = Arc::new(sourced(vec![ledger.clone() as Arc<dyn controlplane::Provider>]).await);

    let body = "_csrf=csrf&_entity=player:p-1";
    let resp = portal_send(&engine, &st, &cookie, "/admin/_action/ledger/kick", body, false).await;
    assert_eq!(resp.status(), StatusCode::SEE_OTHER);
    let at = location_of(&resp);
    let token = at.split("reveal=").nth(1).and_then(|t| t.split('&').next()).unwrap_or_else(|| panic!("a flash: {at}"));
    let flash = take_flash(&pool, token).await.expect("the stashed flash");
    assert_eq!((flash.message.as_str(), flash.tone), ("already kicked", FlashTone::Info));
    let detail: String = sqlx::query_scalar(
        "SELECT payload->>'detail' FROM asyncevents.events
         WHERE topic = 'admin.action' AND payload->>'actor' = $1 AND payload->>'action' = 'ledger.kick'",
    )
    .bind(&user)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(detail, "noop: already kicked");

    cleanup_user(&pool, &user).await;
}

/// An unknown `range` is a 400 from `GET /admin` and from a dashboard panel's route, which
/// never asks the provider; a known one serves the panel.
#[tokio::test(flavor = "multi_thread")]
async fn an_unknown_range_is_a_400_on_the_dashboard_and_its_panel_route() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-range");
    let cookie = operator_cookie(&pool, &user).await;
    let tile = contribution("players", Point::DashboardTile, Role::Viewer);
    let ops = Recording::new(module("ops", vec![tile], Vec::new(), false), &[(
        "players",
        answer(Primitive::KpiTile(kpi_tile(Vec::new(), None))),
    )]);
    let engine = Arc::new(sourced(vec![ops.clone() as Arc<dyn controlplane::Provider>]).await);

    let (status, raw) = portal_get(&engine, &st, &cookie, "/admin?range=30d").await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{raw}");
    let (status, raw) = portal_get(&engine, &st, &cookie, "/admin/_panel/ops/players?range=30d").await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{raw}");
    assert!(ops.calls().is_empty(), "an unknown range never reaches the provider");
    let (status, raw) = portal_get(&engine, &st, &cookie, "/admin/_panel/ops/players?range=7d").await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    assert_eq!(ops.calls().len(), 1);

    cleanup_user(&pool, &user).await;
}

/// The dashboard subtitle and the sidebar draw the configured deployment name and the workspace
/// version; with no name they draw "—" and no process count or topology.
#[tokio::test]
async fn dashboard_draws_the_deployment_name_and_version() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, mut st) = wired(&pool, false, true).await;
    let user = uniq("t-deploy");
    let cookie = operator_cookie(&pool, &user).await;
    let engine = Arc::new(sourced(Vec::new()).await);
    let v = env!("CARGO_PKG_VERSION");

    let (status, raw) = portal_get(&engine, &st, &cookie, "/admin").await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    assert!(raw.contains(&format!("— · Swarog {v}")), "{raw}");
    assert!(!raw.contains("processes"), "{raw}");

    Arc::get_mut(&mut st).expect("the state is not shared yet").deployment = Some("test-deploy".to_string());
    let (status, raw) = portal_get(&engine, &st, &cookie, "/admin").await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    assert!(raw.contains(&format!("test-deploy · Swarog {v}")), "{raw}");
    assert!(raw.contains(r#"<div class="brand-sub">test-deploy</div>"#), "{raw}");

    cleanup_user(&pool, &user).await;
}

// ---- classify_form / classify_click tables -------------------------------------------
//
// The two classifiers read no clock: each case passes the row as the classifying SELECT
// returned it and that SELECT's Postgres `now` (microseconds), so every boundary is exact.

mod classify {
    use crate::engine::actions::{classify_click, classify_form, Claim, Claimant, FormRow, StoredSpec};

    const NOW: i64 = 1_800_000_000_000_000;

    fn ago(micros: i64) -> Option<i64> {
        Some(NOW - micros)
    }

    fn who() -> Claimant {
        Claimant { login: "op".to_string(), module: "ledger".to_string(), action: "grant".to_string() }
    }

    /// A free row of `who()`: unclaimed, unconsumed, expiring a minute after `NOW`.
    fn free(spec: StoredSpec) -> FormRow {
        FormRow {
            id: "f-1".to_string(),
            login: "op".to_string(),
            module: "ledger".to_string(),
            action: "grant".to_string(),
            contribution: None,
            entity: None,
            item: None,
            items: Vec::new(),
            spec,
            generation: 0,
            incarnation: "i-1".to_string(),
            claimed_at: None,
            consumed_at: None,
            expires_at: NOW + 60_000_000,
        }
    }

    fn form() -> FormRow {
        free(StoredSpec::Form { form: Box::new(super::moded_spec(Vec::new())), chrome: Default::default() })
    }

    fn click() -> FormRow {
        free(StoredSpec::Click)
    }

    /// Each step 5 table row in order, its boundaries, and the row order: a mismatch beats a
    /// repeat, a repeat beats expiry.
    #[test]
    fn classify_form_follows_the_table_in_order() {
        let other_login = FormRow { login: "other".to_string(), ..form() };
        let other_module = FormRow { module: "other".to_string(), ..form() };
        let other_action = FormRow { action: "other".to_string(), ..form() };
        let cases: Vec<(&str, Option<FormRow>, Claim)> = vec![
            ("1: a missing row", None, Claim::Reject),
            ("2: a click row posted as a form", Some(click()), Claim::Reject),
            ("2: another login's free row", Some(other_login.clone()), Claim::Reject),
            ("2: another module", Some(other_module), Claim::Reject),
            ("2: another action", Some(other_action), Claim::Reject),
            (
                "2 before 3: another login's consumed row",
                Some(FormRow { consumed_at: ago(1), ..other_login }),
                Claim::Reject,
            ),
            ("3: consumed", Some(FormRow { consumed_at: ago(60_000_000), ..form() }), Claim::Repeated),
            ("3: claimed 29.99 s ago", Some(FormRow { claimed_at: ago(29_990_000), ..form() }), Claim::Repeated),
            ("3: claimed exactly 30 s ago", Some(FormRow { claimed_at: ago(30_000_000), ..form() }), Claim::Repeated),
            (
                "3 before 4: expired, claimed < 30 s ago",
                Some(FormRow { claimed_at: ago(1_000_000), expires_at: NOW - 1, ..form() }),
                Claim::Repeated,
            ),
            (
                "3 before 4: expired and consumed",
                Some(FormRow { consumed_at: ago(1), expires_at: NOW - 1, ..form() }),
                Claim::Repeated,
            ),
            ("4: expired", Some(FormRow { expires_at: NOW - 1, ..form() }), Claim::Reject),
            ("4: expiring exactly now", Some(FormRow { expires_at: NOW, ..form() }), Claim::Reject),
            (
                "4: expired, claimed 30.01 s ago",
                Some(FormRow { claimed_at: ago(30_010_000), expires_at: NOW - 1, ..form() }),
                Claim::Reject,
            ),
            ("5: claimed 30.01 s ago", Some(FormRow { claimed_at: ago(30_010_000), ..form() }), Claim::Retry),
            ("5: free (released between UPDATE and SELECT)", Some(form()), Claim::Retry),
        ];
        for (case, row, want) in cases {
            assert_eq!(classify_form(row.as_ref(), &who(), NOW), want, "{case}");
        }
    }

    /// The inverse of the click claim's WHERE, first match wins: missing, mismatch, held or
    /// recently consumed, anything else.
    #[test]
    fn classify_click_is_the_inverse_of_the_claim() {
        let other_login = FormRow { login: "other".to_string(), ..click() };
        let cases: Vec<(&str, Option<FormRow>, Claim)> = vec![
            ("a missing row (wiped between upsert and UPDATE)", None, Claim::Retry),
            ("another login's free row", Some(other_login.clone()), Claim::Reject),
            ("another login's held row", Some(FormRow { claimed_at: ago(1), ..other_login }), Claim::Reject),
            ("another module", Some(FormRow { module: "other".to_string(), ..click() }), Claim::Reject),
            ("another action", Some(FormRow { action: "other".to_string(), ..click() }), Claim::Reject),
            (
                "claimed 29.99 s ago, unconsumed",
                Some(FormRow { claimed_at: ago(29_990_000), ..click() }),
                Claim::Repeated,
            ),
            (
                "claimed exactly 30 s ago, unconsumed",
                Some(FormRow { claimed_at: ago(30_000_000), ..click() }),
                Claim::Repeated,
            ),
            ("claimed 30.01 s ago, unconsumed", Some(FormRow { claimed_at: ago(30_010_000), ..click() }), Claim::Retry),
            (
                "consumed 4.99 s ago",
                Some(FormRow { claimed_at: ago(6_000_000), consumed_at: ago(4_990_000), ..click() }),
                Claim::Repeated,
            ),
            (
                "consumed exactly 5 s ago",
                Some(FormRow { claimed_at: ago(6_000_000), consumed_at: ago(5_000_000), ..click() }),
                Claim::Repeated,
            ),
            (
                "consumed 5.01 s ago",
                Some(FormRow { claimed_at: ago(6_000_000), consumed_at: ago(5_010_000), ..click() }),
                Claim::Retry,
            ),
            (
                "consumed 5.01 s ago, its claim < 30 s old",
                Some(FormRow { claimed_at: ago(5_020_000), consumed_at: ago(5_010_000), ..click() }),
                Claim::Retry,
            ),
            ("free (claimable between UPDATE and SELECT)", Some(click()), Claim::Retry),
        ];
        for (case, row, want) in cases {
            assert_eq!(classify_click(row.as_ref(), &who(), NOW), want, "{case}");
        }
    }
}

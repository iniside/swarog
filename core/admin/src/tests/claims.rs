use super::super::*;
use super::support::*;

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
    let ledger = Held::new(
        user_owner(module("ledger", Vec::new(), vec![modal_form("adjust")], true)),
        &user,
    );
    let engine = Arc::new(sourced(vec![ledger.clone() as Arc<dyn controlplane::Provider>]).await);
    let modal = "/admin/_action/ledger/adjust?entity=user:p-1";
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
    let ledger = Held::new(
        user_owner(module("ledger", Vec::new(), vec![multi_confirm("unlock")], true)),
        &user,
    );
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
    let resp = portal_send(
        &engine,
        &st,
        &cookie,
        post,
        &format!("_csrf=csrf&_form={form_id}"),
        false,
    )
    .await;
    assert_completed(&resp, "the confirmed set");
    let calls = ledger.calls();
    assert_eq!(calls.len(), 1, "one invoke");
    assert_eq!(
        calls[0].items,
        vec!["l-1".to_string(), "l-2".to_string()],
        "the stored set, repeats dropped"
    );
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
    let unlock = ActionDecl {
        prepare: true,
        ..multi_confirm("unlock")
    };
    let ledger = Held::new(user_owner(module("ledger", Vec::new(), vec![unlock], true)), &user);
    *ledger.prepared.lock().unwrap() = Ok(Then::Confirm(confirm_spec(None)));
    let engine = Arc::new(sourced(vec![ledger.clone() as Arc<dyn controlplane::Provider>]).await);
    let ids: Vec<String> = (0..=controlplane::MAX_SELECTED).map(|i| format!("l-{i}")).collect();
    let ids: Vec<&str> = ids.iter().map(String::as_str).collect();

    let (status, raw) = portal_get(&engine, &st, &cookie, &items_url("unlock", &[""])).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "an empty item: {raw}");
    assert!(
        raw.contains("an item is empty"),
        "the portal refuses the set itself: {raw}"
    );
    let (status, raw) = portal_get(&engine, &st, &cookie, &items_url("unlock", &ids)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "MAX_SELECTED + 1 items: {raw}");
    assert!(
        raw.contains("select at most"),
        "the portal refuses the set itself: {raw}"
    );
    assert_eq!(
        ledger.prepares.load(Ordering::SeqCst),
        0,
        "a refused set never reaches the provider"
    );
    assert!(
        crate::engine::actions::item_set(Vec::new()).is_err(),
        "an empty set is refused"
    );

    let mut at_cap = ids[..controlplane::MAX_SELECTED].to_vec();
    at_cap.push(ids[0]);
    let (status, raw) = portal_get(&engine, &st, &cookie, &items_url("unlock", &at_cap)).await;
    assert_eq!(status, StatusCode::OK, "MAX_SELECTED items and a repeat: {raw}");
    assert_eq!(
        ledger.prepares.load(Ordering::SeqCst),
        1,
        "a set at the cap is prepared"
    );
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
    let single = || ActionDecl {
        multi: false,
        prepare: true,
        ..multi_confirm("unlock")
    };
    let plain = Held::new(user_owner(module("ledger", Vec::new(), vec![single()], true)), &user);
    *plain.prepared.lock().unwrap() = Ok(Then::Confirm(confirm_spec(None)));
    let plain_engine = Arc::new(sourced(vec![plain.clone() as Arc<dyn controlplane::Provider>]).await);
    let multi = Held::new(
        user_owner(module("ledger", Vec::new(), vec![multi_confirm("unlock")], true)),
        &user,
    );
    *multi.prepared.lock().unwrap() = Ok(Then::Confirm(confirm_spec(None)));
    let multi_engine = Arc::new(sourced(vec![multi.clone() as Arc<dyn controlplane::Provider>]).await);

    let (status, raw) = portal_get(&plain_engine, &st, &cookie, &items_url("unlock", &["l-1"])).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{raw}");
    assert!(
        raw.contains("does not run on selected rows"),
        "the portal refuses the open: {raw}"
    );
    assert_eq!(
        plain.prepares.load(Ordering::SeqCst),
        0,
        "a refused open never prepares"
    );

    let (status, raw) = portal_get(&multi_engine, &st, &cookie, &items_url("unlock", &["l-1", "l-2"])).await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    let body = format!("_csrf=csrf&_form={}", form_id_of(&raw));
    let (status, raw) = portal_post(&plain_engine, &st, &cookie, "/admin/_action/ledger/unlock", &body).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{raw}");
    assert!(
        raw.contains("does not run on selected rows"),
        "the portal refuses the submit: {raw}"
    );
    assert!(
        plain.calls().is_empty() && multi.calls().is_empty(),
        "a refused submit never invokes"
    );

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
    let row = ActionPoint::RowAction("user".to_string());
    let off_table = ActionDecl {
        point: row,
        ..multi_confirm("wipe")
    };
    let invoke = ActionDecl {
        then: Then::Invoke,
        ..multi_confirm("unlock")
    };
    let unprepared = ActionDecl {
        prepare: false,
        ..multi_confirm("bare")
    };
    let moded = ActionDecl {
        then: Then::Form(moded_spec(vec![form_mode("tag", "Tag")])),
        ..multi_confirm("tag")
    };
    let actions = vec![off_table, invoke, unprepared, moded];
    let ledger = Held::new(user_owner(module("ledger", Vec::new(), actions, true)), &user);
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
    assert_eq!(
        ledger.prepares.load(Ordering::SeqCst),
        0,
        "an invalid decl never prepares"
    );
    assert!(ledger.calls().is_empty());

    let pick = ActionDecl {
        then: Then::Form(moded_spec(Vec::new())),
        ..multi_confirm("pick")
    };
    let picked = Held::new(user_owner(module("ledger", Vec::new(), vec![pick], true)), &user);
    *picked.prepared.lock().unwrap() = Ok(Then::Form(moded_spec(vec![form_mode("pick", "Pick")])));
    let picked_engine = Arc::new(sourced(vec![picked.clone() as Arc<dyn controlplane::Provider>]).await);
    let (status, raw) = portal_get(&picked_engine, &st, &cookie, &items_url("pick", &["l-1"])).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{raw}");
    assert!(raw.contains("prepared a form with modes for selected rows"), "{raw}");

    let valid = Held::new(
        user_owner(module("ledger", Vec::new(), vec![multi_confirm("bare")], true)),
        &user,
    );
    *valid.prepared.lock().unwrap() = Ok(Then::Confirm(confirm_spec(None)));
    let valid_engine = Arc::new(sourced(vec![valid.clone() as Arc<dyn controlplane::Provider>]).await);
    let (status, raw) = portal_get(&valid_engine, &st, &cookie, &items_url("bare", &["l-1", "l-2"])).await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    let body = format!("_csrf=csrf&_form={}", form_id_of(&raw));
    let (status, raw) = portal_post(&engine, &st, &cookie, "/admin/_action/ledger/bare", &body).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{raw}");
    assert!(
        raw.contains("does not run on selected rows"),
        "the portal refuses the submit: {raw}"
    );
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
    let single = ActionDecl {
        multi: false,
        ..multi_confirm("wipe")
    };
    let actions = vec![multi_confirm("unlock"), single];
    let ledger = Held::new(user_owner(module("ledger", Vec::new(), actions, true)), &user);
    *ledger.prepared.lock().unwrap() = Ok(Then::Confirm(confirm_spec(None)));
    let engine = Arc::new(sourced(vec![ledger.clone() as Arc<dyn controlplane::Provider>]).await);

    let (_, raw) = portal_get(&engine, &st, &cookie, &items_url("unlock", &["l-1", "l-2"])).await;
    let body = format!("_csrf=csrf&_form={}", form_id_of(&raw));
    let resp = portal_send(&engine, &st, &cookie, "/admin/_action/ledger/unlock", &body, false).await;
    assert_completed(&resp, "the multi submit");
    assert_eq!(
        action_rows(&pool, "actor", &user, "ledger.unlock").await,
        1,
        "one admin.action per submit"
    );
    assert_eq!(
        action_detail(&pool, &user, "ledger.unlock").await,
        format!("2 items: ok: {user}")
    );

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
    forms::claim_click(&pool, &id, &who)
        .await
        .unwrap()
        .expect("a free row is claimed");
    // The first claim as its holder saw it, taken 31 s ago and so open to a takeover.
    set_ago(&pool, &id, "claimed_at", 31).await;
    let late = forms::lookup(&pool, &id).await.unwrap().0.expect("the row");
    let taken = forms::claim_click(&pool, &id, &who)
        .await
        .unwrap()
        .expect("an abandoned claim is taken over");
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
    assert_eq!(
        state().await,
        (taken.claimed_at, false),
        "a late release leaves the takeover held"
    );
    forms::settle(&pool, &late, true).await;
    assert_eq!(
        state().await,
        (taken.claimed_at, false),
        "a late consume leaves the takeover unconsumed"
    );
    forms::settle(&pool, &taken, false).await;
    assert_eq!(state().await, (None, false), "the holder's own release ends the claim");

    let _ = sqlx::query("DELETE FROM admin.forms WHERE id = $1")
        .bind(&id)
        .execute(&pool)
        .await;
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
    let kick = vec![action_decl("kick", ActionPoint::RowAction("user".to_string()), true)];
    let ledger = Held::new(user_owner(module("ledger", Vec::new(), kick, true)), &user);
    let engine = Arc::new(sourced(vec![ledger.clone() as Arc<dyn controlplane::Provider>]).await);
    let (post, body) = ("/admin/_action/ledger/kick", "_csrf=csrf&_entity=user:p-1");
    let who = crate::engine::actions::Claimant {
        login: user.clone(),
        module: "ledger".to_string(),
        action: "kick".to_string(),
    };
    let id = crate::engine::actions::click_row_id(&who, Some(&user_ref("p-1")), None);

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
    assert_completed(
        &portal_send(&engine, &st, &cookie, post, body, false).await,
        "a click past 5 s",
    );
    assert_eq!(ledger.calls().len(), 2, "a click past the repeat window invokes again");
    assert_eq!(
        generation_of(&pool, &id).await,
        first_generation + 1,
        "as the next generation"
    );
    let again_id = ledger.last_request_id();
    assert_ne!(again_id, first_id, "a deliberate repeat has a new request id");

    let refused = BTreeMap::from([("why".to_string(), "refused".to_string())]);
    *ledger.outcome.lock().unwrap() = InvokeOutcome::FieldErrors(refused);
    set_ago(&pool, &id, "consumed_at", 6).await;
    let resp = portal_send(&engine, &st, &cookie, post, body, true).await;
    assert_eq!(
        resp.status(),
        StatusCode::UNPROCESSABLE_ENTITY,
        "field errors release the claim"
    );
    let released_id = ledger.last_request_id();
    assert_ne!(released_id, again_id, "a click past the window is the next generation");
    let resp = portal_send(&engine, &st, &cookie, post, body, true).await;
    assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(ledger.calls().len(), 4, "the retry of a released claim invokes");
    assert_eq!(
        ledger.last_request_id(),
        released_id,
        "the retry of a released claim keeps its request id"
    );

    *ledger.outcome.lock().unwrap() = done(&user);
    sqlx::query("UPDATE admin.forms SET expires_at = now() - interval '1 second' WHERE id = $1")
        .bind(&id)
        .execute(&pool)
        .await
        .unwrap();
    assert_completed(
        &portal_send(&engine, &st, &cookie, post, body, false).await,
        "a click on an expired row",
    );
    assert_eq!(ledger.calls().len(), 5, "a click on an expired row invokes");

    let earlier: Vec<String> = ledger.calls().iter().filter_map(|c| c.request_id.clone()).collect();
    sqlx::query("DELETE FROM admin.forms WHERE id = $1")
        .bind(&id)
        .execute(&pool)
        .await
        .unwrap();
    assert_completed(
        &portal_send(&engine, &st, &cookie, post, body, false).await,
        "a click on a deleted row",
    );
    assert_eq!(ledger.calls().len(), 6, "a click on a deleted row invokes");
    let fresh = ledger.last_request_id();
    assert!(
        !earlier.contains(&fresh),
        "a re-inserted row's request id is new: {fresh} in {earlier:?}"
    );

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
    let kick = action_decl("kick", ActionPoint::RowAction("user".to_string()), true);
    let ledger = Held::new(
        user_owner(module("ledger", Vec::new(), vec![modal_form("adjust"), kick], true)),
        &user,
    );
    let engine = Arc::new(sourced(vec![ledger.clone() as Arc<dyn controlplane::Provider>]).await);
    let tally = actions::Claimant {
        login: user.clone(),
        module: "ledger".to_string(),
        action: "tally".to_string(),
    };
    let claimant = |action: &str| actions::Claimant {
        login: user.clone(),
        module: "ledger".to_string(),
        action: action.to_string(),
    };

    let (_, raw) = portal_get(&engine, &st, &cookie, "/admin/_action/ledger/adjust?entity=user:p-1").await;
    let form_id = form_id_of(&raw);
    let entity = user_ref("p-1");
    let click_id = actions::click_row_id(&claimant("kick"), Some(&entity), None);
    let paths = [
        (
            "adjust",
            form_id.clone(),
            format!("_csrf=csrf&_form={form_id}"),
            "the form path",
        ),
        (
            "kick",
            click_id,
            "_csrf=csrf&_entity=user:p-1".to_string(),
            "the click path",
        ),
    ];
    for (action, id, body, why) in paths {
        let counter = actions::click_row_id(&tally, None, Some(action));
        forms::upsert_click(&pool, &counter, &tally, None, Some(action))
            .await
            .unwrap();
        let stall = stall_claims(&pool, &uniq("t-stall"), &id, &counter).await;
        let uri = format!("/admin/_action/ledger/{action}");
        assert_repeated(
            &pool,
            &user,
            portal_send(&engine, &st, &cookie, &uri, &body, true),
            true,
            why,
        )
        .await;
        drop(stall);
        assert_eq!(
            generation_of(&pool, &counter).await,
            2,
            "{why}: one claim and one retry, no third"
        );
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
    let (cookie, other_cookie) = (
        operator_cookie(&pool, &user).await,
        operator_cookie(&pool, &other).await,
    );
    let kick = action_decl("kick", ActionPoint::RowAction("user".to_string()), true);
    let actions_ = vec![modal_form("adjust"), modal_form("credit"), kick];
    let ledger = Held::new(user_owner(module("ledger", Vec::new(), actions_, true)), &user);
    let engine = Arc::new(sourced(vec![ledger.clone() as Arc<dyn controlplane::Provider>]).await);
    let modal = "/admin/_action/ledger/adjust?entity=user:p-1";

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
        (
            other_cookie.as_str(),
            "adjust",
            fresh.clone(),
            "another login's form id",
        ),
        (
            cookie.as_str(),
            "credit",
            fresh.clone(),
            "a form id minted for another action",
        ),
    ];
    for (cookie, action, id, why) in cases {
        let (uri, body) = (
            format!("/admin/_action/ledger/{action}"),
            format!("_csrf=csrf&_form={id}"),
        );
        let (status, raw) = portal_post(&engine, &st, cookie, &uri, &body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{why}: {raw}");
    }

    let who = actions::Claimant {
        login: user.clone(),
        module: "ledger".to_string(),
        action: "kick".to_string(),
    };
    let entity = user_ref("p-1");
    let click_id = actions::click_row_id(&who, Some(&entity), None);
    let as_form = format!("_csrf=csrf&_form={click_id}");
    forms::upsert_click(&pool, &click_id, &who, Some(&entity), None)
        .await
        .unwrap();
    let (status, raw) = portal_post(&engine, &st, &cookie, "/admin/_action/ledger/kick", &as_form).await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "a free click row posted as a form: {raw}"
    );
    let row = forms::claim_click(&pool, &click_id, &who)
        .await
        .unwrap()
        .expect("a free click row is claimed");
    let (status, raw) = portal_post(&engine, &st, &cookie, "/admin/_action/ledger/kick", &as_form).await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "a claimed click row posted as a form: {raw}"
    );
    forms::settle(&pool, &row, true).await;
    let (status, raw) = portal_post(&engine, &st, &cookie, "/admin/_action/ledger/kick", &as_form).await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "a consumed click row posted as a form: {raw}"
    );
    assert!(
        ledger.calls().is_empty(),
        "a refused form id never reaches the provider"
    );

    let body = format!("_csrf=csrf&_form={fresh}");
    let resp = portal_send(&engine, &st, &cookie, "/admin/_action/ledger/adjust", &body, false).await;
    assert_completed(&resp, "the fresh instance on its own action");
    assert_eq!(
        ledger.calls().len(),
        1,
        "the refusals left the fresh instance claimable"
    );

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
    let point = ActionPoint::RowAction("user".to_string());
    let adjust = ActionDecl {
        then: Then::Form(spec),
        ..action_decl("adjust", point, true)
    };
    let ledger = Recording::new(user_owner(module("ledger", Vec::new(), vec![adjust], true)), &[]);
    let engine = Arc::new(sourced(vec![ledger.clone() as Arc<dyn controlplane::Provider>]).await);

    let modal = "/admin/_action/ledger/adjust?entity=user:p-1&item=slot-3";
    let (status, raw) = portal_get(&engine, &st, &cookie, modal).await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    let form_id = form_id_of(&raw);
    let body = format!("_csrf=csrf&_form={form_id}&note=hi&lock=forged");
    let _ = portal_post(&engine, &st, &cookie, "/admin/_action/ledger/adjust", &body).await;
    let calls = ledger.invoked.lock().unwrap().clone();
    assert_eq!(calls.len(), 1, "one invoke");
    assert_eq!(calls[0].item.as_deref(), Some("slot-3"), "the item is the row's");
    assert_eq!(
        calls[0].expected_revision,
        Some(7),
        "the expected revision is the stored spec's"
    );
    assert_eq!(calls[0].entity, Some(user_ref("p-1")), "the entity is the row's");
    let want = BTreeMap::from([
        ("note".to_string(), "hi".to_string()),
        ("lock".to_string(), "kept".to_string()),
    ]);
    assert_eq!(calls[0].input, want, "a readonly field takes its stored default");

    cleanup_user(&pool, &user).await;
}

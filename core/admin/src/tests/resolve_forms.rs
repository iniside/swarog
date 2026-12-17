use super::super::*;
use super::support::*;

/// A POST of an action id its module never declared is the portal's 404 naming
/// `<module>/<action>`, and the provider is never invoked: the portal's own lookup is the
/// only guard, controlplane does not refuse an undeclared id.
#[tokio::test(flavor = "multi_thread")]
async fn a_post_of_an_undeclared_action_is_a_404_and_never_reaches_the_provider() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-undeclared-action");
    let cookie = operator_cookie(&pool, &user).await;
    let wipe = action_decl("wipe", ActionPoint::PanelTool("saves".to_string()), true);
    let storage = user_owner(module("storage", vec![user_tab("saves", "saves")], vec![wipe], true));
    let storage = Recording::new(storage, &[]);
    let engine = Arc::new(sourced(vec![storage.clone() as Arc<dyn controlplane::Provider>]).await);

    let (status, raw) = portal_post(
        &engine,
        &st,
        &cookie,
        "/admin/_action/storage/save.download",
        "_csrf=csrf",
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{raw}");
    assert!(raw.contains("storage&#x2f;save.download: not found"), "{raw}");
    assert_eq!(
        storage.invokes.load(Ordering::SeqCst),
        0,
        "an undeclared action never reaches the provider"
    );

    cleanup_user(&pool, &user).await;
}

/// A panel form's modes: an operator's GET draws only the modes it may use, picking the
/// first; a body naming no mode, or a mode the row does not hold, is refused before the
/// provider runs; a held mode invokes that mode's action.
#[tokio::test(flavor = "multi_thread")]
async fn a_panel_form_draws_the_admitted_modes_and_submits_the_posted_one() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-panel-modes");
    let cookie = operator_cookie(&pool, &user).await;
    let point = ActionPoint::PanelForm("funds".to_string());
    let burn = ActionDecl {
        min_role: Role::Admin,
        ..action_decl("burn", point.clone(), true)
    };
    let actions = vec![
        action_decl("grant", point.clone(), true),
        action_decl("revoke", point, true),
        burn,
    ];
    let manifest = user_owner(module("ledger", vec![user_tab("funds", "funds")], actions, true));
    let modes = vec![
        form_mode("grant", "Grant"),
        form_mode("revoke", "Revoke"),
        form_mode("burn", "Burn"),
    ];
    let ledger = Recording::new(manifest, &[("funds", answer(Primitive::Form(moded_spec(modes))))]);
    let engine = Arc::new(sourced(vec![ledger.clone() as Arc<dyn controlplane::Provider>]).await);
    let panel = "/admin/_panel/ledger/funds?entity=user:p-1";

    let (status, raw) = portal_get(&engine, &st, &cookie, panel).await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    assert!(
        raw.contains(r#"data-mode="grant""#) && raw.contains(r#"data-mode="revoke""#),
        "{raw}"
    );
    assert!(
        !raw.contains(r#"data-mode="burn""#),
        "an admin-only mode is not drawn to an operator: {raw}"
    );
    assert!(
        raw.contains(r#"name="_mode" value="grant""#),
        "the first admitted mode is picked: {raw}"
    );
    for (mode, why) in [
        ("&_mode=burn", "a mode the row does not hold"),
        ("", "a body naming no mode"),
    ] {
        let (_, raw) = portal_get(&engine, &st, &cookie, panel).await;
        let body = format!("_csrf=csrf&_form={}{mode}", form_id_of(&raw));
        let (status, raw) = portal_post(&engine, &st, &cookie, "/admin/_action/ledger/grant", &body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{why}: {raw}");
        assert!(ledger.invoked_actions().is_empty(), "{why} never reaches the provider");
    }
    let (_, raw) = portal_get(&engine, &st, &cookie, panel).await;
    let body = format!("_csrf=csrf&_form={}&_mode=revoke", form_id_of(&raw));
    let _ = portal_post(&engine, &st, &cookie, "/admin/_action/ledger/grant", &body).await;
    assert_eq!(
        ledger.invoked_actions(),
        vec!["revoke".to_string()],
        "the posted mode's action runs"
    );

    cleanup_user(&pool, &user).await;
}

/// A claimed form row whose stored spec no longer decodes answers 503 and is released
/// before the answer, so it is not held for the claim window; the provider is never called.
#[tokio::test(flavor = "multi_thread")]
async fn an_undecodable_claimed_form_answers_503_and_is_released() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-undecodable-form");
    let cookie = operator_cookie(&pool, &user).await;
    let point = ActionPoint::PanelForm("funds".to_string());
    let grant = vec![action_decl("grant", point, true)];
    let manifest = user_owner(module("ledger", vec![user_tab("funds", "funds")], grant, true));
    let ledger = Recording::new(manifest, &[("funds", answer(Primitive::Form(moded_spec(Vec::new()))))]);
    let engine = Arc::new(sourced(vec![ledger.clone() as Arc<dyn controlplane::Provider>]).await);

    let (status, raw) = portal_get(&engine, &st, &cookie, "/admin/_panel/ledger/funds?entity=user:p-1").await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    let form_id = form_id_of(&raw);
    sqlx::query("UPDATE admin.forms SET spec = '{\"kind\":\"Form\"}'::jsonb WHERE id = $1")
        .bind(&form_id)
        .execute(&pool)
        .await
        .unwrap();
    let held = || async {
        sqlx::query_scalar::<_, bool>("SELECT claimed_at IS NOT NULL FROM admin.forms WHERE id = $1")
            .bind(&form_id)
            .fetch_one(&pool)
            .await
            .unwrap()
    };
    let body = format!("_csrf=csrf&_form={form_id}");
    for attempt in ["the first submit", "a resubmit"] {
        let (status, raw) = portal_post(&engine, &st, &cookie, "/admin/_action/ledger/grant", &body).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{attempt}: {raw}");
        assert!(
            !held().await,
            "{attempt}: the undecodable row is released before the 503"
        );
    }
    assert!(
        ledger.invoked_actions().is_empty(),
        "an undecodable row never reaches the provider"
    );

    cleanup_user(&pool, &user).await;
}

/// A claimed click row whose stored spec no longer decodes answers 503 and is released
/// before the answer, so it is not held for the claim window; the provider is never called.
#[tokio::test(flavor = "multi_thread")]
async fn an_undecodable_claimed_click_answers_503_and_is_released() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-undecodable-click");
    let cookie = operator_cookie(&pool, &user).await;
    let kick = vec![action_decl("kick", ActionPoint::RowAction("user".to_string()), true)];
    let ledger = Recording::new(user_owner(module("ledger", Vec::new(), kick, true)), &[]);
    let engine = Arc::new(sourced(vec![ledger.clone() as Arc<dyn controlplane::Provider>]).await);

    let who = crate::engine::actions::Claimant {
        login: user.clone(),
        module: "ledger".to_string(),
        action: "kick".to_string(),
    };
    let entity = user_ref("p-1");
    let click_id = crate::engine::actions::click_row_id(&who, Some(&entity), None);
    crate::engine::forms::upsert_click(&pool, &click_id, &who, Some(&entity), None)
        .await
        .unwrap();
    sqlx::query("UPDATE admin.forms SET spec = '{\"kind\":\"Unknown\"}'::jsonb WHERE id = $1")
        .bind(&click_id)
        .execute(&pool)
        .await
        .unwrap();
    let held = || async {
        sqlx::query_scalar::<_, bool>("SELECT claimed_at IS NOT NULL FROM admin.forms WHERE id = $1")
            .bind(&click_id)
            .fetch_one(&pool)
            .await
            .unwrap()
    };
    for attempt in ["the first click", "a repeated click"] {
        let body = "_csrf=csrf&_entity=user:p-1";
        let (status, raw) = portal_post(&engine, &st, &cookie, "/admin/_action/ledger/kick", body).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{attempt}: {raw}");
        assert!(
            !held().await,
            "{attempt}: the undecodable click row is released before the 503"
        );
    }
    assert!(
        ledger.invoked_actions().is_empty(),
        "an undecodable click row never reaches the provider"
    );

    cleanup_user(&pool, &user).await;
}

/// A modal `Then::Form`'s mode actions draw in no menu and are refused as a bare click; the
/// modal's form posted with a mode invokes that mode's action.
#[tokio::test(flavor = "multi_thread")]
async fn a_modal_form_s_mode_actions_run_only_from_the_form() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-modal-modes");
    let cookie = operator_cookie(&pool, &user).await;
    let row = || ActionPoint::RowAction("user".to_string());
    let spec = moded_spec(vec![form_mode("credit", "Credit"), form_mode("debit", "Debit")]);
    let adjust = ActionDecl {
        then: Then::Form(spec),
        ..action_decl("adjust", row(), true)
    };
    let actions = vec![
        adjust,
        action_decl("credit", row(), true),
        action_decl("debit", row(), true),
    ];
    let ledger = Recording::new(user_owner(module("ledger", Vec::new(), actions, true)), &[]);
    let engine = Arc::new(sourced(vec![ledger.clone() as Arc<dyn controlplane::Provider>]).await);

    let (status, raw) = portal_get(&engine, &st, &cookie, "/admin/_menu/user/p-1").await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    assert!(raw.contains("adjust"), "the form's action is in the menu: {raw}");
    assert!(
        !raw.contains("credit") && !raw.contains("debit"),
        "a mode action is in no menu: {raw}"
    );
    let bare = "_csrf=csrf&_entity=user:p-1";
    let (status, raw) = portal_post(&engine, &st, &cookie, "/admin/_action/ledger/credit", bare).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{raw}");
    assert!(
        ledger.invoked_actions().is_empty(),
        "a bare click on a mode action never reaches the provider"
    );

    let (status, raw) = portal_get(&engine, &st, &cookie, "/admin/_action/ledger/adjust?entity=user:p-1").await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    let body = format!("_csrf=csrf&_form={}&_mode=debit", form_id_of(&raw));
    let _ = portal_post(&engine, &st, &cookie, "/admin/_action/ledger/adjust", &body).await;
    assert_eq!(
        ledger.invoked_actions(),
        vec!["debit".to_string()],
        "the posted mode's action runs"
    );

    cleanup_user(&pool, &user).await;
}

/// A panel form's request id field shows the id of the instance it posts as, which the
/// submit sends as `request_id` whatever mode it picks; the field never enters the input, and
/// a body posting its key is refused before the provider runs.
#[tokio::test(flavor = "multi_thread")]
async fn a_panel_form_s_request_id_is_its_instance_id_and_never_its_input() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-panel-rid");
    let cookie = operator_cookie(&pool, &user).await;
    let point = ActionPoint::PanelForm("funds".to_string());
    let actions = vec![
        action_decl("grant", point.clone(), true),
        action_decl("revoke", point, true),
    ];
    let manifest = user_owner(module("ledger", vec![user_tab("funds", "funds")], actions, true));
    let spec = request_id_spec(vec![form_mode("grant", "Grant"), form_mode("revoke", "Revoke")]);
    let ledger = Recording::new(manifest, &[("funds", answer(Primitive::Form(spec)))]);
    let engine = Arc::new(sourced(vec![ledger.clone() as Arc<dyn controlplane::Provider>]).await);
    let panel = "/admin/_panel/ledger/funds?entity=user:p-1";

    let (_, raw) = portal_get(&engine, &st, &cookie, panel).await;
    let hostile = format!("_csrf=csrf&_form={}&_mode=grant&rid=forged", form_id_of(&raw));
    let (status, raw) = portal_post(&engine, &st, &cookie, "/admin/_action/ledger/grant", &hostile).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{raw}");
    assert!(
        ledger.invoked_actions().is_empty(),
        "a body posting the request id never reaches the provider"
    );

    let (status, raw) = portal_get(&engine, &st, &cookie, panel).await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    let form_id = form_id_of(&raw);
    assert_request_id_drawn(&raw, &form_id);
    let body = format!("_csrf=csrf&_form={form_id}&_mode=revoke&note=hi");
    let _ = portal_post(&engine, &st, &cookie, "/admin/_action/ledger/grant", &body).await;
    let calls = ledger.invoked.lock().unwrap().clone();
    assert_eq!(calls.len(), 1, "one invoke");
    assert_eq!(calls[0].action, "revoke");
    assert_eq!(
        calls[0].request_id.as_deref(),
        Some(form_id.as_str()),
        "the drawn id is the one sent"
    );
    let want = BTreeMap::from([("note".to_string(), "hi".to_string())]);
    assert_eq!(calls[0].input, want, "the request id never enters the input");

    cleanup_user(&pool, &user).await;
}

/// A modal `Then::Form`'s request id field shows the id of the instance the modal posts as,
/// which the submit sends as `request_id`, and stays out of the input.
#[tokio::test(flavor = "multi_thread")]
async fn a_modal_form_s_request_id_is_its_instance_id_and_never_its_input() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-modal-rid");
    let cookie = operator_cookie(&pool, &user).await;
    let row = || ActionPoint::RowAction("user".to_string());
    let spec = request_id_spec(Vec::new());
    let adjust = ActionDecl {
        then: Then::Form(spec),
        ..action_decl("adjust", row(), true)
    };
    let ledger = Recording::new(user_owner(module("ledger", Vec::new(), vec![adjust], true)), &[]);
    let engine = Arc::new(sourced(vec![ledger.clone() as Arc<dyn controlplane::Provider>]).await);

    let (status, raw) = portal_get(&engine, &st, &cookie, "/admin/_action/ledger/adjust?entity=user:p-1").await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    let form_id = form_id_of(&raw);
    assert_request_id_drawn(&raw, &form_id);
    let body = format!("_csrf=csrf&_form={form_id}&note=hi");
    let _ = portal_post(&engine, &st, &cookie, "/admin/_action/ledger/adjust", &body).await;
    let calls = ledger.invoked.lock().unwrap().clone();
    assert_eq!(calls.len(), 1, "one invoke");
    assert_eq!(
        calls[0].request_id.as_deref(),
        Some(form_id.as_str()),
        "the drawn id is the one sent"
    );
    let want = BTreeMap::from([("note".to_string(), "hi".to_string())]);
    assert_eq!(calls[0].input, want, "the request id never enters the input");

    cleanup_user(&pool, &user).await;
}

/// A panel form with a required change note draws it as `_reason`; a submit without one is
/// a 422 naming the note and never reaches the provider, and one with it sends the trimmed
/// note as `InvokeCall::reason`, outside the input.
#[tokio::test(flavor = "multi_thread")]
async fn a_panel_form_s_required_reason_is_refused_when_missing_and_sent_when_given() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-panel-reason");
    let cookie = operator_cookie(&pool, &user).await;
    let actions = vec![action_decl("grant", ActionPoint::PanelForm("funds".to_string()), true)];
    let manifest = user_owner(module("ledger", vec![user_tab("funds", "funds")], actions, true));
    let spec = reason_spec(controlplane::ReasonReq::Required);
    let ledger = Recording::new(manifest, &[("funds", answer(Primitive::Form(spec)))]);
    let engine = Arc::new(sourced(vec![ledger.clone() as Arc<dyn controlplane::Provider>]).await);

    let (status, raw) = portal_get(&engine, &st, &cookie, "/admin/_panel/ledger/funds?entity=user:p-1").await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    assert!(
        raw.contains(r#"<input name="_reason" class="input""#),
        "the change note is drawn: {raw}"
    );
    assert!(
        raw.contains(r#"placeholder="Why? (recorded in the audit log)""#),
        "{raw}"
    );
    assert!(raw.contains("Change note"), "{raw}");
    let form_id = form_id_of(&raw);
    let body = format!("_csrf=csrf&_form={form_id}&note=hi&_reason=+++");
    let (status, raw) = portal_post(&engine, &st, &cookie, "/admin/_action/ledger/grant", &body).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{raw}");
    assert!(raw.contains("a reason is required"), "the note's error is drawn: {raw}");
    assert!(
        ledger.invoked_actions().is_empty(),
        "a submit without the required note never invokes"
    );

    let body = format!("_csrf=csrf&_form={form_id}&note=hi&_reason=+fix+typo+");
    let _ = portal_post(&engine, &st, &cookie, "/admin/_action/ledger/grant", &body).await;
    let calls = ledger.invoked.lock().unwrap().clone();
    assert_eq!(calls.len(), 1, "one invoke");
    assert_eq!(
        calls[0].reason.as_deref(),
        Some("fix typo"),
        "the trimmed note is the call's reason"
    );
    let want = BTreeMap::from([("note".to_string(), "hi".to_string())]);
    assert_eq!(calls[0].input, want, "the note never enters the input");

    cleanup_user(&pool, &user).await;
}

/// A panel form drawing no change note refuses a posted `_reason` as an unexpected field, and
/// the provider is never invoked.
#[tokio::test(flavor = "multi_thread")]
async fn a_panel_form_without_a_change_note_refuses_a_posted_reason() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-panel-no-reason");
    let cookie = operator_cookie(&pool, &user).await;
    let actions = vec![action_decl("grant", ActionPoint::PanelForm("funds".to_string()), true)];
    let manifest = user_owner(module("ledger", vec![user_tab("funds", "funds")], actions, true));
    let spec = reason_spec(controlplane::ReasonReq::None);
    let ledger = Recording::new(manifest, &[("funds", answer(Primitive::Form(spec)))]);
    let engine = Arc::new(sourced(vec![ledger.clone() as Arc<dyn controlplane::Provider>]).await);

    let (status, raw) = portal_get(&engine, &st, &cookie, "/admin/_panel/ledger/funds?entity=user:p-1").await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    assert!(!raw.contains(r#"name="_reason""#), "no change note is drawn: {raw}");
    let body = format!("_csrf=csrf&_form={}&note=hi&_reason=sneaked", form_id_of(&raw));
    let (status, raw) = portal_post(&engine, &st, &cookie, "/admin/_action/ledger/grant", &body).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{raw}");
    assert!(raw.contains("unexpected field"), "{raw}");
    assert!(ledger.invoked_actions().is_empty(), "a refused body never invokes");

    cleanup_user(&pool, &user).await;
}

/// A modal `Then::Form` with an optional change note draws it as `_reason`, submits without
/// one, and sends a given one as `InvokeCall::reason`.
#[tokio::test(flavor = "multi_thread")]
async fn a_modal_form_s_optional_reason_is_sent_when_given() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-modal-reason");
    let cookie = operator_cookie(&pool, &user).await;
    let spec = reason_spec(controlplane::ReasonReq::Optional);
    let row = ActionPoint::RowAction("user".to_string());
    let adjust = ActionDecl {
        then: Then::Form(spec),
        ..action_decl("adjust", row, true)
    };
    let ledger = Recording::new(user_owner(module("ledger", Vec::new(), vec![adjust], true)), &[]);
    let engine = Arc::new(sourced(vec![ledger.clone() as Arc<dyn controlplane::Provider>]).await);
    let open = "/admin/_action/ledger/adjust?entity=user:p-1";

    let (status, raw) = portal_get(&engine, &st, &cookie, open).await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    assert!(
        raw.contains(r#"<input name="_reason" class="input""#),
        "the change note is drawn: {raw}"
    );
    assert!(
        !raw.contains(r#"autocomplete="off" required"#),
        "an optional note is not required: {raw}"
    );
    let body = format!("_csrf=csrf&_form={}&note=hi", form_id_of(&raw));
    let _ = portal_post(&engine, &st, &cookie, "/admin/_action/ledger/adjust", &body).await;
    let (_, raw) = portal_get(&engine, &st, &cookie, open).await;
    let body = format!("_csrf=csrf&_form={}&note=hi&_reason=user+asked", form_id_of(&raw));
    let _ = portal_post(&engine, &st, &cookie, "/admin/_action/ledger/adjust", &body).await;
    let calls = ledger.invoked.lock().unwrap().clone();
    assert_eq!(calls.len(), 2, "both submits invoke: {calls:?}");
    assert_eq!(calls[0].reason, None, "no note, no reason");
    assert_eq!(
        calls[1].reason.as_deref(),
        Some("user asked"),
        "the note is the call's reason"
    );

    cleanup_user(&pool, &user).await;
}

/// `LocalFace::invoke` refuses an action on a contribution declaring `readonly` before its
/// provider runs, as it refuses one of a module that does not write, and refuses a link as
/// invalid; another action of the same module reaches the provider.
#[tokio::test]
async fn the_local_face_refuses_a_write_on_a_readonly_contribution() {
    use controlplane::ControlPlane as _;
    let saves = ContributionDecl {
        readonly: Some("inspection only".to_string()),
        ..user_tab("saves", "saves")
    };
    let link = controlplane::Link::Page {
        module: "storage".to_string(),
        page: "saves".to_string(),
        params: BTreeMap::new(),
    };
    let actions = vec![
        action_decl("wipe", ActionPoint::PanelTool("saves".to_string()), true),
        action_decl("kick", ActionPoint::RowAction("user".to_string()), true),
        ActionDecl {
            then: Then::Link(link),
            ..action_decl("open", ActionPoint::PanelTool("saves".to_string()), true)
        },
    ];
    let storage = Recording::new(module("storage", vec![saves], actions, true), &[]);
    let face = controlplane::LocalFace::new(vec![storage.clone() as Arc<dyn controlplane::Provider>]);
    let call = |action: &str| InvokeCall {
        module: "storage".to_string(),
        action: action.to_string(),
        entity: None,
        input: BTreeMap::new(),
        expected_revision: None,
        reason: None,
        operator: "ops".to_string(),
        item: None,
        items: Vec::new(),
        request_id: None,
    };
    let refused = face
        .invoke(call("wipe"))
        .await
        .expect_err("a read-only contribution's action is refused");
    assert_eq!(refused.status, opsapi::Status::Forbidden, "{refused}");
    assert!(refused.to_string().contains(r#"contribution "saves""#), "{refused}");
    let invalid = face.invoke(call("open")).await.expect_err("a link has no invoke");
    assert_eq!(invalid.status, opsapi::Status::Invalid, "{invalid}");
    assert_eq!(storage.invokes.load(Ordering::SeqCst), 0);
    let _ = face.invoke(call("kick")).await;
    let off = "an action off the read-only contribution reaches the provider";
    assert_eq!(storage.invokes.load(Ordering::SeqCst), 1, "{off}");
}

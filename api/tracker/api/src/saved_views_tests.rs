use super::*;

#[test]
fn saved_view_caps_are_pinned() {
    assert_eq!(
        (
            MAX_VIEW_NAME_BYTES,
            MAX_VIEW_COLUMNS,
            MAX_PRIVATE_VIEWS,
            MAX_SHARED_VIEWS
        ),
        (64, 16, 50, 50)
    );
}

#[test]
fn saved_views_round_trip() {
    let shared = SavedView {
        id: "00000000-0000-0000-0000-000000000001".into(),
        project: "00000000-0000-0000-0000-000000000002".into(),
        name: "Open bugs".into(),
        query: "type:bug -state:done sort:priority".into(),
        columns: vec!["state".into(), "plan".into()],
        shared: true,
        mine: false,
        created_by: "Alice#0001".into(),
        version: 3,
        created_at: "2026-12-21T10:00:00Z".into(),
        updated_at: "2026-12-21T11:00:00Z".into(),
    };
    let private = SavedView {
        query: String::new(),
        columns: Vec::new(),
        shared: false,
        mine: true,
        ..shared.clone()
    };
    let views = SavedViews {
        views: vec![shared, private],
    };
    let json = serde_json::to_string(&views).unwrap();
    assert_eq!(serde_json::from_str::<SavedViews>(&json).unwrap(), views, "{json}");
}

/// Reads are retry-safe, writes are not, and only the public read skips the user token.
#[test]
fn view_ops_are_described_on_user() {
    let ops = user_rpc::describe().ops;
    for (method, path, signed_in, read) in [
        ("tracker.listViews", "/tracker/projects/{id}/views/list", true, true),
        (
            "tracker.publicViews",
            "/tracker/public/projects/{id}/views/list",
            false,
            true,
        ),
        ("tracker.createView", "/tracker/projects/{id}/views", true, false),
        ("tracker.editView", "/tracker/projects/{id}/views/edit", true, false),
        ("tracker.deleteView", "/tracker/projects/{id}/views/delete", true, false),
        ("tracker.shareView", "/tracker/projects/{id}/views/share", true, false),
    ] {
        let op = ops
            .iter()
            .find(|o| o.method == method)
            .unwrap_or_else(|| panic!("{method} described"));
        assert_eq!((op.verb.as_str(), op.path.as_str()), ("POST", path), "{method}");
        let auth = if signed_in {
            opsapi::AuthReq::User
        } else {
            opsapi::AuthReq::None
        };
        assert_eq!(op.auth, auth, "{method}");
        let retry = if read {
            opsapi::RetryMode::OnceAfterReconnect
        } else {
            opsapi::RetryMode::Never
        };
        assert_eq!(op.retry_mode, retry, "{method}");
    }
}

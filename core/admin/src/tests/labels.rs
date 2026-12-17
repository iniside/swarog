use super::super::*;
use super::support::*;

// ---- labels ------------------------------------------------------------------------

/// Only the module declaring the `user` kind is asked for its labels; another module's
/// `EntityLabel` of the kind gets no call, though it sorts first.
#[tokio::test(start_paused = true)]
async fn only_the_kinds_owner_answers_its_labels() {
    let handles = BTreeMap::from([
        ("p-1".to_string(), text("Anna#1")),
        ("p-2".to_string(), text("Bjorn#2")),
    ]);
    let owner = Recording::new(
        label_owner(user_label(Role::Viewer)),
        &[("handle", answer(Primitive::ColumnCells(handles)))],
    );
    let rival = Recording::new(
        module(
            "aardvark",
            vec![ContributionDecl {
                order: -1,
                ..user_label(Role::Viewer)
            }],
            Vec::new(),
            false,
        ),
        &[(
            "handle",
            answer(Primitive::ColumnCells(BTreeMap::from([(
                "p-1".to_string(),
                text("spoofed"),
            )]))),
        )],
    );
    let engine = sourced(vec![rival.clone(), owner.clone()]).await;

    let got = label_pass(&engine, Role::Viewer, &users_table(drawn_rows())).await;
    assert_eq!(got, labelled(&[("p-1", "Anna#1"), ("p-2", "Bjorn#2")]));
    assert!(rival.calls().is_empty(), "a non-owner's label is never called");
    let calls = owner.calls();
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert_eq!(calls[0].refs, ["p-1", "p-2"]);
    assert_eq!(calls[0].entity, None);
}

/// More distinct refs than `MAX_PANEL_REFS` go out as chunks of at most the cap, and their
/// answers together label every ref.
#[tokio::test(start_paused = true)]
async fn labels_over_the_cap_fill_every_ref() {
    let owner = Chunked::serving(label_owner(user_label(Role::Viewer)), &[]);
    let engine = sourced(vec![owner.clone()]).await;
    let ids = user_ids(2 * controlplane::MAX_PANEL_REFS + 1);
    let rows = ids
        .iter()
        .map(|id| Row {
            cells: vec![user_link(id, id)],
            ..table_row(None, id)
        })
        .collect();

    let got = label_pass(&engine, Role::Viewer, &users_table(rows)).await;
    let sizes: Vec<usize> = owner.calls().iter().map(Vec::len).collect();
    assert_eq!(sizes, [controlplane::MAX_PANEL_REFS, controlplane::MAX_PANEL_REFS, 1]);
    let pairs: Vec<(&str, &str)> = ids.iter().map(|id| (id.as_str(), id.as_str())).collect();
    assert_eq!(got, labelled(&pairs));
}

/// A timeline entry whose actor links one user and whose target is another labels both in
/// one call; an actor without an entity link and a repeated ref add nothing.
#[tokio::test(start_paused = true)]
async fn an_entry_carrying_an_actor_and_a_target_of_one_kind_labels_both() {
    let owner = Chunked::serving(label_owner(user_label(Role::Viewer)), &[]);
    let engine = sourced(vec![owner.clone()]).await;
    let entry = |actor: Option<Cell>, target: &str| controlplane::TimelineEntry {
        at: "2026-11-19T10:00:00Z".to_string(),
        actor,
        title: None,
        verb: "gifted".to_string(),
        target: Some(user_ref(target)),
        summary: String::new(),
        badges: Vec::new(),
        detail: None,
        icon: String::new(),
        tone: None,
    };
    let linked = Cell {
        link: Some(controlplane::Link::Entity(user_ref("p-1"))),
        ..text("p-1")
    };
    let body = Primitive::Timeline(controlplane::Timeline {
        entries: vec![entry(Some(linked), "p-2"), entry(Some(text("system")), "p-1")],
        cursor_before: None,
        live: false,
        days: false,
        date_only: false,
    });

    let got = label_pass(&engine, Role::Viewer, &body).await;
    assert_eq!(got, labelled(&[("p-1", "p-1"), ("p-2", "p-2")]));
    assert_eq!(owner.calls(), [["p-1", "p-2"]]);
}

/// An unlinked cell labelled with a user whose id is its text is asked as a linked one is;
/// a labelled cell whose text is not the ref's id is not.
#[tokio::test(start_paused = true)]
async fn an_unlinked_labelled_cell_is_asked_when_its_text_is_the_id() {
    let owner = Chunked::serving(label_owner(user_label(Role::Viewer)), &[]);
    let engine = sourced(vec![owner.clone()]).await;
    let tagged = |id: &str, value: &str| Cell {
        label: Some(user_ref(id)),
        ..text(value)
    };
    let body = Primitive::PropertyList(PropertyList {
        items: vec![
            ("Owner".to_string(), tagged("p-1", "p-1")),
            ("Friend".to_string(), tagged("p-2", "Bjorn")),
        ],
        columns: 1,
        item: None,
        code: None,
    });

    let got = label_pass(&engine, Role::Viewer, &body).await;
    assert_eq!(got, labelled(&[("p-1", "p-1")]));
    assert_eq!(owner.calls(), [["p-1"]]);
}

/// A label answer holding a cell with both a link and a label is refused whole: the pass
/// labels nothing of the kind.
#[tokio::test(start_paused = true)]
async fn a_label_answer_with_a_linked_and_labelled_cell_labels_nothing() {
    let both = Cell {
        label: Some(user_ref("p-1")),
        ..user_link("p-1", "Anna#1")
    };
    let owner = Recording::new(
        label_owner(user_label(Role::Viewer)),
        &[(
            "handle",
            answer(Primitive::ColumnCells(BTreeMap::from([("p-1".to_string(), both)]))),
        )],
    );
    let engine = sourced(vec![owner.clone()]).await;

    assert!(label_pass(&engine, Role::Viewer, &users_table(drawn_rows()))
        .await
        .is_empty());
    assert_eq!(owner.calls().len(), 1);
}

/// A label that errors, answers another primitive, times out, sits above the operator's role
/// or leaves an id out labels nothing of it, and the pass has no failure to report: the ref
/// draws its plain id with no banner. A denied label makes no call.
#[tokio::test(start_paused = true)]
async fn a_failed_timed_out_denied_or_missing_label_leaves_the_plain_id() {
    let table = || users_table(drawn_rows());
    for (planned, why) in [
        (ChunkAnswer::Fail, "an error"),
        (ChunkAnswer::Wrong, "another primitive"),
    ] {
        let plan = [("p-1", Duration::ZERO, planned)];
        let owner = Chunked::serving(label_owner(user_label(Role::Viewer)), &plan);
        let engine = sourced(vec![owner.clone()]).await;
        assert!(label_pass(&engine, Role::Viewer, &table()).await.is_empty(), "{why}");
        assert_eq!(owner.calls().len(), 1, "{why}");
    }

    let late = CHUNKED_DEADLINE * 11 / 10;
    let plan = [("p-1", late, ChunkAnswer::Cells)];
    let owner = Chunked::serving(label_owner(user_label(Role::Viewer)), &plan);
    let engine = sourced(vec![owner.clone()]).await;
    let start = tokio::time::Instant::now();
    assert!(
        label_pass(&engine, Role::Viewer, &table()).await.is_empty(),
        "a late label"
    );
    assert!(
        start.elapsed() < late,
        "the label is dropped at its deadline: {:?}",
        start.elapsed()
    );

    let owner = Chunked::serving(label_owner(user_label(Role::Admin)), &[]);
    let engine = sourced(vec![owner.clone()]).await;
    assert!(
        label_pass(&engine, Role::Operator, &table()).await.is_empty(),
        "a denied label"
    );
    assert!(
        owner.calls().is_empty(),
        "a label above the operator's role is never called"
    );
    assert_eq!(
        label_pass(&engine, Role::Admin, &table()).await,
        labelled(&[("p-1", "p-1"), ("p-2", "p-2")])
    );

    let partial = BTreeMap::from([("p-2".to_string(), text("Bjorn#2"))]);
    let owner = Recording::new(
        label_owner(user_label(Role::Viewer)),
        &[("handle", answer(Primitive::ColumnCells(partial)))],
    );
    let engine = sourced(vec![owner]).await;
    assert_eq!(
        label_pass(&engine, Role::Viewer, &table()).await,
        labelled(&[("p-2", "Bjorn#2")])
    );
}

/// The pass reads the refs the body draws as their raw id: each cell, at any depth of its
/// `more`, whose entity link's id is its text. A row's entity and a linked cell drawing other
/// text add nothing, and a column answer is no body.
#[test]
fn labels_read_refs_from_the_body_only() {
    let mut rows = drawn_rows();
    rows[0].cells.push(user_link("p-9", "Anna"));
    rows[2].cells[1].more.push(user_link("p-3", "p-3"));
    rows.push(table_row(Some(("user", "p-8")), "Bob"));
    let got = labels::refs(&users_table(rows));
    let expected = BTreeMap::from([
        ("guild".to_string(), vec!["g-7".to_string()]),
        (
            "user".to_string(),
            vec!["p-1".to_string(), "p-3".to_string(), "p-2".to_string()],
        ),
    ]);
    assert_eq!(got, expected);
    let one = labels::refs(&Primitive::Cell(user_link("p-9", "p-9")));
    assert_eq!(one, BTreeMap::from([("user".to_string(), vec!["p-9".to_string()])]));
    assert!(labels::refs(&Primitive::Cell(user_link("p-9", "Anna"))).is_empty());
    assert!(labels::refs(&Primitive::ColumnCells(BTreeMap::from([(
        "p-1".to_string(),
        user_link("p-1", "p-1")
    )])))
    .is_empty());
}

/// A body whose only linked cell draws a name, not the raw id, asks for no label.
#[tokio::test(start_paused = true)]
async fn a_cell_whose_text_is_not_the_raw_id_gets_no_label_call() {
    let owner = Chunked::serving(label_owner(user_label(Role::Viewer)), &[]);
    let engine = sourced(vec![owner.clone()]).await;
    let rows = vec![Row {
        cells: vec![user_link("p-1", "Anna")],
        ..table_row(Some(("user", "p-1")), "Anna")
    }];

    assert!(label_pass(&engine, Role::Viewer, &users_table(rows)).await.is_empty());
    assert!(owner.calls().is_empty(), "{:?}", owner.calls());
}

/// Two slots of one page each draw one user: a slot's label pass asks for the refs of its
/// own body only and draws the answered label. A failed label draws the plain id and adds no
/// banner or alert to the slot.
#[tokio::test(flavor = "multi_thread")]
async fn each_slot_labels_only_the_refs_its_own_body_draws() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-label-slot");
    let cookie = operator_cookie(&pool, &user).await;
    let slot = |id: &str| contribution(id, Point::Page("users".to_string()), Role::Viewer);
    let drawing = |id: &str| {
        users_table(vec![Row {
            cells: vec![user_link(id, id)],
            ..table_row(None, id)
        }])
    };
    let users = Recording::new(
        module("users", vec![slot("left"), slot("right")], Vec::new(), false),
        &[("left", answer(drawing("p-1"))), ("right", answer(drawing("p-2")))],
    );
    let handles = BTreeMap::from([
        ("p-1".to_string(), text("Anna#1")),
        ("p-2".to_string(), text("Bjorn#2")),
    ]);
    let owner = Recording::new(
        label_owner(user_label(Role::Viewer)),
        &[("handle", answer(Primitive::ColumnCells(handles)))],
    );
    let engine = Arc::new(sourced(vec![users.clone(), owner.clone()]).await);

    let (status, left) = portal_get(&engine, &st, &cookie, "/admin/_panel/users/left").await;
    assert_eq!(status, StatusCode::OK, "{left}");
    assert!(left.contains(">Anna#1</a>") && !left.contains("Bjorn#2"), "{left}");
    let (status, right) = portal_get(&engine, &st, &cookie, "/admin/_panel/users/right").await;
    assert_eq!(status, StatusCode::OK, "{right}");
    assert!(right.contains(">Bjorn#2</a>") && !right.contains("Anna#1"), "{right}");
    let asked: Vec<Vec<String>> = owner.calls().into_iter().map(|q| q.refs).collect();
    assert_eq!(asked, [["p-1"], ["p-2"]]);

    owner.answer("handle", Answer::Fail(opsapi::Error::unavailable("handles down")));
    let (status, failed) = portal_get(&engine, &st, &cookie, "/admin/_panel/users/left").await;
    assert_eq!(status, StatusCode::OK, "{failed}");
    assert_eq!(owner.calls().len(), 3, "the failed label was asked");
    assert!(
        failed.contains(">p-1</a>") && !failed.contains("Anna#1"),
        "the id is drawn: {failed}"
    );
    assert!(
        !failed.contains("banner") && !failed.contains("alert"),
        "a failed label adds no banner: {failed}"
    );

    cleanup_user(&pool, &user).await;
}

/// A slot gone stale on its cached copy still draws the labels of the refs that copy draws.
#[tokio::test(flavor = "multi_thread")]
async fn a_stale_slot_still_draws_its_labels() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-label-stale");
    let cookie = operator_cookie(&pool, &user).await;
    let page = ContributionDecl {
        cache_ttl_s: Some(3600),
        ..contribution("list", Point::Page("users".to_string()), Role::Viewer)
    };
    let table = users_table(vec![Row {
        cells: vec![user_link("p-1", "p-1")],
        ..table_row(None, "p-1")
    }]);
    let users = Recording::new(
        module("users", vec![page], Vec::new(), false),
        &[("list", answer(table))],
    );
    let handles = BTreeMap::from([("p-1".to_string(), text("Anna#1"))]);
    let owner = Recording::new(
        label_owner(user_label(Role::Viewer)),
        &[("handle", answer(Primitive::ColumnCells(handles)))],
    );
    let engine = Arc::new(sourced(vec![users.clone(), owner.clone()]).await);

    let (_, raw) = portal_get(&engine, &st, &cookie, USERS_PANEL).await;
    assert!(
        raw.contains(r#"data-state="ok""#) && raw.contains(">Anna#1</a>"),
        "{raw}"
    );

    users.answer("list", Answer::Fail(opsapi::Error::unavailable("user store down")));
    let (status, raw) = portal_get(&engine, &st, &cookie, USERS_PANEL).await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    assert!(raw.contains(r#"data-state="stale""#), "{raw}");
    assert!(raw.contains(">Anna#1</a>"), "the stale copy draws its label: {raw}");
    assert_eq!(owner.calls().len(), 2, "each response runs its own label pass");

    cleanup_user(&pool, &user).await;
}

/// `Point::EntityLabel` places nowhere: its own panel URL is refused as not found without
/// calling it, as a list column's is.
#[tokio::test(flavor = "multi_thread")]
async fn an_entity_labels_own_panel_url_is_not_found_and_never_called() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-label-404");
    let cookie = operator_cookie(&pool, &user).await;
    let owner = Recording::new(
        label_owner(user_label(Role::Viewer)),
        &[("handle", answer(Primitive::ColumnCells(BTreeMap::new())))],
    );
    let engine = Arc::new(sourced(vec![owner.clone()]).await);

    let (status, raw) = portal_get(&engine, &st, &cookie, "/admin/_panel/accounts/handle").await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{raw}");
    assert!(raw.contains("is an entity label; the refs it names draw it"), "{raw}");
    assert!(owner.calls().is_empty(), "the refused label is never called");

    cleanup_user(&pool, &user).await;
}

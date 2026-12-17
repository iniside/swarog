use super::super::*;
use super::support::*;

// ============================================================================
// Control-plane panels: the list-column fan-out through `GET /admin/_panel/..`,
// the write affordance and a ColumnCells answer in `panels::resolve`. Every
// module is its own source, routed by the production manifest refresh.
// ============================================================================

#[tokio::test(flavor = "multi_thread")]
async fn list_columns_fan_out_once_per_page_and_a_failing_column_marks_every_row() {
    assert_one_fan_out_with_guild_failing(
        Answer::Fail(opsapi::Error::unavailable("guild store down")),
        "a column answering an error",
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_list_column_answering_another_primitive_fails_like_an_error() {
    let cell = answer(Primitive::Cell(text("Night Owls")));
    assert_one_fan_out_with_guild_failing(cell, "a column answering a Cell").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_list_column_answering_not_found_fails_like_an_error() {
    let missing = Answer::Fail(opsapi::Error::not_found("no guild for these users"));
    assert_one_fan_out_with_guild_failing(missing, "a column answering NotFound").await;
}

/// Only an ok or readonly table fans out: the same page gone stale on its cached copy draws
/// its rows without a list column and calls none.
#[tokio::test(flavor = "multi_thread")]
async fn a_stale_table_draws_no_list_columns_and_calls_none() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-cols-stale");
    let cookie = operator_cookie(&pool, &user).await;
    let page = ContributionDecl {
        cache_ttl_s: Some(3600),
        ..contribution("list", Point::Page("users".to_string()), Role::Viewer)
    };
    let guild_ok = answer(Primitive::ColumnCells(BTreeMap::new()));
    let fleet = Fleet::serving(page, users_table(mixed_rows()), guild_ok, true, Vec::new()).await;

    let (_, raw) = fleet.get(&st, &cookie, USERS_PANEL).await;
    assert!(raw.contains(r#"data-state="ok""#), "{raw}");
    assert_eq!(
        table_grid(&raw).0,
        ["Name", "<span>Level</span>", "<span>Guild</span>", "Status"]
    );
    assert_eq!((fleet.levels.calls().len(), fleet.guilds.calls().len()), (1, 1));

    fleet
        .users
        .answer("list", Answer::Fail(opsapi::Error::unavailable("user store down")));
    let (status, raw) = fleet.get(&st, &cookie, USERS_PANEL).await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    assert!(raw.contains(r#"data-state="stale""#), "{raw}");
    assert_eq!(fleet.users.calls().len(), 2);
    let calls = (fleet.levels.calls().len(), fleet.guilds.calls().len());
    assert_eq!(calls, (1, 1), "a stale table calls no list column");
    let (heads, rows) = table_grid(&raw);
    assert_eq!(heads, ["Name", "Status"], "a stale table draws no list column");
    assert_eq!(rows.len(), 4, "the cached rows are drawn");

    cleanup_user(&pool, &user).await;
}

/// A readonly table page fans out too; an empty table and a table with no row of the
/// columns' kind make no column call.
#[tokio::test(flavor = "multi_thread")]
async fn list_columns_fan_out_on_a_readonly_page_and_not_without_refs() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-cols-ro");
    let cookie = operator_cookie(&pool, &user).await;
    let guild_ok = || answer(Primitive::ColumnCells(BTreeMap::new()));

    let ban = action_decl("ban", ActionPoint::TableRow("list".to_string()), true);
    let readonly = Fleet::new(users_table(mixed_rows()), guild_ok(), false, vec![ban]).await;
    let (_, raw) = readonly.get(&st, &cookie, USERS_PANEL).await;
    assert!(raw.contains(r#"data-state="readonly""#), "{raw}");
    assert_eq!(
        readonly.levels.calls().len(),
        1,
        "a readonly table still draws its list columns"
    );
    assert_eq!(readonly.guilds.calls().len(), 1);
    assert_eq!(
        table_grid(&raw).0,
        ["Name", "<span>Level</span>", "<span>Guild</span>", "Status"]
    );

    let empty = Fleet::new(users_table(Vec::new()), guild_ok(), true, Vec::new()).await;
    let (_, raw) = empty.get(&st, &cookie, USERS_PANEL).await;
    assert!(raw.contains(r#"data-state="empty""#), "{raw}");
    assert!(
        empty.levels.calls().is_empty() && empty.guilds.calls().is_empty(),
        "an empty table calls no column"
    );

    let no_users = vec![
        table_row(Some(("guild", "g-7")), "Night Owls"),
        table_row(None, "system"),
    ];
    let unrelated = Fleet::new(users_table(no_users), guild_ok(), true, Vec::new()).await;
    let (_, raw) = unrelated.get(&st, &cookie, USERS_PANEL).await;
    assert!(raw.contains(r#"data-state="ok""#), "{raw}");
    assert!(
        unrelated.levels.calls().is_empty() && unrelated.guilds.calls().is_empty(),
        "no user row, no call"
    );
    assert!(
        unrelated.members.calls().is_empty(),
        "a guild row does not call the guild column of a user table"
    );

    cleanup_user(&pool, &user).await;
}

/// A declared list column's own panel URL is refused for an operator its role admits,
/// without calling it; an undeclared id is refused too.
#[tokio::test(flavor = "multi_thread")]
async fn a_list_columns_own_panel_url_is_not_found_and_never_called() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-cols-404");
    let cookie = operator_cookie(&pool, &user).await;
    let guild_ok = answer(Primitive::ColumnCells(BTreeMap::new()));
    let fleet = Fleet::new(users_table(mixed_rows()), guild_ok, true, Vec::new()).await;

    let (status, raw) = fleet.get(&st, &cookie, "/admin/_panel/levels/level").await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{raw}");
    assert!(raw.contains("is a list column; its table draws it"), "{raw}");
    assert!(fleet.levels.calls().is_empty(), "the refused column is never called");

    let (status, raw) = fleet.get(&st, &cookie, "/admin/_panel/levels/nope").await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{raw}");
    assert!(fleet.levels.calls().is_empty());

    cleanup_user(&pool, &user).await;
}

/// `PanelQuery`'s JSON form keeps `refs`, in order.
#[test]
fn panel_query_json_keeps_refs() {
    let query = PanelQuery {
        module: "levels".to_string(),
        contribution: "level".to_string(),
        entity: None,
        search: None,
        cursor: None,
        before: None,
        queue_state: None,
        range: None,
        params: BTreeMap::new(),
        refs: vec!["p-2".to_string(), "p-1".to_string()],
    };
    let back: PanelQuery = serde_json::from_str(&serde_json::to_string(&query).unwrap()).unwrap();
    assert_eq!(back, query);
    assert_eq!(back.refs, ["p-2", "p-1"]);
}

/// A column that never answers fails at its own deadline; the column beside it keeps its
/// cells.
#[tokio::test(start_paused = true)]
async fn a_hung_list_column_fails_at_its_deadline_beside_one_that_answers() {
    let cells = BTreeMap::from([("p-1".to_string(), text("Night Owls"))]);
    let guilds = Recording::new(
        module(
            "guilds",
            vec![list_column("guild", "user", "Guild", Role::Viewer, 1)],
            Vec::new(),
            false,
        ),
        &[("guild", answer(Primitive::ColumnCells(cells.clone())))],
    );
    let engine = sourced(vec![hung_column("levels", 0), guilds.clone()]).await;

    let (fanned, elapsed) = fan_out_guarded(&engine).await;
    assert_eq!(fanned.len(), 2);
    assert_eq!(fanned[0].module, "levels");
    match &fanned[0].outcome {
        ColumnOutcome::Failed(why) => assert_eq!(why, "deadline of 50ms elapsed"),
        other => panic!("the hung column must fail: {other:?}"),
    }
    assert_eq!(fanned[1].module, "guilds");
    match &fanned[1].outcome {
        ColumnOutcome::Cells(got) => assert_eq!(got, &cells),
        other => panic!("the answering column keeps its cells: {other:?}"),
    }
    assert_eq!(guilds.calls().len(), 1);
    assert!(elapsed >= Duration::from_millis(50), "{elapsed:?}");
}

/// Two hung columns wait out their deadlines together, not one after the other.
#[tokio::test(start_paused = true)]
async fn hung_list_columns_wait_out_their_deadlines_concurrently() {
    let engine = sourced(vec![hung_column("levels", 0), hung_column("ranks", 1)]).await;

    let (fanned, elapsed) = fan_out_guarded(&engine).await;
    assert_eq!(fanned.len(), 2);
    for column in &fanned {
        let failed = matches!(&column.outcome, ColumnOutcome::Failed(why) if why == "deadline of 50ms elapsed");
        assert!(failed, "{column:?}");
    }
    assert!(elapsed >= Duration::from_millis(50), "{elapsed:?}");
    assert!(
        elapsed < Duration::from_millis(100),
        "two 50 ms deadlines in sequence take 100 ms: {elapsed:?}"
    );
}

/// A table's refs of one kind are distinct, in first-row order, and of that kind only.
#[test]
fn list_column_refs_are_distinct_per_kind() {
    let rows = vec![
        table_row(Some(("user", "p-2")), "Ann"),
        table_row(Some(("character", "c-1")), "Mage"),
        table_row(Some(("user", "p-1")), "Bo"),
        table_row(None, "nobody"),
        table_row(Some(("user", "p-2")), "Ann again"),
        table_row(Some(("character", "c-1")), "Mage again"),
    ];
    let Primitive::DataTable(table) = users_table(rows) else {
        unreachable!()
    };
    assert_eq!(columns::refs(&table, "user"), ["p-2", "p-1"]);
    assert_eq!(columns::refs(&table, "character"), ["c-1"]);
    assert!(columns::refs(&table, "guild").is_empty());
}

/// More distinct refs than `MAX_PANEL_REFS` go out as chunks of at most the cap, every one
/// of which runs, and together they fill every cell of the column.
#[tokio::test(start_paused = true)]
async fn refs_over_the_cap_split_into_chunks_that_all_fill_the_column() {
    let chunked = Chunked::new(&[]);
    let engine = sourced(vec![chunked.clone()]).await;
    let ids = user_ids(2 * controlplane::MAX_PANEL_REFS + 1);

    let (fanned, _) = fan_out_refs(&engine, ids.clone()).await;
    let calls = chunked.calls();
    let sizes: Vec<usize> = calls.iter().map(Vec::len).collect();
    assert_eq!(sizes, [controlplane::MAX_PANEL_REFS, controlplane::MAX_PANEL_REFS, 1]);
    assert_eq!(calls.concat(), ids);
    assert_eq!(fanned.len(), 1);
    match &fanned[0].outcome {
        ColumnOutcome::Cells(cells) => {
            assert_eq!(cells.len(), ids.len());
            assert!(ids.iter().all(|id| cells.get(id) == Some(&text(id))));
        }
        other => panic!("every chunk answered, so every cell is filled: {other:?}"),
    }
}

/// The chunks of one column all start at the fan-out start and run under the column's one
/// deadline: three chunks each answering at 0.6x of it fill the column before 1.0x has
/// elapsed, which a sequential run (1.8x) or two at a time (1.2x) cannot.
#[tokio::test(start_paused = true)]
async fn the_chunks_of_one_column_run_concurrently_under_its_one_deadline() {
    let ids = user_ids(2 * controlplane::MAX_PANEL_REFS + 1);
    let late = CHUNKED_DEADLINE * 6 / 10;
    let plan: Vec<_> = ids
        .iter()
        .step_by(controlplane::MAX_PANEL_REFS)
        .map(|id| (id.as_str(), late, ChunkAnswer::Cells))
        .collect();
    assert_eq!(plan.len(), 3);
    let chunked = Chunked::new(&plan);
    let engine = sourced(vec![chunked.clone()]).await;

    let start = tokio::time::Instant::now();
    let (fanned, elapsed) = fan_out_refs(&engine, ids.clone()).await;
    let starts = chunked.starts();
    assert_eq!(starts.len(), 3);
    assert!(
        starts.iter().all(|s| *s == start),
        "every chunk starts at the fan-out start: {starts:?} vs {start:?}"
    );
    match &fanned[0].outcome {
        ColumnOutcome::Cells(cells) => assert_eq!(cells.len(), ids.len()),
        other => panic!("every chunk answered within the deadline: {other:?}"),
    }
    assert!(elapsed >= late, "{elapsed:?}");
    assert!(
        elapsed < CHUNKED_DEADLINE,
        "chunks not all at once take 1.2x the deadline or more: {elapsed:?}"
    );
}

/// One chunk answering at 1.1x of the column's deadline fails the whole column at the
/// deadline.
#[tokio::test(start_paused = true)]
async fn a_chunk_past_the_column_deadline_fails_the_column() {
    let ids = user_ids(2 * controlplane::MAX_PANEL_REFS);
    let second = ids[controlplane::MAX_PANEL_REFS].as_str();
    let plan = [(second, CHUNKED_DEADLINE * 11 / 10, ChunkAnswer::Cells)];
    let engine = sourced(vec![Chunked::new(&plan)]).await;

    let (fanned, elapsed) = fan_out_refs(&engine, ids).await;
    match &fanned[0].outcome {
        ColumnOutcome::Failed(why) => assert_eq!(why, "deadline of 100ms elapsed"),
        other => panic!("a late chunk fails the column: {other:?}"),
    }
    assert!(elapsed >= CHUNKED_DEADLINE, "{elapsed:?}");
    assert!(
        elapsed < CHUNKED_DEADLINE * 11 / 10,
        "the column fails at its deadline: {elapsed:?}"
    );
}

/// A chunk that errors, or answers a primitive other than `ColumnCells`, fails the whole
/// column, though the other chunk filled its cells.
#[tokio::test(start_paused = true)]
async fn one_failing_chunk_fails_the_whole_column() {
    let ids = user_ids(controlplane::MAX_PANEL_REFS + 1);
    let last = ids[controlplane::MAX_PANEL_REFS].as_str();
    let cases = [
        (ChunkAnswer::Fail, format!("chunk at {last} failed")),
        (
            ChunkAnswer::Wrong,
            "answered a primitive other than ColumnCells".to_string(),
        ),
    ];
    for (answer, expected) in cases {
        let chunked = Chunked::new(&[(last, Duration::ZERO, answer)]);
        let engine = sourced(vec![chunked.clone()]).await;

        let (fanned, _) = fan_out_refs(&engine, ids.clone()).await;
        match &fanned[0].outcome {
            ColumnOutcome::Failed(why) => assert_eq!(why, &expected),
            other => panic!("no partial column: {other:?}"),
        }
        assert_eq!(chunked.calls().len(), 2);
    }
}

/// The monolith face refuses `refs` over `MAX_PANEL_REFS` as invalid before the provider
/// runs, and passes a request at the cap through.
#[tokio::test]
async fn the_local_face_refuses_refs_over_the_cap_before_the_provider_runs() {
    use controlplane::ControlPlane as _;
    let rec = Recording::new(
        module(
            "levels",
            vec![list_column("level", "user", "Level", Role::Viewer, 0)],
            Vec::new(),
            false,
        ),
        &[("level", answer(Primitive::ColumnCells(BTreeMap::new())))],
    );
    let provider: Arc<dyn controlplane::Provider> = rec.clone();
    let face = controlplane::LocalFace::new(vec![provider]);
    let query = |count| PanelQuery {
        module: "levels".to_string(),
        contribution: "level".to_string(),
        entity: None,
        search: None,
        cursor: None,
        before: None,
        queue_state: None,
        range: None,
        params: BTreeMap::new(),
        refs: user_ids(count),
    };

    let refused = face
        .panel(query(controlplane::MAX_PANEL_REFS + 1))
        .await
        .expect_err("over the cap");
    assert_eq!(refused.status, opsapi::Status::Invalid);
    assert!(rec.calls().is_empty(), "the provider never ran");

    face.panel(query(controlplane::MAX_PANEL_REFS))
        .await
        .expect("at the cap");
    assert_eq!(rec.calls().len(), 1);
}

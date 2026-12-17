//! The admin provider: its manifest, the Repositories page's tiles, table and counter read from
//! lorehub's tables, the New repository action against the fake loreserver, and the Server instance
//! page's three panels.

use super::bridge_config::{bridge_vars, config_of};
use super::fake_lore::FakeLore;
use super::lore_client::{health_target, http_listener};
use super::token_cache::{token, Mint};
use super::*;
use crate::admin::{
    access_body, access_cursor_of, access_item, chosen_role, offered, parse_access_cursor, parse_access_item,
    role_label, AccessDeps, AccessRow, ACCESS_ADD, ACCESS_CHANGE, ACCESS_CHANGED, ACCESS_DEADLINE_MS, ACCESS_REMOVE,
    ALREADY_HAS_ACCESS, CLIENT_KIND, FIELD_ROLE, FIELD_USER, NOT_A_ROLE, NO_ACCESS, REPO_ACCESS, TAB_ACCESS,
    UNKNOWN_USER_NAME, USER_KIND,
};
use crate::admin::{
    branch_cursor_of, branches_body, clone_fact, create_form, cursor_of, manifest, parse_branch_cursor, parse_cursor,
    repo_ref, repos_body, tiles_body, LorehubAdmin, BILLING, EVENTS, FIELD_BRANCH, FIELD_DEFAULT_BRANCH,
    FIELD_DESCRIPTION, FIELD_NAME, FIELD_PROTECTED, KIND, LOCKS, NAME_TAKEN, NO_SUCH_BRANCH, PAGE_SIZE, PARAM_BRANCH,
    PARAM_LOCKS, REPOS, REPOS_COUNT, REPOS_CREATE, REPOS_LIST, REPOS_TILES, REPO_BRANCHES, REPO_BRANCHES_COUNT,
    REPO_FACT_CLONE, REPO_FACT_ID, REPO_FACT_LAST_PUSH, REPO_FACT_REGISTERED, REPO_FACT_REGISTERED_BY, REPO_HEADER,
    REPO_LABEL, REPO_PROTECTION, REPO_PROTECTION_SAVE, REQUIRED, SECTION, SERVER, SEVERAL_BRANCHES, TAB_BRANCHES,
    WITHOUT_LOCKS, WITH_LOCKS,
};
use crate::admin::{
    bulk_unlock_outcome, unlock_within, UnlockResult, ALL_RELEASED, UNLOCK_BUDGET, UNLOCK_CONCURRENCY, UNLOCK_NOTE,
};
use crate::admin::{
    counts_body, event_cursor_of, events_body, events_link, parse_event_cursor, EVENT_ALL, EVENT_COUNTS, EVENT_META,
    EVENT_PAGE_SIZE, EVENT_PLANE, EVENT_TIMELINE, EVENT_TYPES, MAX_EVENT_CURSOR_MICROS, NO_EVENTS_MATCH, PARAM_TYPE,
    REPO_EVENTS, TAB_EVENTS,
};
use crate::admin::{
    health_body, status_body, streams_body, Probe, StreamRow, NOT_LEADER, NO_HEALTH_URL, NO_STREAMS,
    SERVER_DEADLINE_MS, SERVER_HEALTH, SERVER_INFO_BOUND, SERVER_STATUS, SERVER_STREAMS, STREAMS_FOOT, STREAMS_META,
};
use crate::admin::{
    lock_cursor_of, lock_item, locks_body, parse_lock_cursor, parse_lock_item, ALREADY_RELEASED, FORCE_UNLOCK,
    LOCKS_LIST, OLDER_THAN_14_D, PARAM_REPO, PARAM_STALE, REPO_FORCE_UNLOCK, REPO_LOCKS, REPO_LOCKS_COUNT, TAB_LOCKS,
};
use crate::admin::{
    user_repo_item, ALREADY_ON_REPOSITORY, FIELD_REPOSITORY, NOT_A_REPOSITORY, TAB_REPOSITORIES, UNKNOWN_REPOSITORY,
    USER_REPOS, USER_REPOS_COUNT, USER_REPO_ADD, USER_REPO_CHANGE, USER_REPO_REMOVE,
};
use crate::admin::{
    CAN_CREATE, FIELD_CAN_CREATE, GLOBAL_ROLE_CHANGED, GLOBAL_ROLE_MANAGED, HIDDEN_SHOWN, USER_REPO_CREATOR,
    USER_REPO_CREATOR_SET,
};
use crate::admin::{
    PUBLIC_CLIENT_MISSING, PUBLIC_NOT_CONFIGURED, PUBLIC_ROLE_MISSING, REPO_VISIBILITY, VISIBILITY_CHANGED,
    VISIBILITY_HELP, VISIBILITY_MANAGED, VISIBILITY_PRIVATE, VISIBILITY_PUBLIC,
};
use crate::admin_reads::{
    self, After, BranchAfter, BranchQuery, BranchRow, LockFilter, LockRow, RepoQuery, RepoRow, Tiles,
};
use crate::admin_reads::{EventCounts, EventKind, EventRow};
use crate::bridge::{Bridge, HealthTarget, HTTP_URL_VAR};
use crate::catalog::PRESET_ROLES;
use crate::client::HEALTH_DEADLINE;
use crate::client::NO_LORESERVER;
use crate::leader::Health;
use crate::streams::Activity;
use authzapi::RoleInfo;
use controlplane::{
    form_spec_errors, ActionPoint, Cell, CellKind, ConfirmTone, Emphasis, EntityRef, FieldKind, FilterKind, InvokeCall,
    InvokeOutcome, Layout, Link, PanelBody, PanelQuery, Point, PrepareCall, Primitive, Provider, ReasonReq, Role,
    SearchQuery, SortDir, Then, Timeline, TimelineEntry, Tone, EVENT_LOG_PAGE, EVENT_LOG_PAGE_MODULE, PROVIDER_SLOT,
};
use controlplane::{ServiceState, ServiceStatus, MAX_SELECTED};
use lore_wire::urc::rpc::{HostInfo, ServerInfoResponse};
use std::collections::BTreeMap;

/// The one provider `init` contributed.
pub(super) fn provider(ctx: &Context) -> Arc<dyn Provider> {
    let mut providers = ctx.contributions(PROVIDER_SLOT);
    assert_eq!(providers.len(), 1, "lorehub contributes one provider");
    providers.remove(0)
}

/// The Access tab's handles for a test that never opens the tab.
fn unused_access() -> AccessDeps {
    AccessDeps {
        query: Arc::new(Unused),
        write: Arc::new(Unused),
        users: Arc::new(Unused),
        clients: Arc::new(Unused),
    }
}

fn call(action: &str, input: &[(&str, &str)]) -> InvokeCall {
    InvokeCall {
        module: "lorehub".into(),
        action: action.into(),
        entity: None,
        input: input.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
        expected_revision: None,
        reason: None,
        operator: "op".into(),
        item: None,
        items: Vec::new(),
        request_id: None,
    }
}

fn panel_query(contribution: &str) -> PanelQuery {
    PanelQuery {
        module: "lorehub".into(),
        contribution: contribution.into(),
        entity: None,
        search: None,
        cursor: None,
        before: None,
        queue_state: None,
        range: None,
        params: Default::default(),
        refs: Vec::new(),
    }
}

#[test]
fn manifest_lists_the_five_lore_pages() {
    let m = manifest();
    assert_eq!(m.module, "lorehub");
    assert!(m.writes, "force unlock, protect and create are writes");
    assert_eq!(m.sections.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), [SECTION]);
    let pages: Vec<&str> = m.pages.iter().map(|p| p.id.as_str()).collect();
    assert_eq!(pages, [REPOS, LOCKS, SERVER, EVENTS, BILLING]);
    for entry in &m.entries {
        assert_eq!(entry.section, SECTION, "{} sits in the Lore section", entry.id);
        assert!(
            pages.contains(&entry.page.as_str()),
            "{} opens a declared page",
            entry.id
        );
    }
    assert_eq!(m.entries.len(), pages.len(), "one nav entry per page");
    for page in &m.pages {
        for id in page.layout.ids().into_iter().chain(&page.tiles) {
            let decl = m
                .contributions
                .iter()
                .find(|c| &c.id == id)
                .unwrap_or_else(|| panic!("{id} is declared"));
            assert_eq!(decl.point, Point::Page(page.id.clone()), "{id} sits on {}", page.id);
        }
    }
}

#[test]
fn the_repositories_page_declares_its_tiles_table_counter_and_create_form() {
    let m = manifest();
    let page = m.pages.iter().find(|p| p.id == REPOS).unwrap();
    assert_eq!(page.title, "Repositories");
    assert_eq!(page.subtitle, "Hosted Lore");
    assert_eq!(page.tiles, [REPOS_TILES]);
    assert_eq!(page.layout.ids(), [REPOS_LIST]);
    assert_eq!(page.head_actions, [REPOS_CREATE]);
    assert_eq!(page.params, [PARAM_LOCKS]);
    let list = m.contributions.iter().find(|c| c.id == REPOS_LIST).unwrap();
    assert_eq!(list.title, "", "the table draws no panel head");
    let entry = m.entries.iter().find(|e| e.id == REPOS).unwrap();
    assert_eq!(entry.counter.as_deref(), Some(REPOS_COUNT));
    let counter = m.contributions.iter().find(|c| c.id == REPOS_COUNT).unwrap();
    assert_eq!((&counter.point, counter.min_role), (&Point::NavCounter, Role::Viewer));
    for c in &m.contributions {
        assert_eq!(c.min_role, Role::Viewer, "{} is read by a viewer", c.id);
    }

    assert_eq!(
        m.actions.len(),
        19,
        "thirteen writes, the five timeline type links and the event-plane link"
    );
    let create = &m.actions[0];
    assert_eq!(create.id, REPOS_CREATE);
    assert_eq!(create.point, ActionPoint::PageHead(REPOS.into()));
    assert_eq!(
        (create.label.as_str(), create.icon.as_str()),
        ("New repository", "plus")
    );
    assert_eq!(create.emphasis, Emphasis::Primary);
    assert_eq!(create.min_role, Role::Operator, "a viewer sees it disabled");
    assert!(create.implemented && !create.prepare && !create.danger);
    assert_eq!(create.then, Then::Form(create_form()));
    assert_eq!(m.write_refusal(REPOS_CREATE), None);

    let kinds: Vec<_> = m
        .entity_kinds
        .iter()
        .map(|k| (k.kind.as_str(), k.label.as_str(), k.icon.as_str()))
        .collect();
    assert_eq!(kinds, [(KIND, "Repository", "repo")]);
    let search: Vec<_> = m
        .search
        .iter()
        .map(|s| (s.kind.as_str(), s.label.as_str(), s.icon.as_str()))
        .collect();
    assert_eq!(search, [(KIND, "Lore repositories", "repo")]);
    let save = &m.actions[1];
    assert_eq!(save.id, REPO_PROTECTION_SAVE);
    assert_eq!(save.point, ActionPoint::PanelForm(REPO_PROTECTION.into()));
    assert_eq!(
        (save.label.as_str(), save.emphasis, save.min_role),
        ("Save", Emphasis::Default, Role::Operator)
    );
    assert_eq!(save.then, Then::Invoke);
    assert_eq!(m.write_refusal(REPO_PROTECTION_SAVE), None);

    let locks = m.pages.iter().find(|p| p.id == LOCKS).unwrap();
    assert_eq!(locks.subtitle, "Every exclusive file lock across all repositories.");
    assert_eq!(locks.layout.ids(), [LOCKS_LIST]);
    assert_eq!(locks.params, [PARAM_REPO, PARAM_STALE]);
    assert_eq!(
        m.contributions.iter().find(|c| c.id == LOCKS_LIST).unwrap().title,
        "",
        "no panel head"
    );
    let tab = m.contributions.iter().find(|c| c.id == REPO_LOCKS).unwrap();
    let Point::EntityTab {
        kind,
        tab: id,
        tab_label,
        params,
        ..
    } = &tab.point
    else {
        panic!("{:?}", tab.point)
    };
    assert_eq!(
        (kind.as_str(), id.as_str(), tab_label.as_str(), params),
        (KIND, TAB_LOCKS, "Locks", &vec![PARAM_STALE.to_string()])
    );
    let count = m.contributions.iter().find(|c| c.id == REPO_LOCKS_COUNT).unwrap();
    assert_eq!(
        count.point,
        Point::EntityTabCount {
            kind: KIND.into(),
            tab: TAB_LOCKS.into()
        }
    );
    let lock_actions = [
        (FORCE_UNLOCK, ActionPoint::TableRow(LOCKS_LIST.into())),
        (REPO_FORCE_UNLOCK, ActionPoint::TableRow(REPO_LOCKS.into())),
    ];
    for (decl, (id, point)) in m.actions[2..].iter().zip(lock_actions) {
        assert_eq!((decl.id.as_str(), &decl.point), (id, &point));
        assert!(decl.danger && decl.prepare && decl.implemented && decl.multi, "{id}");
        assert_eq!(controlplane::multi_decl_error(decl), None, "{id}");
        assert_eq!(
            (decl.min_role, decl.emphasis, decl.icon.as_str()),
            (Role::Operator, Emphasis::Ghost, "unlock"),
            "{id}"
        );
        let Then::Confirm(spec) = &decl.then else {
            panic!("{id}: {:?}", decl.then)
        };
        assert_eq!(
            (spec.tone, spec.reason),
            (ConfirmTone::Danger, ReasonReq::Optional),
            "{id}"
        );
        assert_eq!(m.write_refusal(id), None, "{id}");
    }

    let form = create_form();
    assert!(form_spec_errors(&form).is_empty(), "{:?}", form_spec_errors(&form));
    assert_eq!(form.title.as_deref(), Some("New repository"));
    assert_eq!(form.submit_label, "Create");
    assert_eq!(form.reason, controlplane::ReasonReq::None);
    let fields: Vec<_> = form
        .fields
        .iter()
        .map(|f| (f.key.as_str(), f.kind.clone(), f.required, f.mono, f.default.as_deref()))
        .collect();
    assert_eq!(
        fields,
        [
            (FIELD_NAME, FieldKind::String, true, true, None),
            (FIELD_DESCRIPTION, FieldKind::Text, false, false, None),
            (FIELD_DEFAULT_BRANCH, FieldKind::String, true, false, Some("main")),
        ]
    );
}

#[tokio::test]
async fn without_a_bridge_the_provider_builds_and_a_loreserver_write_is_unavailable() {
    let (ctx, _module) = try_wired(Arc::new(Silent), env(&[])).unwrap();
    let provider = provider(&ctx);
    assert_eq!(provider.manifest(), manifest());
    let locks = [FORCE_UNLOCK, REPO_FORCE_UNLOCK];
    for action in locks.into_iter().chain([REPOS_CREATE, REPO_PROTECTION_SAVE]) {
        let e = provider
            .invoke(call(action, &[(FIELD_NAME, "games/new")]))
            .await
            .expect_err("no loreserver to call");
        assert_eq!(e.status, Status::Unavailable, "{action}: {e:?}");
        assert!(e.msg.contains(NO_LORESERVER), "{action}: {e:?}");
    }
    for action in locks {
        let e = provider
            .prepare(prep(action, None, Some("x")))
            .await
            .expect_err("no loreserver to call");
        assert_eq!(
            (e.status, e.msg.contains(NO_LORESERVER)),
            (Status::Unavailable, true),
            "{action}: {e:?}"
        );
    }
}

/// A provider whose bridge points at `fake`, its token minted as `t1`; its pool is never used.
async fn provider_on(fake: &FakeLore) -> LorehubAdmin {
    provider_over(fake, lazy_pool()).await
}

/// `provider_on` reading lorehub's tables through `pool`.
async fn provider_over(fake: &FakeLore, pool: PgPool) -> LorehubAdmin {
    let addr = fake.serve(None).await;
    let config = config_of(&bridge_vars(&format!("http://{addr}"))).unwrap().unwrap();
    let bridge = Bridge::new(config, Mint::answering(vec![token("t1"), token("t2")]));
    LorehubAdmin::new(pool, unused_access(), Some(Arc::new(bridge)), None, None)
}

#[tokio::test]
async fn new_repository_creates_on_loreserver_under_fresh_ids() {
    let fake = FakeLore::default();
    let admin = provider_on(&fake).await;
    let input = [
        (FIELD_NAME, " games/new "),
        (FIELD_DESCRIPTION, "the game"),
        (FIELD_DEFAULT_BRANCH, "main"),
    ];
    let answer = admin.invoke(call(REPOS_CREATE, &input)).await.unwrap();
    let again = admin
        .invoke(call(
            REPOS_CREATE,
            &[(FIELD_NAME, "games/other"), (FIELD_DEFAULT_BRANCH, "trunk")],
        ))
        .await
        .unwrap();
    let state = fake.state.lock().unwrap();
    assert_eq!(state.created.len(), 2);
    let created = &state.created[0];
    assert_eq!(created.name, "games/new", "the name is trimmed");
    assert_eq!(created.description, "the game");
    assert_eq!(created.default_branch_name, "main");
    assert_eq!(created.creator, None);
    assert_eq!((created.id.len(), created.default_branch_id.len()), (16, 16));
    assert_ne!(created.id, created.default_branch_id);
    assert_ne!(created.id, state.created[1].id, "each create has its own id");
    assert_eq!(state.created[1].description, "");
    assert_eq!(state.created[1].default_branch_name, "trunk");
    let InvokeOutcome::Ok { message, .. } = answer else {
        panic!("{answer:?}")
    };
    assert!(
        message.contains(&to_hex(&created.id)),
        "the message names the id in full: {message}"
    );
    assert!(message.contains("once the bridge registers it"), "{message}");
    assert!(matches!(again, InvokeOutcome::Ok { .. }), "{again:?}");
}

#[tokio::test]
async fn new_repository_answers_field_errors_and_names_the_missing_role() {
    let fake = FakeLore::default();
    fake.state.lock().unwrap().taken = vec!["games/taken".into()];
    let admin = provider_on(&fake).await;

    let blank = admin
        .invoke(call(REPOS_CREATE, &[(FIELD_NAME, "  "), (FIELD_DEFAULT_BRANCH, "")]))
        .await
        .unwrap();
    let want = [(FIELD_NAME, REQUIRED), (FIELD_DEFAULT_BRANCH, REQUIRED)];
    assert_eq!(
        blank,
        InvokeOutcome::FieldErrors(want.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect())
    );
    assert!(fake.seen().is_empty(), "an invalid form calls nothing");

    let taken = admin
        .invoke(call(
            REPOS_CREATE,
            &[(FIELD_NAME, "games/taken"), (FIELD_DEFAULT_BRANCH, "main")],
        ))
        .await;
    let errors = [(FIELD_NAME.to_string(), NAME_TAKEN.to_string())].into();
    assert_eq!(
        taken.unwrap(),
        InvokeOutcome::FieldErrors(errors),
        "ALREADY_EXISTS is an error on the name"
    );

    fake.state.lock().unwrap().deny_create = true;
    let e = admin
        .invoke(call(
            REPOS_CREATE,
            &[(FIELD_NAME, "games/new"), (FIELD_DEFAULT_BRANCH, "main")],
        ))
        .await
        .expect_err("PERMISSION_DENIED");
    assert_eq!(e.status, Status::Unavailable, "{e:?}");
    assert!(
        e.msg.contains("create-repo") && e.msg.contains("lore-bridge"),
        "names the role and the client: {e:?}"
    );
    assert!(fake.state.lock().unwrap().created.is_empty());
}

#[tokio::test]
async fn new_repository_with_a_refused_token_answers_the_setup_error() {
    let fake = FakeLore::default();
    fake.state.lock().unwrap().accept = Some("never".into());
    let admin = provider_on(&fake).await;
    let e = admin
        .invoke(call(
            REPOS_CREATE,
            &[(FIELD_NAME, "games/new"), (FIELD_DEFAULT_BRANCH, "main")],
        ))
        .await
        .expect_err("loreserver refuses both tokens");
    assert_eq!(e.status, Status::Unavailable, "{e:?}");
    assert!(e.msg.starts_with("lorehub: RepositoryCreate: Unauthenticated"), "{e:?}");
    assert!(fake.state.lock().unwrap().created.is_empty());
}

fn repo_row(id: u8, last_push_us: Option<i64>, name: &str) -> RepoRow {
    RepoRow {
        id: [id; 16],
        name: name.into(),
        last_push_us,
        last_push_ago_s: last_push_us.map(|_| 7_200),
        pusher: None,
        branches: 0,
        locks: 0,
        stale_locks: 0,
    }
}

#[test]
fn a_cursor_round_trips_and_a_hand_edited_one_is_invalid() {
    for row in [
        repo_row(0xab, Some(1_700_000_000_000_000), "games.v2/main"),
        repo_row(1, None, "a.b"),
    ] {
        let after = parse_cursor(&cursor_of(&row)).unwrap();
        assert_eq!(
            after,
            After {
                last_push_us: row.last_push_us,
                name: row.name.clone(),
                id: row.id
            }
        );
    }
    let id = "ab".repeat(16);
    let nul = format!("-.{id}.a\0b");
    let tab = format!("-.{id}.a\tb");
    for raw in [
        "",
        "-",
        &format!("x.{id}.n"),
        &format!("-.{id}"),
        "-.abc.n",
        &format!("1e3.{id}.n"),
        &format!(".{id}.n"),
        &nul,
        &tab,
    ] {
        let e = parse_cursor(raw).expect_err(raw);
        assert_eq!(e.status, Status::Invalid, "{raw:?}");
    }
}

fn table(body: &PanelBody) -> &controlplane::DataTable {
    match &body.primitive {
        Primitive::DataTable(t) => t,
        other => panic!("a DataTable, got {other:?}"),
    }
}

#[test]
fn the_table_sorts_by_last_push_and_draws_pusher_stale_locks_and_dashes() {
    let pushed = RepoRow {
        pusher: Some("user-1".into()),
        branches: 2,
        locks: 3,
        stale_locks: 1,
        ..repo_row(1, Some(10), "alpha")
    };
    let anonymous = repo_row(2, Some(5), "beta");
    let never = repo_row(3, None, "gamma");
    let (pushed_id, anonymous_id) = (pushed.id, anonymous.id);
    // The anonymous client's grants: viewer on alpha, developer on beta, none on gamma.
    let held = BTreeMap::from([
        (to_hex(&pushed_id), "public-viewer".to_string()),
        (to_hex(&anonymous_id), "developer".to_string()),
    ]);
    let body = repos_body(vec![pushed, anonymous, never], Some(3), &held);
    let t = table(&body);
    let sorted: Vec<_> = t
        .columns
        .iter()
        .filter(|c| c.sorted.is_some())
        .map(|c| (c.key.as_str(), c.sorted))
        .collect();
    assert_eq!(
        sorted,
        [("last_push", Some(SortDir::Desc))],
        "the arrow sits on Last push only"
    );
    let labels: Vec<_> = t.columns.iter().map(|c| c.label.as_str()).collect();
    assert_eq!(
        labels,
        [
            "Repository",
            "Visibility",
            "Default branch",
            "Last push",
            "Branches",
            "Protected",
            "Locks"
        ]
    );
    assert_eq!(t.search_placeholder.as_deref(), Some("Repository name"));
    assert_eq!(t.filters.len(), 1);
    assert_eq!(t.filters[0].key, PARAM_LOCKS);
    assert_eq!(
        t.filters[0].kind,
        controlplane::FilterKind::Select(vec![WITH_LOCKS.into(), WITHOUT_LOCKS.into()])
    );
    assert_eq!(t.item_noun, Some(controlplane::Noun::new("repository", "repositories")));
    assert_eq!(t.page.total, Some(3));
    assert_eq!(t.page.next_cursor, None);
    assert!(t.rows.iter().all(|r| r.actions.is_empty()), "no row menu");

    let opened = crate::admin::repo_ref(&pushed_id);
    assert_eq!(t.rows[0].entity.as_ref(), Some(&opened), "a row opens its repository");
    let row = &t.rows[0].cells;
    assert_eq!((row[0].kind, row[0].value.as_str()), (CellKind::Text, "alpha"));
    assert_eq!(
        row[0].link,
        Some(Link::Entity(opened)),
        "the name links to the repository"
    );
    assert_eq!(
        (row[1].kind, row[1].value.as_str(), row[1].tone),
        (CellKind::Badge, "Public", Some(Tone::Info))
    );
    assert_eq!(row[2].value, "—", "the default branch is not bridged");
    assert_eq!(
        (row[3].kind, row[3].value.as_str(), row[3].row),
        (CellKind::Dim, "2 h ago", true)
    );
    assert_eq!(
        row[3]
            .more
            .iter()
            .map(|c| (c.kind, c.value.as_str()))
            .collect::<Vec<_>>(),
        [(CellKind::User, "user-1")]
    );
    let pusher = row[3].more[0].label.as_ref().map(|l| (l.kind.as_str(), l.id.as_str()));
    assert_eq!(pusher, Some(("user", "user-1")), "the pusher is labelled as a user");
    assert_eq!(row[4].value, "2");
    assert_eq!(row[5].value, "—", "protection is not readable");
    assert_eq!(
        (row[6].kind, row[6].value.as_str(), row[6].tone, row[6].row),
        (CellKind::Badge, "1 stale", Some(Tone::Warn), true)
    );
    assert_eq!(
        row[6]
            .more
            .iter()
            .map(|c| (c.kind, c.value.as_str()))
            .collect::<Vec<_>>(),
        [(CellKind::Number, "3")]
    );
    let locks_tab = |id| {
        Some(Link::EntityTab {
            entity: repo_ref(id),
            tab: TAB_LOCKS.into(),
            params: BTreeMap::new(),
        })
    };
    assert_eq!(
        row[6].more[0].link,
        locks_tab(&pushed_id),
        "the count under the badge opens the Locks tab"
    );

    let row = &t.rows[1].cells;
    let other_role = (row[1].kind, row[1].value.as_str(), row[1].tone);
    assert_eq!(
        other_role,
        (CellKind::Badge, "Public (Developer)", Some(Tone::Warn)),
        "another role by name"
    );
    assert!(row[3].more.is_empty(), "a push the sweep found names no pusher");
    assert_eq!(
        (row[6].kind, row[6].value.as_str(), row[6].tone),
        (CellKind::Number, "0", None),
        "a zero count is a cell"
    );
    assert_eq!(row[6].link, locks_tab(&anonymous_id), "the count opens the Locks tab");
    let row = &t.rows[2].cells;
    assert_eq!(
        (row[1].kind, row[1].value.as_str(), row[1].tone),
        (CellKind::Badge, "Private", None)
    );
    assert_eq!(
        (row[3].kind, row[3].value.as_str()),
        (CellKind::Muted, "—"),
        "never pushed"
    );
}

#[test]
fn a_full_page_has_a_cursor_on_its_last_row() {
    let rows: Vec<_> = (0..=crate::admin::PAGE_SIZE as u8)
        .map(|i| repo_row(i, None, &format!("r{i:02}")))
        .collect();
    let last = rows[crate::admin::PAGE_SIZE - 1].clone();
    let t = table(&repos_body(rows, None, &BTreeMap::new())).clone();
    assert_eq!(t.rows.len(), crate::admin::PAGE_SIZE);
    assert_eq!(t.page.next_cursor, Some(cursor_of(&last)));
    assert_eq!(t.page.total, None);
}

#[test]
fn the_tiles_carry_deltas_link_and_spark() {
    let t = Tiles {
        repositories: 6,
        created_this_month: 1,
        locks: 26,
        stale_locks: 2,
        pushes: 41,
        spark: vec![1, 0, 0, 0, 0, 0, 1, 1],
    };
    let Primitive::KpiTiles(tiles) = tiles_body(&t).primitive else {
        panic!("KpiTiles")
    };
    let shown: Vec<_> = tiles.iter().map(|k| (k.label.as_str(), k.value.as_str())).collect();
    assert_eq!(
        shown,
        [("Repositories", "6"), ("Open locks", "26"), ("Pushes (24 h)", "41")]
    );
    let created = tiles[0].delta.as_ref().unwrap();
    assert_eq!(
        (created.value.as_str(), created.period.as_str(), created.tone),
        ("1 created", "this month", None)
    );
    let stale = tiles[1].delta.as_ref().unwrap();
    assert_eq!(
        (stale.value.as_str(), stale.tone),
        ("2 stale (> 14 d)", Some(Tone::Warn))
    );
    assert_eq!(
        tiles[1].link,
        Some(Link::Page {
            module: "lorehub".into(),
            page: LOCKS.into(),
            params: Default::default()
        })
    );
    assert_eq!(tiles[2].series, [1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0]);
    assert_eq!(tiles[2].delta, None, "no byte count exists");
    let none = Tiles { stale_locks: 0, ..t };
    let Primitive::KpiTiles(tiles) = tiles_body(&none).primitive else {
        panic!("KpiTiles")
    };
    assert_eq!(tiles[1].delta.as_ref().unwrap().tone, None, "no stale lock, no warning");
}

/// A migrated local pool; `None` without a local Postgres.
async fn migrated() -> Option<PgPool> {
    let pool = test_pool().await?;
    Lorehub::with_env(login_env())
        .migrate(&Context::with_db(pool.clone()))
        .await
        .unwrap();
    Some(pool)
}

async fn exec(conn: &mut sqlx::PgConnection, sql: impl sqlx::SqlSafeStr, binds: &[&[u8]]) {
    let sql = sql.into_sql_str();
    let mut q = sqlx::query(sql.clone());
    for b in binds {
        q = q.bind(*b);
    }
    q.execute(&mut *conn)
        .await
        .unwrap_or_else(|e| panic!("{}: {e}", sql.as_str()));
}

const PUSHED: &str = "lorehub.branch_pushed";

/// A `topic` event of `repo` `ago` before now, by `actor`, naming no branch.
async fn event(conn: &mut sqlx::PgConnection, repo: &RepositoryId, topic: &str, ago: &str, actor: Option<&str>) {
    branch_event(conn, repo, None, topic, ago, actor).await;
}

/// `event` on the branch whose id is 16 bytes of `branch`, or on none.
async fn branch_event(
    conn: &mut sqlx::PgConnection,
    repo: &RepositoryId,
    branch: Option<u8>,
    topic: &str,
    ago: &str,
    actor: Option<&str>,
) {
    sqlx::query(
        "INSERT INTO lorehub.events (at, repository, topic, branch, actor, summary) \
         VALUES (now() - $1::text::interval, $2, $3, $4, $5, '{}')",
    )
    .bind(ago)
    .bind(&repo[..])
    .bind(topic)
    .bind(branch.map(|b| vec![b; 16]))
    .bind(actor)
    .execute(&mut *conn)
    .await
    .unwrap();
}

/// The last push `repo`'s row keeps: `ago` before now, by `actor`.
async fn set_last_push(conn: &mut sqlx::PgConnection, repo: &RepositoryId, ago: &str, actor: Option<&str>) {
    sqlx::query(
        "UPDATE lorehub.repositories SET last_push_at = now() - $2::text::interval, last_push_by = $3 WHERE id = $1",
    )
    .bind(&repo[..])
    .bind(ago)
    .bind(actor)
    .execute(&mut *conn)
    .await
    .unwrap();
}

async fn repo(conn: &mut sqlx::PgConnection, id: &RepositoryId, name: &str, granted: bool, registered: &str) {
    let sql = format!(
        "INSERT INTO lorehub.repositories (id, name, registered_by, granted, registered_at) VALUES ($1, $2, 'p0', $3, {registered})"
    );
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(&id[..])
        .bind(name)
        .bind(granted)
        .execute(&mut *conn)
        .await
        .unwrap();
}

async fn lock(conn: &mut sqlx::PgConnection, id: &RepositoryId, hash: u8, locked_at: &str) {
    lock_on(conn, id, 1, hash, locked_at).await;
}

/// A lock on the branch whose id is 16 bytes of `branch`.
async fn lock_on(conn: &mut sqlx::PgConnection, id: &RepositoryId, branch: u8, hash: u8, locked_at: &str) {
    let sql = format!("INSERT INTO lorehub.locks (repository, branch, hash, path, owner, locked_at) VALUES ($1, $2, $3, 'a', 'ana', {locked_at})");
    exec(conn, sqlx::AssertSqlSafe(sql), &[&id[..], &[branch; 16], &[hash]]).await;
}

/// The branch `name` of `repo` whose id is 16 bytes of `branch`.
async fn branch(conn: &mut sqlx::PgConnection, repo: &RepositoryId, branch: u8, name: &str) {
    sqlx::query("INSERT INTO lorehub.branch_heads (repository, branch, name, head) VALUES ($1, $2, $3, $4)")
        .bind(&repo[..])
        .bind(vec![branch; 16])
        .bind(name)
        .bind(vec![branch; 20])
        .execute(&mut *conn)
        .await
        .unwrap();
}

/// Inside one REPEATABLE READ transaction, rolled back: other tests' commits stay out of the
/// snapshot, so each count moves by exactly the rows this test adds.
#[tokio::test]
async fn the_tiles_count_granted_repositories_stale_locks_and_pushes_by_bucket() {
    let Some(pool) = migrated().await else { return };
    let (a, b, pending) = (fresh_id(&pool).await, fresh_id(&pool).await, fresh_id(&pool).await);
    let gone = fresh_id(&pool).await;
    let mut tx = pool.begin().await.unwrap();
    exec(&mut tx, "SET TRANSACTION ISOLATION LEVEL REPEATABLE READ", &[]).await;
    let before = admin_reads::tiles(&mut tx, PUSHED).await.unwrap();

    repo(&mut tx, &a, "tiles-a", true, "now()").await;
    repo(
        &mut tx,
        &b,
        "tiles-b",
        true,
        "date_trunc('month', now()) - interval '1 second'",
    )
    .await;
    repo(&mut tx, &pending, "tiles-p", false, "now()").await;
    lock(&mut tx, &pending, 1, "now() - interval '15 days'").await;
    event(&mut tx, &pending, PUSHED, "1 hour", None).await;
    event(&mut tx, &gone, PUSHED, "1 hour", None).await;
    lock(&mut tx, &a, 1, "now() - interval '14 days' - interval '1 second'").await;
    lock(&mut tx, &a, 2, "now() - interval '14 days' + interval '1 second'").await;
    lock(&mut tx, &a, 3, "NULL").await;
    event(&mut tx, &a, PUSHED, "1 hour", Some("user-1")).await;
    event(&mut tx, &a, PUSHED, "4 hours", None).await;
    event(&mut tx, &b, PUSHED, "23 hours", None).await;
    event(&mut tx, &b, PUSHED, "25 hours", None).await;
    event(&mut tx, &a, "lorehub.branch_created", "1 hour", None).await;
    let after = admin_reads::tiles(&mut tx, PUSHED).await.unwrap();
    tx.rollback().await.unwrap();

    assert_eq!(after.repositories - before.repositories, 2, "granted only");
    assert_eq!(
        after.created_this_month - before.created_this_month,
        1,
        "registered since the month began"
    );
    assert_eq!(
        after.locks - before.locks,
        3,
        "a pending repository's lock is not counted"
    );
    assert_eq!(
        after.stale_locks - before.stale_locks,
        1,
        "past 14 days only; a null locked_at never"
    );
    assert_eq!(
        after.pushes - before.pushes,
        3,
        "pushes of the last 24 hours, of granted repositories only: neither a pending one's nor an unregistered one's"
    );
    let moved: Vec<i64> = after.spark.iter().zip(&before.spark).map(|(x, y)| x - y).collect();
    assert_eq!(moved, [1, 0, 0, 0, 0, 0, 1, 1], "three-hour buckets, oldest first");
    assert_eq!(
        after.spark.iter().sum::<i64>(),
        after.pushes,
        "the buckets cover the 24 hours"
    );
}

/// One table page of the names containing `search`, after `after` through its cursor.
async fn page(
    conn: &mut sqlx::PgConnection,
    search: &str,
    locks: LockFilter,
    after: Option<&RepoRow>,
    limit: i64,
) -> Vec<RepoRow> {
    let after = after.map(|row| parse_cursor(&cursor_of(row)).unwrap());
    let q = RepoQuery {
        search: Some(search),
        locks,
        after: after.as_ref(),
        limit,
    };
    admin_reads::repositories(conn, &q).await.unwrap()
}

#[tokio::test]
async fn the_table_orders_by_last_push_filters_by_locks_and_pages() {
    let Some(pool) = migrated().await else { return };
    let ids = [
        fresh_id(&pool).await,
        fresh_id(&pool).await,
        fresh_id(&pool).await,
        fresh_id(&pool).await,
        fresh_id(&pool).await,
    ];
    let prefix = format!("t9e-{}", to_hex(&ids[0]));
    let name = |s: &str| format!("{prefix}-{s}");
    let mut tx = pool.begin().await.unwrap();
    let [a, b, c, d, e] = &ids;
    repo(&mut tx, a, &name("a"), true, "now()").await;
    repo(&mut tx, b, &name("b"), true, "now()").await;
    repo(&mut tx, c, &name("c"), true, "now()").await;
    repo(&mut tx, d, &name("d"), true, "now()").await;
    repo(&mut tx, e, &name("e"), false, "now()").await;
    set_last_push(&mut tx, a, "2 hours", Some("user-1")).await;
    set_last_push(&mut tx, b, "1 hour", None).await;
    // Push events the row does not carry date nothing: the row is the one source.
    event(&mut tx, a, PUSHED, "5 minutes", Some("user-2")).await;
    event(&mut tx, d, PUSHED, "1 hour", Some("user-4")).await;
    event(&mut tx, c, "lorehub.branch_created", "1 hour", Some("user-3")).await;
    for (branch, head) in [([1u8; 16], "h1"), ([2u8; 16], "h2")] {
        exec(
            &mut tx,
            "INSERT INTO lorehub.branch_heads (repository, branch, name, head) VALUES ($1, $2, 'b', $3)",
            &[&a[..], &branch, head.as_bytes()],
        )
        .await;
    }
    lock(&mut tx, a, 1, "now() - interval '15 days'").await;
    lock(&mut tx, a, 2, "now()").await;
    lock(&mut tx, a, 3, "NULL").await;

    let names = |rows: &[RepoRow]| {
        rows.iter()
            .map(|r| r.name[prefix.len() + 1..].to_string())
            .collect::<Vec<_>>()
    };
    let p = prefix.as_str();

    let all = page(&mut tx, p, LockFilter::Any, None, 10).await;
    assert_eq!(
        names(&all),
        ["b", "a", "c", "d"],
        "newest row push first, never pushed last by name, pending absent"
    );
    let (rb, ra, rc) = (&all[0], &all[1], &all[2]);
    assert_eq!(
        (
            ra.pusher.as_deref(),
            ra.last_push_ago_s,
            ra.branches,
            ra.locks,
            ra.stale_locks
        ),
        (Some("user-1"), Some(7_200), 2, 3, 1)
    );
    assert_eq!(
        (rb.pusher.as_deref(), rb.last_push_ago_s, rb.locks),
        (None, Some(3_600), 0)
    );
    assert_eq!(
        (rc.last_push_us, rc.last_push_ago_s, rc.pusher.as_deref()),
        (None, None, None),
        "another topic is no push"
    );

    assert_eq!(names(&page(&mut tx, p, LockFilter::With, None, 10).await), ["a"]);
    assert_eq!(
        names(&page(&mut tx, p, LockFilter::Without, None, 10).await),
        ["b", "c", "d"]
    );
    let upper = format!("{}-A", prefix.to_uppercase());
    assert_eq!(
        names(&page(&mut tx, &upper, LockFilter::Any, None, 10).await),
        ["a"],
        "the search ignores case"
    );
    let percent = format!("{prefix}%");
    assert!(
        page(&mut tx, &percent, LockFilter::Any, None, 10).await.is_empty(),
        "a % matches itself only"
    );

    let first = page(&mut tx, p, LockFilter::Any, None, 2).await;
    assert_eq!(names(&first), ["b", "a"]);
    let second = page(&mut tx, p, LockFilter::Any, Some(&first[1]), 2).await;
    assert_eq!(
        names(&second),
        ["c", "d"],
        "past the last pushed row come the never-pushed ones"
    );
    let third = page(&mut tx, p, LockFilter::Any, Some(&second[0]), 2).await;
    assert_eq!(names(&third), ["d"]);
    tx.rollback().await.unwrap();
}

#[tokio::test]
async fn the_page_draws_from_the_tables_without_a_bridge() {
    let Some(pool) = migrated().await else { return };
    let admin = LorehubAdmin::new(pool, unused_access(), None, None, None);
    let tiles = admin.panel(panel_query(REPOS_TILES)).await.unwrap();
    assert!(
        matches!(&tiles.primitive, Primitive::KpiTiles(t) if t.len() == 3),
        "{tiles:?}"
    );
    let list = admin.panel(panel_query(REPOS_LIST)).await.unwrap();
    let t = table(&list);
    assert_eq!(t.columns.iter().filter(|c| c.sorted.is_some()).count(), 1);
    assert!(t.page.total.is_some(), "an unnarrowed table counts every repository");
    let count = admin.panel(panel_query(REPOS_COUNT)).await.unwrap();
    assert!(
        matches!(&count.primitive, Primitive::Cell(c) if c.kind == CellKind::Number),
        "{count:?}"
    );

    let mut narrowed = panel_query(REPOS_LIST);
    narrowed.params.insert(PARAM_LOCKS.into(), WITH_LOCKS.into());
    assert_eq!(
        table(&admin.panel(narrowed).await.unwrap()).page.total,
        None,
        "a narrowed table has no total"
    );
    let mut bad = panel_query(REPOS_LIST);
    bad.params.insert(PARAM_LOCKS.into(), "some".into());
    assert_eq!(
        admin.panel(bad).await.expect_err("unknown option").status,
        Status::Invalid
    );
    let mut bad = panel_query(REPOS_LIST);
    bad.cursor = Some("nope".into());
    assert_eq!(
        admin.panel(bad).await.expect_err("hand-edited cursor").status,
        Status::Invalid
    );
    let e = admin.panel(panel_query("repos.nothing")).await.expect_err("undeclared");
    assert_eq!(e.status, Status::NotFound);
}

// The repository page.

fn branch_row_of(id: u8, name: &str, updated_ago_s: Option<i64>, pusher: Option<&str>, locks: i64) -> BranchRow {
    BranchRow {
        branch: vec![id; 16],
        name: name.into(),
        head: vec![0xab; 4],
        updated_ago_s,
        pusher: pusher.map(Into::into),
        locks,
    }
}

/// The Branches tab's link to the branch `name` of `repo`.
fn branch_link(repo: &RepositoryId, name: &str) -> Link {
    let params = BTreeMap::from([(PARAM_BRANCH.to_string(), name.to_string())]);
    Link::EntityTab {
        entity: repo_ref(repo),
        tab: TAB_BRANCHES.into(),
        params,
    }
}

fn the_cell(body: &PanelBody) -> &Cell {
    match &body.primitive {
        Primitive::Cell(c) => c,
        other => panic!("a Cell, got {other:?}"),
    }
}

#[test]
fn the_branches_table_links_each_row_to_its_tab_highlights_the_selected_and_draws_updated() {
    let repo = [7u8; 16];
    let rows = vec![
        branch_row_of(1, "dev", Some(7_200), Some("user-1"), 2),
        branch_row_of(2, "main", Some(3_600), None, 0),
        branch_row_of(3, "old", None, None, 0),
    ];
    let body = branches_body(&repo, rows, 5, false, Some("main"));
    assert_eq!(body.meta.as_deref(), Some("3 of 5"));
    let t = table(&body);
    let labels: Vec<_> = t.columns.iter().map(|c| c.label.as_str()).collect();
    assert_eq!(
        labels,
        ["Branch", "Head", "Updated", "vs default", "Protected", "Locks"]
    );
    assert_eq!((t.page.total, t.page.next_cursor.as_deref()), (Some(5), None));
    assert_eq!(t.search_placeholder.as_deref(), Some("Branch name"));
    assert_eq!(
        t.rows.iter().map(|r| r.highlight).collect::<Vec<_>>(),
        [false, true, false],
        "the selected branch only"
    );
    for (row, name) in t.rows.iter().zip(["dev", "main", "old"]) {
        assert_eq!(row.entity, None);
        assert_eq!(
            (row.cells[0].value.as_str(), row.cells[0].link.as_ref()),
            (name, Some(&branch_link(&repo, name)))
        );
    }

    let dev = &t.rows[0].cells;
    assert_eq!((dev[1].kind, dev[1].value.as_str()), (CellKind::Mono, "abababab"));
    assert_eq!(
        (dev[2].kind, dev[2].value.as_str(), dev[2].row),
        (CellKind::Dim, "2 h ago", true)
    );
    assert_eq!(
        dev[2]
            .more
            .iter()
            .map(|c| (c.kind, c.value.as_str()))
            .collect::<Vec<_>>(),
        [(CellKind::User, "user-1")]
    );
    let pusher = dev[2].more[0].label.as_ref().map(|l| (l.kind.as_str(), l.id.as_str()));
    assert_eq!(pusher, Some(("user", "user-1")), "the pusher is labelled as a user");
    assert_eq!(
        (dev[3].value.as_str(), dev[4].value.as_str()),
        ("—", "—"),
        "neither is readable"
    );
    assert_eq!((dev[5].kind, dev[5].value.as_str()), (CellKind::Number, "2"));
    let main = &t.rows[1].cells;
    assert_eq!(main[2].value, controlplane::ago(3_600));
    assert!(main[2].more.is_empty(), "an event naming no pusher shows none");
    assert_eq!((main[5].kind, main[5].value.as_str()), (CellKind::Number, "0"));
    let old = &t.rows[2].cells;
    assert_eq!(
        (old[2].kind, old[2].value.as_str(), old[2].more.len()),
        (CellKind::Muted, "—", 0),
        "no event"
    );

    let narrowed = branches_body(&repo, vec![branch_row_of(1, "dev", None, None, 0)], 5, true, None);
    assert_eq!(narrowed.meta.as_deref(), Some("1 of 5"));
    let t = table(&narrowed);
    assert_eq!(t.page.total, None, "a searched table has no pager total");
    assert!(!t.rows[0].highlight, "nothing selected, nothing highlighted");
}

#[test]
fn a_branch_cursor_round_trips_and_a_hand_edited_one_is_invalid() {
    let rows: Vec<_> = (0..=PAGE_SIZE as u8)
        .map(|i| branch_row_of(i, &format!("release.{i:02}"), None, None, 0))
        .collect();
    let last = rows[PAGE_SIZE - 1].clone();
    let t = table(&branches_body(&[1; 16], rows, PAGE_SIZE as i64 + 1, false, None)).clone();
    assert_eq!(t.rows.len(), PAGE_SIZE);
    let cursor = t.page.next_cursor.expect("a full page has a cursor");
    assert_eq!(cursor, branch_cursor_of(&last));
    let after = parse_branch_cursor(&cursor).unwrap();
    assert_eq!(
        after,
        BranchAfter {
            name: last.name.clone(),
            branch: last.branch.clone()
        },
        "a dotted name survives"
    );
    let id = "ab".repeat(16);
    assert_eq!(
        parse_branch_cursor(&format!("{id}.a\tb")).unwrap().name,
        "a\tb",
        "a loreserver name"
    );
    for raw in [
        "",
        "main",
        "zz.main",
        "ab.main",
        &id,
        &format!("{id}x.main"),
        &format!("{id}.a\0b"),
    ] {
        let e = parse_branch_cursor(raw).expect_err(raw);
        assert_eq!(e.status, Status::Invalid, "{raw:?}");
    }
}

#[test]
fn the_clone_fact_names_the_host_or_draws_a_dash() {
    let c = clone_fact(Some("lore.example.com:7443"), "games/main");
    assert_eq!(
        (c.kind, c.value.as_str()),
        (CellKind::Mono, "lore://lore.example.com:7443/games/main")
    );
    let c = clone_fact(None, "games/main");
    assert_eq!((c.kind, c.value.as_str()), (CellKind::Muted, "—"));
}

#[tokio::test]
async fn the_clone_host_is_a_bare_host_or_init_fails() {
    assert_eq!(crate::clone_host(&*env(&[])).unwrap(), None, "unset");
    let host = crate::clone_host(&*env(&[(crate::CLONE_HOST_VAR, "lore.example.com:7443")])).unwrap();
    assert_eq!(host.as_deref(), Some("lore.example.com:7443"));
    let refused = "invalid LOREHUB_CLONE_HOST: a host holds no whitespace, control character, '/', '@', '?' or '#'";
    let cases = [
        ("", "invalid LOREHUB_CLONE_HOST: blank"),
        (" ", refused),
        ("lore host", refused),
        ("lore\u{7}host", refused),
        ("lore.example.com/x", refused),
        ("user@lore.example.com", refused),
        ("lore.example.com?x", refused),
        ("lore.example.com#x", refused),
    ];
    for (value, expect) in cases {
        let e = crate::clone_host(&*env(&[(crate::CLONE_HOST_VAR, value)])).expect_err(value);
        assert_eq!(e.to_string(), expect, "{value:?}");
    }
    let e = try_wired(Arc::new(Silent), env(&[(crate::CLONE_HOST_VAR, "a/b")]))
        .map(|_| ())
        .expect_err("a path");
    assert!(format!("{e:#}").contains(refused), "init reads it: {e:#}");
    assert!(try_wired(Arc::new(Silent), env(&[(crate::CLONE_HOST_VAR, "lore.test")])).is_ok());
}

#[tokio::test]
async fn the_anonymous_client_is_unset_when_blank_and_a_malformed_one_fails_init() {
    let var = crate::PUBLIC_CLIENT_VAR;
    assert_eq!(crate::public_client(&*env(&[])).unwrap(), None, "unset");
    for blank in ["", " ", "\t"] {
        assert_eq!(
            crate::public_client(&*env(&[(var, blank)])).unwrap(),
            None,
            "blank is unset: {blank:?}"
        );
    }
    let id = crate::public_client(&*env(&[(var, "portal-anonymous")])).unwrap();
    assert_eq!(id.as_deref(), Some("portal-anonymous"));
    let long = "a".repeat(accountsapi::MAX_CLIENT_ID_BYTES + 1);
    let at_cap = "a".repeat(accountsapi::MAX_CLIENT_ID_BYTES);
    assert_eq!(
        crate::public_client(&*env(&[(var, at_cap.as_str())])).unwrap(),
        Some(at_cap.clone())
    );
    for bad in [" anon", "anon ", "an\u{7}on", "an\non", long.as_str()] {
        let e = crate::public_client(&*env(&[(var, bad)])).expect_err(bad);
        assert!(
            e.to_string().starts_with("invalid LOREHUB_PUBLIC_CLIENT_ID: "),
            "{bad:?}: {e}"
        );
    }
    let e = try_wired(Arc::new(Silent), env(&[(var, "anon ")]))
        .map(|_| ())
        .expect_err("padded");
    assert!(
        format!("{e:#}").contains("invalid LOREHUB_PUBLIC_CLIENT_ID"),
        "init reads it: {e:#}"
    );
    assert!(try_wired(Arc::new(Silent), env(&[(var, "anon")])).is_ok());
}

/// Inside one transaction, rolled back.
#[tokio::test]
async fn the_branches_read_the_newest_push_or_creation_and_count_locks_per_branch() {
    let Some(pool) = migrated().await else { return };
    let (id, other) = (fresh_id(&pool).await, fresh_id(&pool).await);
    let mut tx = pool.begin().await.unwrap();
    repo(&mut tx, &id, &format!("t9f-{}", to_hex(&id)), true, "now()").await;
    repo(&mut tx, &other, &format!("t9f-{}", to_hex(&other)), true, "now()").await;
    for (b, name) in [
        (1, "pushed"),
        (2, "created"),
        (3, "locked"),
        (4, "quiet"),
        (5, "anon"),
        (6, "quiet"),
    ] {
        branch(&mut tx, &id, b, name).await;
    }
    let created = "lorehub.branch_created";
    branch_event(&mut tx, &id, Some(1), PUSHED, "2 hours", Some("user-1")).await;
    branch_event(&mut tx, &id, Some(1), created, "5 hours", None).await;
    branch_event(
        &mut tx,
        &id,
        Some(1),
        "lorehub.lock_changed",
        "10 minutes",
        Some("user-9"),
    )
    .await;
    event(&mut tx, &id, PUSHED, "1 minute", Some("user-8")).await;
    set_last_push(&mut tx, &id, "1 minute", Some("user-8")).await;
    branch_event(&mut tx, &id, Some(2), PUSHED, "3 hours", Some("user-2")).await;
    branch_event(&mut tx, &id, Some(2), created, "1 hour", Some("svc")).await;
    branch_event(
        &mut tx,
        &id,
        Some(3),
        "lorehub.lock_changed",
        "1 minute",
        Some("user-3"),
    )
    .await;
    branch_event(&mut tx, &id, Some(5), PUSHED, "30 minutes", None).await;
    branch_event(&mut tx, &other, Some(4), PUSHED, "1 minute", Some("user-7")).await;
    lock_on(&mut tx, &id, 1, 1, "now()").await;
    lock_on(&mut tx, &id, 1, 2, "NULL").await;
    lock_on(&mut tx, &id, 3, 1, "now()").await;
    lock_on(&mut tx, &other, 4, 1, "now()").await;

    let query = |search, after, limit| BranchQuery {
        repository: &id,
        search,
        after,
        limit,
    };
    let rows = admin_reads::branches(&mut tx, &query(None, None, 10)).await.unwrap();
    let shown: Vec<_> = rows
        .iter()
        .map(|r| {
            (
                r.name.as_str(),
                r.branch[0],
                r.updated_ago_s,
                r.pusher.as_deref(),
                r.locks,
            )
        })
        .collect();
    assert_eq!(
        shown,
        [
            ("anon", 5, Some(1_800), None, 0),
            ("created", 2, Some(3_600), None, 0),
            ("locked", 3, None, None, 1),
            ("pushed", 1, Some(7_200), Some("user-1"), 2),
            ("quiet", 4, None, None, 0),
            ("quiet", 6, None, None, 0),
        ],
        "a creation is newer than a push and names no pusher; a lock event and a branchless push never count"
    );
    assert_eq!(rows[0].head, vec![5; 20]);

    let mut paged = Vec::new();
    let mut after: Option<BranchAfter> = None;
    loop {
        let q = BranchQuery {
            repository: &id,
            search: None,
            after: after.as_ref(),
            limit: 1,
        };
        let page = admin_reads::branches(&mut tx, &q).await.unwrap();
        let Some(row) = page.first() else { break };
        paged.push((row.name.clone(), row.branch[0]));
        after = Some(parse_branch_cursor(&branch_cursor_of(row)).unwrap());
    }
    let all: Vec<_> = rows.iter().map(|r| (r.name.clone(), r.branch[0])).collect();
    assert_eq!(
        paged, all,
        "the cursor walks every row once, across two branches of one name"
    );

    let searched = admin_reads::branches(&mut tx, &query(Some("UIE"), None, 10))
        .await
        .unwrap();
    assert_eq!(
        searched.iter().map(|r| r.branch[0]).collect::<Vec<_>>(),
        [4, 6],
        "the search ignores case"
    );
    assert_eq!(admin_reads::branch_count(&mut tx, &id).await.unwrap(), 6);
    let names = admin_reads::branch_names(&mut tx, &id).await.unwrap();
    assert_eq!(
        names,
        ["anon", "created", "locked", "pushed", "quiet"],
        "distinct, by name"
    );
    assert_eq!(
        admin_reads::selected_branch(&mut tx, &id, Some("pushed"))
            .await
            .unwrap()
            .as_deref(),
        Some("pushed")
    );
    assert_eq!(
        admin_reads::selected_branch(&mut tx, &id, Some("nope"))
            .await
            .unwrap()
            .as_deref(),
        Some("anon")
    );
    assert_eq!(
        admin_reads::selected_branch(&mut tx, &id, None)
            .await
            .unwrap()
            .as_deref(),
        Some("anon")
    );
    assert_eq!(
        admin_reads::selected_branch(&mut tx, &other, None).await.unwrap(),
        None,
        "no branch"
    );
    assert_eq!(
        admin_reads::branch_ids(&mut tx, &id, "quiet").await.unwrap(),
        [vec![4; 16], vec![6; 16]]
    );

    let head = admin_reads::repository(&mut tx, &id).await.unwrap().unwrap();
    assert_eq!(
        (
            head.registered_by.as_str(),
            head.last_push_ago_s,
            head.pusher.as_deref()
        ),
        ("p0", Some(60), Some("user-8"))
    );
    tx.rollback().await.unwrap();
}

#[tokio::test]
async fn the_last_push_and_registered_facts_read_the_rows_last_push_and_the_registration() {
    let Some(pool) = migrated().await else { return };
    let inserted = Inserted::new(&pool);
    let id = inserted.fresh().await;
    let mut conn = pool.acquire().await.unwrap();
    repo(
        &mut conn,
        &id,
        &format!("t9f-{}", to_hex(&id)),
        true,
        "timestamptz '2026-11-30 08:05:00+00'",
    )
    .await;
    let admin = LorehubAdmin::new(pool.clone(), unused_access(), None, None, None);
    let fact = |contribution| admin.panel(on(&id, contribution));

    let registered = fact(REPO_FACT_REGISTERED).await.unwrap();
    assert_eq!(the_cell(&registered).value, "registered 2026-11-30 08:05 UTC");

    set_last_push(&mut conn, &id, "2 hours", Some("user-2")).await;
    event(&mut conn, &id, PUSHED, "1 minute", Some("user-3")).await;
    let pushed = the_cell(&fact(REPO_FACT_LAST_PUSH).await.unwrap()).clone();
    assert_eq!((pushed.row, pushed.value.as_str()), (true, "last push 2 h ago"));
    let more: Vec<_> = pushed
        .more
        .iter()
        .map(|c| {
            (
                c.value.as_str(),
                c.label.as_ref().map(|l| (l.kind.as_str(), l.id.as_str())),
            )
        })
        .collect();
    assert_eq!(
        more,
        [("by", None), ("user-2", Some(("user", "user-2")))],
        "the row's pusher, as a user, never an event's"
    );

    set_last_push(&mut conn, &id, "1 minute", None).await;
    let anonymous = the_cell(&fact(REPO_FACT_LAST_PUSH).await.unwrap()).clone();
    let anonymous = (anonymous.value.as_str(), anonymous.more.len());
    assert_eq!(
        anonymous,
        ("last push 1 min ago", 0),
        "a row with a last push but no pusher"
    );
}

#[test]
fn the_branch_dating_literals_are_the_event_topics() {
    assert_eq!(admin_reads::PUSHED_TOPIC, lorehubevents::BRANCH_PUSHED.topic());
    assert_eq!(admin_reads::CREATED_TOPIC, lorehubevents::BRANCH_CREATED.topic());
}

#[tokio::test]
async fn the_branches_read_dates_each_row_through_the_branch_dated_index() {
    let Some(pool) = migrated().await else { return };
    let mut tx = pool.begin().await.unwrap();
    // A test database holds too few events for the planner to prefer an index on its own; with
    // sorts and bitmap scans off it takes the one plan that orders each branch's events itself.
    // A generic plan, as a reused prepared statement gets, proves the topics are in the text.
    for off in ["enable_seqscan", "enable_bitmapscan", "enable_sort"] {
        sqlx::query(sqlx::AssertSqlSafe(format!("SET LOCAL {off} = off")))
            .execute(&mut *tx)
            .await
            .unwrap();
    }
    sqlx::query("SET LOCAL plan_cache_mode = force_generic_plan")
        .execute(&mut *tx)
        .await
        .unwrap();
    let plan: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!("EXPLAIN {}", admin_reads::BRANCHES_SQL)))
        .bind(vec![0u8; 16])
        .bind(None::<&str>)
        .bind(None::<&str>)
        .bind(None::<&[u8]>)
        .bind(10i64)
        .fetch_all(&mut *tx)
        .await
        .unwrap();
    let plan = plan.join("\n");
    assert!(
        plan.contains("Index Scan Backward using events_branch_dated_idx on events e"),
        "{plan}"
    );
    tx.rollback().await.unwrap();
}

/// Commits `id` as `name` with `branches` (id byte, name), deleted when `rows` drops.
async fn committed(rows: &Inserted, id: &RepositoryId, name: &str, granted: bool, branches: &[(u8, &str)]) {
    rows.own(&[*id]);
    let mut conn = rows.pool.acquire().await.unwrap();
    repo(&mut conn, id, name, granted, "now()").await;
    for (b, branch_name) in branches {
        branch(&mut conn, id, *b, branch_name).await;
    }
}

fn on(id: &RepositoryId, contribution: &str) -> PanelQuery {
    PanelQuery {
        entity: Some(repo_ref(id)),
        ..panel_query(contribution)
    }
}

fn with_branch(mut q: PanelQuery, branch: &str) -> PanelQuery {
    q.params.insert(PARAM_BRANCH.into(), branch.into());
    q
}

#[tokio::test]
async fn the_repository_page_reads_a_granted_repository_through_the_provider() {
    let Some(pool) = migrated().await else { return };
    let inserted = Inserted::new(&pool);
    let (g, p, unknown) = (fresh_id(&pool).await, fresh_id(&pool).await, fresh_id(&pool).await);
    let prefix = format!("t9f-{}", to_hex(&g));
    let name = format!("{prefix}-g");
    committed(&inserted, &g, &name, true, &[(1, "main"), (2, "dev")]).await;
    committed(&inserted, &p, &format!("{prefix}-p"), false, &[(3, "main")]).await;
    lock_on(&mut pool.acquire().await.unwrap(), &g, 2, 1, "now()").await;
    let hosted = LorehubAdmin::new(pool.clone(), unused_access(), None, None, Some("lore.test:7443".into()));
    let bare = LorehubAdmin::new(pool.clone(), unused_access(), None, None, None);

    let header = hosted.panel(on(&g, REPO_HEADER)).await.unwrap();
    let Primitive::EntityHeader(h) = &header.primitive else {
        panic!("{header:?}")
    };
    assert_eq!(
        (h.title.as_str(), h.crumb.as_deref()),
        (name.as_str(), Some(name.as_str()))
    );
    let malformed = EntityRef {
        kind: KIND.into(),
        id: "not-hex".into(),
    };
    for (what, entity) in [
        ("unknown", repo_ref(&unknown)),
        ("pending", repo_ref(&p)),
        ("malformed", malformed),
    ] {
        for contribution in [REPO_HEADER, REPO_BRANCHES, REPO_FACT_ID] {
            let q = PanelQuery {
                entity: Some(entity.clone()),
                ..panel_query(contribution)
            };
            let e = hosted.panel(q).await.expect_err(what);
            assert_eq!(e.status, Status::NotFound, "{what} {contribution}: {e:?}");
        }
    }

    let clone = hosted.panel(on(&g, REPO_FACT_CLONE)).await.unwrap();
    assert_eq!(the_cell(&clone).value, format!("lore://lore.test:7443/{name}"));
    let clone = bare.panel(on(&g, REPO_FACT_CLONE)).await.unwrap();
    assert_eq!(
        (the_cell(&clone).kind, the_cell(&clone).value.as_str()),
        (CellKind::Muted, "—"),
        "no LOREHUB_CLONE_HOST"
    );
    assert_eq!(
        the_cell(&hosted.panel(on(&g, REPO_FACT_ID)).await.unwrap()).value,
        to_hex(&g)
    );
    assert_eq!(
        the_cell(&hosted.panel(on(&g, REPO_BRANCHES_COUNT)).await.unwrap()).value,
        "2"
    );
    let by = the_cell(&hosted.panel(on(&g, REPO_FACT_REGISTERED_BY)).await.unwrap()).clone();
    assert_eq!((by.row, by.value.as_str(), by.more.len()), (true, "registered by", 1));
    let label = by.more[0].label.as_ref().map(|l| (l.kind.as_str(), l.id.as_str()));
    assert_eq!(
        (by.more[0].value.as_str(), label),
        ("p0", Some(("user", "p0"))),
        "the registrar is labelled as a user"
    );
    let quiet = the_cell(&hosted.panel(on(&g, REPO_FACT_LAST_PUSH)).await.unwrap()).clone();
    assert_eq!(
        (quiet.kind, quiet.value.as_str(), quiet.more.len()),
        (CellKind::Muted, "—", 0),
        "no push"
    );

    let highlighted = |body: &PanelBody| {
        table(body)
            .rows
            .iter()
            .filter(|r| r.highlight)
            .map(|r| r.cells[0].value.clone())
            .collect::<Vec<_>>()
    };
    let first = hosted.panel(on(&g, REPO_BRANCHES)).await.unwrap();
    assert_eq!(highlighted(&first), ["dev"], "with no branch named, the first by name");
    let t = table(&first);
    assert_eq!(
        t.rows.iter().map(|r| r.cells[5].value.as_str()).collect::<Vec<_>>(),
        ["1", "0"],
        "locks per branch"
    );
    assert_eq!(t.rows[1].cells[0].link, Some(branch_link(&g, "main")));
    let main = hosted.panel(with_branch(on(&g, REPO_BRANCHES), "main")).await.unwrap();
    assert_eq!(highlighted(&main), ["main"]);
    let unknown_branch = hosted.panel(with_branch(on(&g, REPO_BRANCHES), "nope")).await.unwrap();
    assert_eq!(
        highlighted(&unknown_branch),
        ["dev"],
        "an unknown name selects the first"
    );
    let protection = hosted
        .panel(with_branch(on(&g, REPO_PROTECTION), "main"))
        .await
        .unwrap();
    assert_eq!(protection.heading.as_deref(), Some("main"));

    let mut labels = panel_query(REPO_LABEL);
    labels.refs = vec![to_hex(&g), to_hex(&p), to_hex(&unknown), "bad".into()];
    let Primitive::ColumnCells(cells) = hosted.panel(labels).await.unwrap().primitive else {
        panic!("ColumnCells")
    };
    let shown: Vec<_> = cells.iter().map(|(k, c)| (k.clone(), c.value.clone())).collect();
    assert_eq!(shown, [(to_hex(&g), name.clone())], "granted repositories only");

    let search = |kind: &str, q: &str| SearchQuery {
        module: "lorehub".into(),
        kind: kind.into(),
        q: q.into(),
        limit: 10,
    };
    let hits = hosted.search(search(KIND, &prefix.to_uppercase())).await.unwrap();
    assert_eq!(hits.len(), 1, "the pending repository is no hit: {hits:?}");
    assert_eq!(
        (hits[0].title.as_str(), &hits[0].link),
        (name.as_str(), &Link::Entity(repo_ref(&g)))
    );
    assert_eq!(
        (hits[0].subtitle.as_str(), hits[0].badge.as_deref()),
        ("2 branches", Some("1 lock"))
    );
    assert!(
        hosted.search(search("player", &prefix)).await.unwrap().is_empty(),
        "another kind"
    );
    assert!(
        hosted.search(search(KIND, "  ")).await.unwrap().is_empty(),
        "a blank query"
    );
}

fn save(id: &RepositoryId, input: &[(&str, &str)]) -> InvokeCall {
    InvokeCall {
        entity: Some(repo_ref(id)),
        ..call(REPO_PROTECTION_SAVE, input)
    }
}

fn errors(pairs: &[(&str, &str)]) -> InvokeOutcome {
    InvokeOutcome::FieldErrors(pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect())
}

#[tokio::test]
async fn save_protects_or_unprotects_the_named_branch_and_names_the_missing_role() {
    let Some(pool) = migrated().await else { return };
    let inserted = Inserted::new(&pool);
    let (g, p) = (fresh_id(&pool).await, fresh_id(&pool).await);
    let prefix = format!("t9f-{}", to_hex(&g));
    committed(
        &inserted,
        &g,
        &format!("{prefix}-g"),
        true,
        &[(1, "main"), (2, "dup"), (3, "dup"), (5, " edge ")],
    )
    .await;
    committed(&inserted, &p, &format!("{prefix}-p"), false, &[(4, "main")]).await;
    let fake = FakeLore::default();
    let admin = provider_over(&fake, pool.clone()).await;

    let protect = admin
        .invoke(save(&g, &[(FIELD_BRANCH, "main"), (FIELD_PROTECTED, "true")]))
        .await
        .unwrap();
    let InvokeOutcome::Ok { message, .. } = protect else {
        panic!("{protect:?}")
    };
    assert!(message.contains("Sent BranchProtect for main"), "{message}");
    let off = admin.invoke(save(&g, &[(FIELD_BRANCH, "main")])).await.unwrap();
    let InvokeOutcome::Ok { message, .. } = off else {
        panic!("{off:?}")
    };
    assert!(
        message.contains("Sent BranchUnprotect for main"),
        "an absent switch is off: {message}"
    );
    assert_eq!(
        fake.state.lock().unwrap().protected,
        [(vec![1; 16], true), (vec![1; 16], false)]
    );

    let unknown = admin
        .invoke(save(&g, &[(FIELD_BRANCH, "nope"), (FIELD_PROTECTED, "true")]))
        .await
        .unwrap();
    assert_eq!(unknown, errors(&[(FIELD_BRANCH, NO_SUCH_BRANCH)]));
    let padded = admin
        .invoke(save(&g, &[(FIELD_BRANCH, " main "), (FIELD_PROTECTED, "true")]))
        .await
        .unwrap();
    assert_eq!(
        padded,
        errors(&[(FIELD_BRANCH, NO_SUCH_BRANCH)]),
        "the name is not trimmed"
    );
    let several = admin
        .invoke(save(&g, &[(FIELD_BRANCH, "dup"), (FIELD_PROTECTED, "true")]))
        .await
        .unwrap();
    assert_eq!(several, errors(&[(FIELD_BRANCH, SEVERAL_BRANCHES)]));
    let blank = admin
        .invoke(save(&g, &[(FIELD_BRANCH, " "), (FIELD_PROTECTED, "yes")]))
        .await
        .unwrap();
    assert_eq!(
        blank,
        errors(&[(FIELD_BRANCH, REQUIRED), (FIELD_PROTECTED, "must be true or false")])
    );
    let pending = admin
        .invoke(save(&p, &[(FIELD_BRANCH, "main")]))
        .await
        .expect_err("not granted");
    assert_eq!(pending.status, Status::NotFound, "{pending:?}");
    assert_eq!(
        fake.state.lock().unwrap().protected.len(),
        2,
        "none of these calls loreserver"
    );
    let edge = admin
        .invoke(save(&g, &[(FIELD_BRANCH, " edge "), (FIELD_PROTECTED, "true")]))
        .await
        .unwrap();
    assert!(
        matches!(edge, InvokeOutcome::Ok { .. }),
        "a name with edge whitespace is its own: {edge:?}"
    );
    assert_eq!(fake.state.lock().unwrap().protected.last(), Some(&(vec![5; 16], true)));

    fake.state.lock().unwrap().deny_protect = true;
    let e = admin
        .invoke(save(&g, &[(FIELD_BRANCH, "main"), (FIELD_PROTECTED, "true")]))
        .await
        .expect_err("PERMISSION_DENIED");
    assert_eq!(e.status, Status::Unavailable, "{e:?}");
    assert!(
        e.msg.contains("global admin role") && e.msg.contains("lore-bridge"),
        "names the role and the client: {e:?}"
    );
    assert_eq!(fake.state.lock().unwrap().protected.len(), 3);
    fake.state.lock().unwrap().deny_protect = false;
    fake.state.lock().unwrap().invalid_protect = true;
    let invalid = admin
        .invoke(save(&g, &[(FIELD_BRANCH, "main"), (FIELD_PROTECTED, "true")]))
        .await;
    let e = invalid.expect_err("INVALID_ARGUMENT");
    let detailed = e.msg.contains("cannot read the repository id");
    assert!(
        e.status == Status::Invalid && detailed,
        "the operator sees loreserver's text: {e:?}"
    );
    assert_eq!(fake.state.lock().unwrap().protected.len(), 3);
}

fn prep(action: &str, entity: Option<EntityRef>, item: Option<&str>) -> PrepareCall {
    PrepareCall {
        module: "lorehub".into(),
        action: action.into(),
        entity,
        item: item.map(Into::into),
        items: Vec::new(),
        operator: "op".into(),
    }
}

fn a_lock(hash: u8, path: &str, branch_name: Option<&str>, held_s: Option<i64>, stale: bool) -> LockRow {
    LockRow {
        repository: [7; 16],
        repo_name: "games/a".into(),
        branch: vec![1; 16],
        hash: vec![hash],
        path: path.into(),
        owner: "user-1".into(),
        branch_name: branch_name.map(Into::into),
        locked_us: held_s.map(|s| 1_000_000 * (1_000 - s)),
        held_s,
        locked_at: None,
        stale,
    }
}

#[test]
fn the_locks_table_draws_file_owner_branch_held_and_binds_each_row_to_its_lock() {
    let rows = vec![
        a_lock(1, "Content/Maps/Big.umap", Some("main"), Some(20 * 86_400), true),
        a_lock(2, "README", None, Some(120), false),
        a_lock(3, "a/b", Some("dev"), None, false),
    ];
    let page = locks_body(rows.clone(), 9, Some(vec!["games/a".into(), "games/b".into()]));
    let t = table(&page);
    let keys: Vec<&str> = t.columns.iter().map(|c| c.key.as_str()).collect();
    assert_eq!(keys, ["file", "repository", "owner", "branch", "held"]);
    assert_eq!(t.columns[4].sorted, Some(SortDir::Desc));
    assert_eq!(
        (t.page.total, t.page.next_cursor.as_deref(), t.selectable),
        (Some(9), None, true)
    );
    let filters: Vec<_> = t.filters.iter().map(|f| (f.key.as_str(), f.kind.clone())).collect();
    assert_eq!(
        filters,
        [
            (PARAM_REPO, FilterKind::Select(vec!["games/a".into(), "games/b".into()])),
            (PARAM_STALE, FilterKind::Select(vec![OLDER_THAN_14_D.into()])),
        ]
    );
    let big = &t.rows[0];
    assert_eq!(
        (big.cells[0].kind, big.cells[0].value.as_str()),
        (CellKind::Mono, "Big.umap")
    );
    assert_eq!(
        (big.cells[0].more[0].kind, big.cells[0].more[0].value.as_str()),
        (CellKind::MonoMuted, "Content/Maps")
    );
    assert_eq!(big.cells[1].link, Some(Link::Entity(repo_ref(&[7; 16]))));
    let owner = &big.cells[2];
    assert_eq!((owner.kind, owner.value.as_str()), (CellKind::User, "user-1"));
    assert_eq!(
        owner.label,
        Some(EntityRef {
            kind: "user".into(),
            id: "user-1".into()
        }),
        "the owner's handle"
    );
    assert_eq!(
        (big.cells[3].kind, big.cells[3].value.as_str()),
        (CellKind::Label, "main")
    );
    assert_eq!(
        (big.cells[4].kind, big.cells[4].tone),
        (CellKind::Badge, Some(Tone::Warn)),
        "stale"
    );
    assert_eq!(
        (big.entity.as_ref(), big.item.clone()),
        (None, Some(lock_item(&rows[0]))),
        "no row link; bound to the lock"
    );
    assert_eq!(big.actions, [FORCE_UNLOCK]);
    let readme = &t.rows[1];
    assert!(readme.cells[0].more.is_empty(), "no directory");
    assert_eq!(
        (readme.cells[3].kind, readme.cells[3].value.as_str()),
        (CellKind::Muted, "—"),
        "no branch head row"
    );
    assert_eq!((readme.cells[4].kind, readme.cells[4].tone), (CellKind::Dim, None));
    let timeless = &t.rows[2].cells[4];
    assert_eq!(
        (timeless.kind, timeless.value.as_str(), timeless.tone),
        (CellKind::Muted, "—", None),
        "no locked_at"
    );

    let tab = locks_body(rows, 3, None);
    let t = table(&tab);
    assert_eq!(
        t.columns.iter().map(|c| c.key.as_str()).collect::<Vec<_>>(),
        ["file", "owner", "branch", "held"]
    );
    assert_eq!(
        t.filters.iter().map(|f| f.key.as_str()).collect::<Vec<_>>(),
        [PARAM_STALE],
        "no repository select"
    );
    assert_eq!(t.rows[0].actions, [REPO_FORCE_UNLOCK]);

    let full: Vec<LockRow> = (0..=PAGE_SIZE as u8)
        .map(|h| a_lock(h, "f", None, Some(10), false))
        .collect();
    let body = locks_body(full.clone(), 40, None);
    assert_eq!(table(&body).rows.len(), PAGE_SIZE);
    assert_eq!(
        table(&body).page.next_cursor,
        Some(lock_cursor_of(&full[PAGE_SIZE - 1]))
    );
}

#[test]
fn a_lock_cursor_and_item_round_trip_and_a_hand_edited_one_is_invalid() {
    let timed = a_lock(0xab, "f", None, Some(5), false);
    let after = parse_lock_cursor(&lock_cursor_of(&timed)).unwrap();
    assert_eq!(
        (after.locked_us, after.repository, &after.branch, &after.hash),
        (timed.locked_us, [7; 16], &vec![1; 16], &vec![0xab])
    );
    let after = parse_lock_cursor(&lock_cursor_of(&a_lock(1, "f", None, None, false))).unwrap();
    assert_eq!(after.locked_us, None);
    assert_eq!(
        parse_lock_item(&lock_item(&timed)),
        Some(([7; 16], vec![1; 16], vec![0xab]))
    );
    let repo = to_hex(&[7; 16]);
    for bad in [
        String::new(),
        "x".into(),
        format!("1.{repo}.01"),
        format!("1.{repo}.01.0"),
        format!("1.{repo}.01.AB"),
        format!("1.{repo}.01.ab.cd"),
        format!("-1.{repo}.01.ab"),
        format!("1.{}.01.ab", &repo[2..]),
    ] {
        let e = parse_lock_cursor(&bad).expect_err(&bad);
        assert_eq!(e.status, Status::Invalid, "{bad}: {e:?}");
    }
}

/// A lock on `path` of the branch whose id is 16 bytes of `branch`, held by `owner`.
async fn lock_at(pool: &PgPool, id: &RepositoryId, branch: u8, hash: u8, path: &str, owner: &str, locked_at: &str) {
    let sql = format!(
        "INSERT INTO lorehub.locks (repository, branch, hash, path, owner, locked_at) VALUES ($1, $2, $3, $4, $5, {locked_at})"
    );
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(&id[..])
        .bind(vec![branch; 16])
        .bind(vec![hash])
        .bind(path)
        .bind(owner)
        .execute(pool)
        .await
        .unwrap();
}

fn rows_of(body: &PanelBody) -> Vec<(String, String)> {
    table(body)
        .rows
        .iter()
        .map(|r| (r.cells[0].value.clone(), r.cells.last().unwrap().value.clone()))
        .collect()
}

fn with(mut q: PanelQuery, key: &str, value: &str) -> PanelQuery {
    q.params.insert(key.into(), value.into());
    q
}

#[tokio::test]
async fn the_locks_tables_read_granted_locks_in_held_order_filtered_searched_and_paged() {
    let Some(pool) = migrated().await else { return };
    let inserted = Inserted::new(&pool);
    let (g, other, p) = (fresh_id(&pool).await, fresh_id(&pool).await, fresh_id(&pool).await);
    let name = format!("t9g-{}", to_hex(&g));
    committed(&inserted, &g, &name, true, &[(1, "main")]).await;
    committed(&inserted, &other, &format!("{name}-o"), true, &[]).await;
    committed(&inserted, &p, &name, false, &[]).await;
    lock_at(&pool, &g, 1, 1, "Maps/new.umap", "p1", "now() - interval '1 hour'").await;
    lock_at(&pool, &g, 1, 2, "Maps/old.umap", "p2", "now() - interval '20 days'").await;
    lock_at(&pool, &g, 2, 3, "Docs/none.md", "p1", "NULL").await;
    lock_at(&pool, &g, 1, 4, "Maps/mid.umap", "p1", "now() - interval '2 days'").await;
    lock_at(&pool, &other, 1, 1, "Maps/other.umap", "p1", "now()").await;
    lock_at(&pool, &p, 1, 1, "Maps/pending.umap", "p1", "now() - interval '30 days'").await;
    let admin = LorehubAdmin::new(pool.clone(), unused_access(), None, None, None);

    let page = admin
        .panel(with(panel_query(LOCKS_LIST), PARAM_REPO, &name))
        .await
        .unwrap();
    let files: Vec<String> = rows_of(&page).into_iter().map(|(f, _)| f).collect();
    assert_eq!(
        files,
        ["old.umap", "mid.umap", "new.umap", "none.md"],
        "longest held first, no time last; one repository"
    );
    assert_eq!(table(&page).page.total, Some(4));
    let t = table(&page);
    let FilterKind::Select(options) = &t.filters[0].kind else {
        panic!("{:?}", t.filters[0])
    };
    assert!(
        options.contains(&name) && !options.contains(&format!("{name}-p")),
        "granted names"
    );
    assert_eq!(t.rows[0].cells[3].value, "main", "the branch name");
    assert_eq!(t.rows[3].cells[3].value, "—", "a branch with no head row");
    assert_eq!(t.rows[0].cells[4].kind, CellKind::Badge, "stale");

    let stale = admin
        .panel(with(
            with(panel_query(LOCKS_LIST), PARAM_REPO, &name),
            PARAM_STALE,
            OLDER_THAN_14_D,
        ))
        .await
        .unwrap();
    assert_eq!(rows_of(&stale).len(), 1);
    assert_eq!(
        table(&stale).page.total,
        Some(1),
        "the total counts what the filters keep"
    );
    let mut search = with(panel_query(LOCKS_LIST), PARAM_REPO, &name);
    search.search = Some(" maps/M ".into());
    assert_eq!(
        rows_of(&admin.panel(search).await.unwrap())
            .into_iter()
            .map(|(f, _)| f)
            .collect::<Vec<_>>(),
        ["mid.umap"]
    );
    let bad = admin
        .panel(with(panel_query(LOCKS_LIST), PARAM_STALE, "old"))
        .await
        .expect_err("unknown option");
    assert_eq!(bad.status, Status::Invalid);

    let tab = admin.panel(on(&g, REPO_LOCKS)).await.unwrap();
    assert_eq!(
        table(&tab).page.total,
        Some(4),
        "the tab holds its repository's locks only"
    );
    assert_eq!(table(&tab).columns.len(), 4);
    let ignored = admin.panel(with(on(&g, REPO_LOCKS), PARAM_REPO, "nope")).await.unwrap();
    assert_eq!(table(&ignored).page.total, Some(4), "the tab has no repository filter");
    let tab_stale = admin
        .panel(with(on(&g, REPO_LOCKS), PARAM_STALE, OLDER_THAN_14_D))
        .await
        .unwrap();
    assert_eq!(table(&tab_stale).page.total, Some(1));
    assert_eq!(
        the_cell(&admin.panel(on(&g, REPO_LOCKS_COUNT)).await.unwrap()).value,
        "4"
    );
    for contribution in [REPO_LOCKS, REPO_LOCKS_COUNT] {
        let e = admin.panel(on(&p, contribution)).await.expect_err("pending");
        assert_eq!(e.status, Status::NotFound, "{contribution}: {e:?}");
    }

    let mut conn = pool.acquire().await.unwrap();
    let scope = admin_reads::LockScope {
        repository: Some(&g),
        ..Default::default()
    };
    let first = admin_reads::locks(&mut conn, &scope, None, 2).await.unwrap();
    let after = parse_lock_cursor(&lock_cursor_of(&first[1])).unwrap();
    let rest = admin_reads::locks(&mut conn, &scope, Some(&after), 2).await.unwrap();
    let after = parse_lock_cursor(&lock_cursor_of(&rest[0])).unwrap();
    let last = admin_reads::locks(&mut conn, &scope, Some(&after), 2).await.unwrap();
    let paths: Vec<&str> = first
        .iter()
        .chain(&rest)
        .chain(&last)
        .map(|l| l.path.as_str())
        .collect();
    assert_eq!(
        paths,
        [
            "Maps/old.umap",
            "Maps/mid.umap",
            "Maps/new.umap",
            "Docs/none.md",
            "Docs/none.md"
        ]
    );
    let after = parse_lock_cursor(&lock_cursor_of(&last[0])).unwrap();
    assert!(
        admin_reads::locks(&mut conn, &scope, Some(&after), 2)
            .await
            .unwrap()
            .is_empty(),
        "past the timeless last"
    );
    drop(conn);
}

#[tokio::test]
async fn force_unlock_prepares_from_the_row_and_sends_it_as_lore_locks_holds_it() {
    let Some(pool) = migrated().await else { return };
    let inserted = Inserted::new(&pool);
    let (g, h) = (fresh_id(&pool).await, fresh_id(&pool).await);
    let name = format!("t9g-{}", to_hex(&g));
    committed(&inserted, &g, &name, true, &[(1, "main")]).await;
    committed(&inserted, &h, &format!("{name}-h"), true, &[]).await;
    lock_at(&pool, &g, 1, 1, "Maps/Big.umap", "p1", "now() - interval '20 days'").await;
    let fake = FakeLore::default();
    let admin = provider_over(&fake, pool.clone()).await;
    let item = format!("{}.{}.{}", to_hex(&g), to_hex(&[1; 16]), to_hex(&[1]));
    let gone = format!("{}.{}.{}", to_hex(&g), to_hex(&[1; 16]), to_hex(&[9]));

    let Then::Confirm(spec) = admin.prepare(prep(FORCE_UNLOCK, None, Some(&item))).await.unwrap() else {
        panic!()
    };
    assert_eq!(
        spec.body,
        format!("{name}: Maps/Big.umap. The owner's local edits are kept but may conflict on push.")
    );
    assert_eq!(
        (spec.tone, spec.reason, spec.confirm_label.as_str()),
        (ConfirmTone::Danger, ReasonReq::Optional, "Force unlock")
    );
    let impact: Vec<_> = spec
        .impact
        .iter()
        .map(|(k, c)| (k.as_str(), c.value.as_str()))
        .collect();
    assert_eq!(impact, [("Owner", "p1"), ("Branch", "main"), ("Held for", "20 d ago")]);
    assert_eq!(
        spec.impact[0].1.label,
        Some(EntityRef {
            kind: "user".into(),
            id: "p1".into()
        })
    );
    assert_eq!(
        (spec.impact[2].1.more[0].value.as_str(), spec.impact[2].1.more[0].tone),
        ("stale", Some(Tone::Warn))
    );
    let e = admin
        .prepare(prep(FORCE_UNLOCK, None, Some(&gone)))
        .await
        .expect_err("released");
    assert_eq!((e.status, e.msg.as_str()), (Status::NotFound, ALREADY_RELEASED));

    let unlock = |action: &str, entity: Option<EntityRef>, item: &str| InvokeCall {
        entity,
        item: Some(item.to_string()),
        ..call(action, &[])
    };
    let sent = admin
        .invoke(unlock(REPO_FORCE_UNLOCK, Some(repo_ref(&g)), &item))
        .await
        .unwrap();
    let InvokeOutcome::Ok { message, .. } = sent else {
        panic!("{sent:?}")
    };
    assert!(message.starts_with("Unlock sent for Maps/Big.umap"), "{message}");
    {
        let state = fake.state.lock().unwrap();
        let resource = &state.unlocked[0][0];
        assert_eq!(state.unlocked.len(), 1);
        assert_eq!(
            (&resource.branch[..], &resource.hash[..], resource.description.as_str()),
            (&[1; 16][..], &[1][..], "Maps/Big.umap")
        );
    }
    let unlocks: Vec<_> = fake.seen().into_iter().filter(|s| s.method == "Unlock").collect();
    assert_eq!(
        unlocks[0].partition.as_deref(),
        Some(&g[..]),
        "partitioned by the repository"
    );

    let missing = admin.invoke(unlock(FORCE_UNLOCK, None, &gone)).await.unwrap();
    assert_eq!(
        missing,
        InvokeOutcome::NoOp {
            message: ALREADY_RELEASED.into()
        }
    );
    for (what, entity, item) in [
        ("another repository's lock", Some(repo_ref(&h)), item.as_str()),
        ("a malformed item", None, "nope"),
    ] {
        let e = admin
            .invoke(unlock(REPO_FORCE_UNLOCK, entity.clone(), item))
            .await
            .expect_err(what);
        assert_eq!(e.status, Status::Invalid, "{what}: {e:?}");
        let e = admin
            .prepare(prep(REPO_FORCE_UNLOCK, entity, Some(item)))
            .await
            .expect_err(what);
        assert_eq!(e.status, Status::Invalid, "{what}: {e:?}");
    }
    assert_eq!(
        fake.state.lock().unwrap().unlocked.len(),
        1,
        "none of these calls loreserver"
    );

    fake.state.lock().unwrap().unlock_missing = true;
    let released = admin.invoke(unlock(FORCE_UNLOCK, None, &item)).await.unwrap();
    assert_eq!(
        released,
        InvokeOutcome::NoOp {
            message: "Maps/Big.umap was already released.".into()
        },
        "NOT_FOUND"
    );
    fake.state.lock().unwrap().deny_unlock = true;
    let e = admin
        .invoke(unlock(FORCE_UNLOCK, None, &item))
        .await
        .expect_err("PERMISSION_DENIED");
    assert_eq!(e.status, Status::Unavailable, "{e:?}");
    assert!(
        e.msg.contains("global admin role") && e.msg.contains("lore-bridge"),
        "names the role and the client: {e:?}"
    );
}

#[tokio::test]
async fn force_unlock_of_a_lock_on_a_pending_repository_reads_as_already_released() {
    let Some(pool) = migrated().await else { return };
    let inserted = Inserted::new(&pool);
    let g = fresh_id(&pool).await;
    committed(
        &inserted,
        &g,
        &format!("t9g-pending-{}", to_hex(&g)),
        false,
        &[(1, "main")],
    )
    .await;
    lock_at(&pool, &g, 1, 1, "Maps/Big.umap", "p1", "now() - interval '1 day'").await;
    let fake = FakeLore::default();
    let admin = provider_over(&fake, pool.clone()).await;
    let item = format!("{}.{}.{}", to_hex(&g), to_hex(&[1; 16]), to_hex(&[1]));

    for (action, entity) in [(FORCE_UNLOCK, None), (REPO_FORCE_UNLOCK, Some(repo_ref(&g)))] {
        let e = admin
            .prepare(prep(action, entity.clone(), Some(&item)))
            .await
            .expect_err("not granted");
        assert_eq!(
            (e.status, e.msg.as_str()),
            (Status::NotFound, ALREADY_RELEASED),
            "{action}"
        );
        let call = InvokeCall {
            entity,
            item: Some(item.clone()),
            ..call(action, &[])
        };
        let out = admin.invoke(call).await.unwrap();
        assert_eq!(
            out,
            InvokeOutcome::NoOp {
                message: ALREADY_RELEASED.into()
            },
            "{action}"
        );
    }
    assert!(
        fake.state.lock().unwrap().unlocked.is_empty(),
        "no Unlock reaches loreserver"
    );
    assert!(fake.seen().iter().all(|s| s.method != "Unlock"));
}

#[tokio::test]
async fn force_unlock_of_a_selection_sends_the_held_locks_and_counts_the_rest() {
    let Some(pool) = migrated().await else { return };
    let inserted = Inserted::new(&pool);
    let (g, h) = (fresh_id(&pool).await, fresh_id(&pool).await);
    let name = format!("t9k2-{}", to_hex(&g));
    committed(&inserted, &g, &name, true, &[(1, "main")]).await;
    committed(&inserted, &h, &format!("{name}-h"), true, &[]).await;
    lock_at(&pool, &g, 1, 1, "Maps/a.umap", "p1", "now() - interval '20 days'").await;
    lock_at(&pool, &g, 1, 2, "Maps/b.umap", "p2", "now() - interval '2 hours'").await;
    lock_at(&pool, &g, 1, 3, "Maps/c.umap", "p3", "now() - interval '3 hours'").await;
    lock_at(&pool, &h, 1, 1, "Other.umap", "p4", "now()").await;
    let fake = FakeLore::default();
    fake.state.lock().unwrap().unlock_answers = vec![
        (vec![2], tonic::Code::NotFound),
        (vec![3], tonic::Code::PermissionDenied),
    ];
    let admin = provider_over(&fake, pool.clone()).await;
    let item = |repo: &RepositoryId, hash: u8| format!("{}.{}.{}", to_hex(repo), to_hex(&[1; 16]), to_hex(&[hash]));
    let set = vec![item(&g, 3), item(&g, 9), item(&g, 1), item(&g, 2)];
    let prep_set = |action: &str, entity: Option<EntityRef>, items: Vec<String>| PrepareCall {
        items,
        ..prep(action, entity, None)
    };
    let invoke_set = |action: &str, entity: Option<EntityRef>, items: Vec<String>| InvokeCall {
        entity,
        items,
        ..call(action, &[])
    };

    for (action, entity) in [(FORCE_UNLOCK, None), (REPO_FORCE_UNLOCK, Some(repo_ref(&g)))] {
        let Then::Confirm(spec) = admin
            .prepare(prep_set(action, entity.clone(), set.clone()))
            .await
            .unwrap()
        else {
            panic!("{action}")
        };
        let labels = (spec.title.as_str(), spec.confirm_label.as_str());
        assert_eq!(labels, ("Force unlock 3 locks?", "Force unlock 3"), "{action}");
        assert_eq!(
            spec.body,
            format!("Releases the locks listed. {UNLOCK_NOTE} 1 already released."),
            "{action}"
        );
        assert_eq!(
            (spec.tone, spec.reason),
            (ConfirmTone::Danger, ReasonReq::Optional),
            "{action}"
        );
        assert_eq!(
            spec.reason_hint.as_deref(),
            Some("e.g. owner offboarded, blocking release"),
            "{action}"
        );
        let impact: Vec<_> = spec
            .impact
            .iter()
            .map(|(k, c)| {
                (
                    k.as_str(),
                    c.value.as_str(),
                    c.more.iter().map(|m| m.value.as_str()).collect::<Vec<_>>(),
                )
            })
            .collect();
        let expected = [
            (name.as_str(), "Maps/c.umap · 3 h ago", vec![]),
            (name.as_str(), "Maps/a.umap · 20 d ago", vec!["stale"]),
            (name.as_str(), "Maps/b.umap · 2 h ago", vec![]),
        ];
        assert_eq!(impact, expected, "{action}: the held ones in selection order");

        fake.state.lock().unwrap().unlocked.clear();
        let out = admin.invoke(invoke_set(action, entity, set.clone())).await.unwrap();
        let InvokeOutcome::Ok {
            message,
            reveal: None,
            redirect: None,
        } = out
        else {
            panic!("{action}: {out:?}")
        };
        let head =
            "Unlock confirmed for 1 of 4; 2 already released; 1 failed: Maps/c.umap (lorehub: the service client \
                    lore-bridge needs lorehub's global admin role to force unlock a file";
        assert!(
            message.starts_with(head),
            "{action}: the refusal keeps its role hint: {message}"
        );
        let tail = "). The table updates when the bridge next reconciles.";
        assert!(message.ends_with(tail), "{action}: {message}");
        let unlocked: Vec<Vec<u8>> = fake
            .state
            .lock()
            .unwrap()
            .unlocked
            .iter()
            .map(|r| r[0].hash.to_vec())
            .collect();
        assert_eq!(unlocked, [vec![1u8]], "{action}: only the lock loreserver accepts");
    }

    fake.state.lock().unwrap().unlocked.clear();
    let across = vec![item(&g, 1), item(&h, 1)];
    let out = admin
        .invoke(invoke_set(FORCE_UNLOCK, None, across.clone()))
        .await
        .unwrap();
    let message = "Unlock confirmed for 2 of 2. The table updates when the bridge next reconciles.";
    let sent = InvokeOutcome::Ok {
        message: message.into(),
        reveal: None,
        redirect: None,
    };
    assert_eq!(out, sent, "the page spans repositories");
    let mut partitions: Vec<Vec<u8>> = fake
        .seen()
        .into_iter()
        .filter(|s| s.method == "Unlock")
        .filter_map(|s| s.partition)
        .collect();
    partitions.dedup();
    assert!(
        partitions.contains(&g.to_vec()) && partitions.contains(&h.to_vec()),
        "each Unlock in its repository"
    );

    let over: Vec<String> = (0..=MAX_SELECTED as u8).map(|n| item(&g, n)).collect();
    fake.state.lock().unwrap().unlocked.clear();
    for (what, entity, items) in [
        ("another repository's lock on the tab", Some(repo_ref(&g)), across),
        ("over the cap", None, over),
        ("a malformed item", None, vec![item(&g, 1), "nope".into()]),
        ("neither an item nor a selection", None, Vec::new()),
    ] {
        let action = if entity.is_some() {
            REPO_FORCE_UNLOCK
        } else {
            FORCE_UNLOCK
        };
        let e = admin
            .prepare(prep_set(action, entity.clone(), items.clone()))
            .await
            .expect_err(what);
        assert_eq!(e.status, Status::Invalid, "{what}: {e:?}");
        let e = admin.invoke(invoke_set(action, entity, items)).await.expect_err(what);
        assert_eq!(e.status, Status::Invalid, "{what}: {e:?}");
    }
    let both = InvokeCall {
        item: Some(item(&g, 1)),
        ..invoke_set(FORCE_UNLOCK, None, vec![item(&g, 2), item(&g, 3)])
    };
    assert_eq!(admin.invoke(both).await.expect_err("both").status, Status::Invalid);
    assert!(
        fake.state.lock().unwrap().unlocked.is_empty(),
        "none of these calls loreserver"
    );

    let gone = vec![item(&g, 8), item(&g, 9)];
    let e = admin
        .prepare(prep_set(FORCE_UNLOCK, None, gone.clone()))
        .await
        .expect_err("all released");
    assert_eq!((e.status, e.msg.as_str()), (Status::NotFound, ALL_RELEASED));
    let out = admin.invoke(invoke_set(FORCE_UNLOCK, None, gone)).await.unwrap();
    assert_eq!(
        out,
        InvokeOutcome::NoOp {
            message: ALL_RELEASED.into()
        }
    );

    let one = Some(item(&g, 1));
    let single = admin.prepare(prep(FORCE_UNLOCK, None, one.as_deref())).await.unwrap();
    let selected = admin
        .prepare(prep_set(FORCE_UNLOCK, None, vec![item(&g, 1)]))
        .await
        .unwrap();
    assert_eq!(selected, single, "a selection of one prepares as its row");
    let single = admin
        .invoke(InvokeCall {
            item: one,
            ..call(FORCE_UNLOCK, &[])
        })
        .await
        .unwrap();
    let selected = admin
        .invoke(invoke_set(FORCE_UNLOCK, None, vec![item(&g, 1)]))
        .await
        .unwrap();
    assert_eq!(selected, single, "a selection of one answers as its row");
    assert_eq!(fake.state.lock().unwrap().unlocked.len(), 2);

    fake.state.lock().unwrap().deny_unlock = true;
    let denied = vec![item(&g, 1), item(&g, 9), item(&g, 2)];
    let e = admin
        .invoke(invoke_set(FORCE_UNLOCK, None, denied))
        .await
        .expect_err("denied");
    assert_eq!(e.status, Status::Unavailable, "every send failed: {e:?}");
    assert!(
        e.msg.contains("global admin role"),
        "the first refusal keeps its role hint: {e:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_selection_unlocks_eight_at_a_time_and_tells_unanswered_from_never_started_at_the_deadline() {
    let locks: Vec<LockRow> = (0..10)
        .map(|n| a_lock(n, &format!("f{n}"), None, Some(60), false))
        .collect();
    let no_refusal = |_: &anyhow::Error| None::<Error>;
    let started = std::sync::atomic::AtomicUsize::new(0);
    let hang = |_: &LockRow| async {
        started.fetch_add(1, Ordering::SeqCst);
        std::future::pending::<anyhow::Result<()>>().await
    };
    let at = tokio::time::Instant::now();
    let results = unlock_within(&locks, at + UNLOCK_BUDGET, hang, no_refusal).await;
    assert_eq!(at.elapsed(), UNLOCK_BUDGET);
    assert_eq!(
        started.load(Ordering::SeqCst),
        UNLOCK_CONCURRENCY,
        "the rest never start"
    );
    let kinds: Vec<_> = results
        .iter()
        .map(|(_, r)| matches!(r, UnlockResult::Unknown))
        .collect();
    assert_eq!(
        kinds,
        [[true; 8].as_slice(), &[false; 2]].concat(),
        "the started ones are unknown: {results:?}"
    );
    assert!(
        results[8..].iter().all(|(_, r)| matches!(r, UnlockResult::NotSent)),
        "{results:?}"
    );
    let e = bulk_unlock_outcome(11, 1, results).expect_err("nothing answered");
    let message = "lorehub: no Unlock confirmed for 11; 1 already released; \
                   8 no answer within 8 s, outcome unknown: f0, f1, f2, f3, f4, f5, f6, f7; 2 not sent: f8, f9.";
    assert_eq!((e.status, e.msg.as_str()), (Status::Unavailable, message));

    let first_hangs = |lock: &LockRow| {
        let hang = lock.hash == [0];
        async move {
            if hang {
                std::future::pending::<()>().await;
            }
            Ok(())
        }
    };
    let deadline = tokio::time::Instant::now() + UNLOCK_BUDGET;
    let results = unlock_within(&locks, deadline, first_hangs, no_refusal).await;
    assert!(matches!(results[0].1, UnlockResult::Unknown), "{results:?}");
    assert!(
        results[1..].iter().all(|(_, r)| matches!(r, UnlockResult::Sent)),
        "{results:?}"
    );
    let message = "Unlock confirmed for 9 of 11; 1 already released; 1 no answer within 8 s, outcome unknown: f0. \
                   The table updates when the bridge next reconciles.";
    let out = bulk_unlock_outcome(11, 1, results).unwrap();
    assert_eq!(
        out,
        InvokeOutcome::Ok {
            message: message.into(),
            reveal: None,
            redirect: None
        }
    );

    let e = bulk_unlock_outcome(
        2,
        0,
        vec![("a".into(), UnlockResult::NotSent), ("b".into(), UnlockResult::NotSent)],
    )
    .expect_err("nothing sent");
    let not_sent = "lorehub: no Unlock confirmed for 2; 2 not sent: a, b.";
    assert_eq!((e.status, e.msg.as_str()), (Status::Unavailable, not_sent));
    let refused = vec![
        ("a".into(), UnlockResult::Released),
        ("b".into(), UnlockResult::Refused(Error::invalid("bad"))),
    ];
    assert_eq!(
        bulk_unlock_outcome(3, 1, refused).expect_err("refused").msg,
        "bad",
        "the first refusal"
    );
    let refused_late = vec![
        ("a".into(), UnlockResult::Released),
        ("b".into(), UnlockResult::Refused(Error::invalid("bad"))),
        ("c".into(), UnlockResult::NotSent),
    ];
    let e = bulk_unlock_outcome(4, 1, refused_late).expect_err("refused and not sent");
    assert_eq!(
        e.msg,
        "lorehub: no Unlock confirmed for 4; 2 already released; 1 failed: b (bad); 1 not sent: c."
    );
    let refused_twice = vec![
        ("b".into(), UnlockResult::Refused(Error::invalid("bad"))),
        ("c".into(), UnlockResult::Refused(Error::invalid("worse"))),
        ("d".into(), UnlockResult::NotSent),
    ];
    let e = bulk_unlock_outcome(3, 0, refused_twice).expect_err("two refused and not sent");
    assert_eq!(
        e.msg,
        "lorehub: no Unlock confirmed for 3; 2 failed: b, c (first: bad); 1 not sent: d."
    );
    let released = bulk_unlock_outcome(2, 1, vec![("a".into(), UnlockResult::Released)]).unwrap();
    assert_eq!(
        released,
        InvokeOutcome::NoOp {
            message: ALL_RELEASED.into()
        }
    );
}

fn access_row(p: Principal, role: &str, actions: &[&str]) -> AccessRow {
    AccessRow {
        principal: p,
        role: role.into(),
        actions: actions.iter().map(|a| a.to_string()).collect(),
    }
}

fn role_info(name: &str, actions: &[&str]) -> RoleInfo {
    RoleInfo {
        name: name.into(),
        actions: strings(actions),
    }
}

#[test]
fn the_access_table_draws_holder_role_and_actions_and_binds_each_row_to_its_holder() {
    let rows = vec![
        access_row(client("bridge"), "admin", &["read", "write"]),
        access_row(user("p1"), "creator", &["read"]),
        access_row(user("p2"), "custom", &[]),
    ];
    let body = access_body(rows, 3, None);
    assert_eq!(body.meta, None, "no global-role legend");
    let t = table(&body);
    let labels: Vec<_> = t.columns.iter().map(|c| (c.label.as_str(), c.kind, c.wrap)).collect();
    assert_eq!(
        labels,
        [
            ("User", CellKind::User, false),
            ("Role", CellKind::Label, false),
            ("Actions", CellKind::Ref, true)
        ]
    );
    assert_eq!(
        (t.page.total, t.page.next_cursor.as_deref(), t.selectable),
        (Some(3), None, false)
    );
    assert_eq!(t.item_noun.as_ref().map(|n| n.of(2)), Some("users"));

    let bridge = &t.rows[0];
    let bridge_ref = EntityRef {
        kind: CLIENT_KIND.into(),
        id: "bridge".into(),
    };
    assert_eq!(bridge.cells[0].label, Some(bridge_ref), "a client by name");
    assert_eq!((bridge.cells[0].kind, &bridge.cells[0].link), (CellKind::Text, &None));
    assert_eq!(
        (bridge.cells[1].kind, bridge.cells[1].value.as_str()),
        (CellKind::Label, "Admin")
    );
    let actions = &bridge.cells[2];
    assert_eq!(
        (actions.kind, actions.value.as_str(), actions.row),
        (CellKind::Ref, "read", true)
    );
    let more: Vec<_> = bridge.cells[2]
        .more
        .iter()
        .map(|c| (c.kind, c.value.as_str()))
        .collect();
    assert_eq!(more, [(CellKind::Ref, "write")]);
    assert_eq!(bridge.item.as_deref(), Some("admin client:bridge"));
    assert_eq!(bridge.actions, [ACCESS_CHANGE, ACCESS_REMOVE]);

    let p1 = &t.rows[1].cells;
    assert_eq!((p1[0].kind, p1[0].value.as_str()), (CellKind::User, "p1"));
    assert_eq!(
        p1[0].label,
        Some(EntityRef {
            kind: USER_KIND.into(),
            id: "p1".into()
        }),
        "a user by name"
    );
    assert_eq!(p1[1].value, "Admin (creator)");
    assert_eq!(t.rows[1].item.as_deref(), Some("creator user:p1"));
    let p2 = &t.rows[2].cells;
    assert_eq!(
        (p2[1].value.as_str(), p2[2].kind, p2[2].value.as_str()),
        ("Custom", CellKind::Text, NO_ACCESS)
    );
    assert!(
        t.rows.iter().all(|r| r.cells.iter().all(|c| c.link.is_none())),
        "no link to authz's page"
    );
}

#[test]
fn an_access_cursor_and_item_round_trip_and_a_hand_edited_one_is_invalid() {
    assert_eq!(
        parse_access_cursor(&access_cursor_of(&client("a:b"))).unwrap(),
        ("client".into(), "a:b".into())
    );
    assert_eq!(
        parse_access_cursor(&access_cursor_of(&user("p1"))).unwrap(),
        ("user".into(), "p1".into())
    );
    for raw in ["", "user", "user:", "player:p1", "p1"] {
        assert_eq!(parse_access_cursor(raw).unwrap_err().status, Status::Invalid, "{raw:?}");
    }
    assert_eq!(
        parse_access_item(Some(&access_item("lead", &client("a:b")))).unwrap(),
        ("lead".into(), client("a:b"))
    );
    let item = access_item("viewer", &user("p1"));
    assert_eq!(parse_access_item(Some(&item)).unwrap(), ("viewer".into(), user("p1")));
    for raw in [
        None,
        Some(""),
        Some("viewer"),
        Some(" user:p1"),
        Some("viewer user:"),
        Some("viewer player:p1"),
    ] {
        assert_eq!(parse_access_item(raw).unwrap_err().status, Status::Invalid, "{raw:?}");
    }
}

#[test]
fn the_access_tab_declares_its_table_add_user_and_the_row_actions_and_no_authz_link() {
    let m = manifest();
    let c = m
        .contributions
        .iter()
        .find(|c| c.id == REPO_ACCESS)
        .expect("the Access table");
    let tab = Point::EntityTab {
        kind: KIND.into(),
        tab: TAB_ACCESS.into(),
        tab_label: "Access".into(),
        columns: 1,
        params: Vec::new(),
    };
    assert_eq!(c.point, tab);
    assert_eq!(
        (c.title.as_str(), c.deadline_ms, c.min_role),
        ("Who can access this repository", ACCESS_DEADLINE_MS, Role::Viewer)
    );
    let counted = m
        .contributions
        .iter()
        .any(|c| matches!(&c.point, Point::EntityTabCount { tab, .. } if tab == TAB_ACCESS));
    assert!(!counted, "the Access tab has no count");
    let at = |point: ActionPoint| -> Vec<&str> {
        m.actions
            .iter()
            .filter(|a| a.point == point)
            .map(|a| a.id.as_str())
            .collect()
    };
    assert_eq!(
        at(ActionPoint::PanelTool(REPO_ACCESS.into())),
        [ACCESS_ADD],
        "Add User is the only tool"
    );
    assert_eq!(
        at(ActionPoint::TableRow(REPO_ACCESS.into())),
        [ACCESS_CHANGE, ACCESS_REMOVE]
    );
    let shape = |id: &str| {
        let a = m.actions.iter().find(|a| a.id == id).unwrap();
        (
            a.label.as_str(),
            a.min_role,
            a.danger,
            a.when_empty,
            a.prepare,
            a.implemented,
            a.multi,
        )
    };
    assert_eq!(
        shape(ACCESS_ADD),
        ("Add User…", Role::Operator, false, true, true, true, false)
    );
    assert_eq!(
        shape(ACCESS_CHANGE),
        ("Change role…", Role::Operator, false, false, true, true, false)
    );
    assert_eq!(
        shape(ACCESS_REMOVE),
        ("Remove", Role::Operator, true, false, true, true, false)
    );
    let linked = m
        .actions
        .iter()
        .any(|a| matches!(&a.then, Then::Link(Link::EntityTab { entity, .. }) if entity.kind == "authzkind"));
    assert!(!linked, "no link to authz's Grants tab");
}

#[test]
fn the_offered_roles_are_the_presets_in_order_then_the_rest_without_repo_creator_or_public_viewer() {
    let all = [
        "admin",
        "creator",
        "custom",
        "developer",
        "lead",
        "public-viewer",
        "repo-creator",
        "reviewer",
        "viewer",
    ];
    let offered: Vec<String> = offered(all.iter().map(|n| role_info(n, &[])).collect())
        .into_iter()
        .map(|r| r.name)
        .collect();
    assert_eq!(
        offered,
        ["viewer", "reviewer", "developer", "lead", "admin", "creator", "custom"]
    );
    let labels: Vec<String> = offered.iter().map(|n| role_label(n)).collect();
    assert_eq!(
        labels,
        [
            "Viewer",
            "Reviewer",
            "Developer",
            "Lead",
            "Admin",
            "Admin (creator)",
            "Custom"
        ]
    );
    let roles: Vec<RoleInfo> = offered.iter().map(|n| role_info(n, &[])).collect();
    assert_eq!(chosen_role(&roles, "Admin (creator)").as_deref(), Some("creator"));
    for label in ["admin", "Repo-creator", "Public-viewer", "Owner", ""] {
        assert_eq!(chosen_role(&roles, label), None, "{label:?}");
    }
}

/// authz and accounts over fixed data: `grants` per resource and principal, `roles` the kind's
/// roles, `names` a name per principal id. `holders` answers two rows a page, so a reader must
/// follow `next`; with `down` set every authz read is Unavailable, with `roles_down` only `roles`,
/// with `names_down` every user lookup, with `refuse` every write answers it. Writes are
/// recorded in `writes`, and the checked ones also in `held`, which the next checked write reads
/// over `grants`, as authz checks the role it holds.
#[derive(Default)]
struct RoleAuthz {
    grants: Vec<(String, Principal, String)>,
    roles: Vec<(String, Vec<String>)>,
    names: HashMap<String, String>,
    down: bool,
    roles_down: bool,
    names_down: bool,
    refuse: Option<Error>,
    writes: Mutex<Vec<String>>,
    held: Mutex<Vec<(String, String, Option<String>)>>,
    /// Each principal's global role on lorehub before any checked global write, read over `held`
    /// under [`GLOBAL`].
    globals: Vec<(Principal, String)>,
}

/// The `held` key of a principal's global role, which no resource of the tests names.
const GLOBAL: &str = "<global>";

impl RoleAuthz {
    fn check(&self, kind: &str) -> Result<(), Error> {
        assert_eq!(kind, crate::catalog::KIND);
        if self.down {
            return Err(Error::unavailable("authz unreachable"));
        }
        Ok(())
    }

    fn write(&self, what: String) -> Result<(), Error> {
        if let Some(e) = &self.refuse {
            return Err(e.clone());
        }
        self.writes.lock().unwrap().push(what);
        Ok(())
    }

    fn writes(&self) -> Vec<String> {
        self.writes.lock().unwrap().clone()
    }

    /// The role `p` holds on `resource`: the last checked write's, else the one in `grants`; on
    /// [`GLOBAL`], else the one in `globals`.
    fn role_of(&self, resource: &str, p: &Principal) -> Option<String> {
        let who = access_cursor_of(p);
        let held = self.held.lock().unwrap();
        if let Some((_, _, role)) = held.iter().rev().find(|(r, w, _)| r == resource && *w == who) {
            return role.clone();
        }
        if resource == GLOBAL {
            let global = self.globals.iter().find(|(g, _)| access_cursor_of(g) == who);
            return global.map(|(_, role)| role.clone());
        }
        let granted = self
            .grants
            .iter()
            .find(|(r, g, _)| r == resource && access_cursor_of(g) == who);
        granted.map(|(_, _, role)| role.clone())
    }

    /// A checked write: refused as `refuse` says, then Conflict `code` unless `p` holds `expected`
    /// on `resource`, else recorded with `p`'s new role `now`.
    fn checked(
        &self,
        resource: &str,
        p: &Principal,
        expected: Option<&str>,
        code: &str,
        now: Option<String>,
        what: String,
    ) -> Result<(), Error> {
        if let Some(e) = &self.refuse {
            return Err(e.clone());
        }
        let held = self.role_of(resource, p);
        if held.as_deref() != expected {
            // As authz: any other held role, or none, is refused, even the one asked for.
            return Err(Error::conflict(code));
        }
        self.held
            .lock()
            .unwrap()
            .push((resource.to_string(), access_cursor_of(p), now));
        self.write(what)
    }
}

fn two_a_page(all: Vec<Holder>, cursor: Option<String>) -> HoldersPage {
    let start: usize = cursor.map(|c| c.parse().unwrap()).unwrap_or(0);
    let end = (start + 2).min(all.len());
    HoldersPage {
        holders: all[start..end].to_vec(),
        next: (end < all.len()).then(|| end.to_string()),
    }
}

#[async_trait]
impl AuthzQuery for RoleAuthz {
    async fn actions(&self, _: Principal, _: String, _: Option<String>) -> Result<Actions, Error> {
        unreachable!("the Access tab reads the role's actions from roles")
    }

    async fn resources_for(
        &self,
        _: Principal,
        _: String,
        _: String,
        _: Option<String>,
        _: u32,
    ) -> Result<Resources, Error> {
        unreachable!("the Access tab asks for no resources")
    }

    async fn holders(
        &self,
        kind: String,
        resource: String,
        cursor: Option<String>,
        limit: u32,
    ) -> Result<HoldersPage, Error> {
        self.check(&kind)?;
        assert_eq!(limit, authzapi::MAX_PAGE_LIMIT);
        let all = self
            .grants
            .iter()
            .filter(|(r, _, _)| *r == resource)
            .map(|(_, p, role)| Holder {
                principal: p.clone(),
                role: role.clone(),
                global: false,
            })
            .collect();
        Ok(two_a_page(all, cursor))
    }

    async fn roles(&self, kind: String) -> Result<Vec<RoleInfo>, Error> {
        self.check(&kind)?;
        if self.roles_down {
            return Err(Error::unavailable("authz unreachable"));
        }
        Ok(self
            .roles
            .iter()
            .map(|(name, actions)| RoleInfo {
                name: name.clone(),
                actions: actions.clone(),
            })
            .collect())
    }

    async fn holders_of_kind(&self, _: String, _: Option<String>, _: u32) -> Result<HoldersPage, Error> {
        unreachable!("the Access tab reads no global role")
    }

    /// As authz: the principal's global role on the kind, the last checked global write's.
    async fn global_role(&self, principal: Principal, kind: String) -> Result<Option<String>, Error> {
        self.check(&kind)?;
        Ok(self.role_of(GLOBAL, &principal))
    }

    /// As authz: the principal's grants by resource, bytewise, a page after `cursor`'s resource;
    /// two a page, so a caller must follow `next`.
    async fn grants_of(
        &self,
        principal: Principal,
        kind: String,
        cursor: Option<String>,
        limit: u32,
    ) -> Result<authzapi::GrantsPage, Error> {
        self.check(&kind)?;
        assert_eq!(limit, authzapi::MAX_PAGE_LIMIT);
        let who = access_cursor_of(&principal);
        let mut held: Vec<authzapi::Grant> = self
            .grants
            .iter()
            .filter(|(r, p, _)| access_cursor_of(p) == who && cursor.as_ref().is_none_or(|c| r > c))
            .map(|(resource, _, role)| authzapi::Grant {
                resource: resource.clone(),
                role: role.clone(),
            })
            .collect();
        held.sort_by(|a, b| a.resource.cmp(&b.resource));
        let next = (held.len() > 2).then(|| held[1].resource.clone());
        held.truncate(2);
        Ok(authzapi::GrantsPage { grants: held, next })
    }

    async fn resource_access(&self, _: Principal, _: String) -> Result<ResourceAccess, Error> {
        unreachable!("the Access tab asks for no resource access")
    }

    async fn audience_access(&self, _: Principal, _: String) -> Result<ResourceAccess, Error> {
        unreachable!("the Access tab asks for no audience access")
    }
}

#[async_trait]
impl AuthzWrite for RoleAuthz {
    async fn grant(&self, _: String, _: String, _: Principal, _: String) -> Result<(), Error> {
        unreachable!("the Access tab writes only checked grants")
    }

    async fn revoke(&self, _: String, _: String, _: Principal) -> Result<(), Error> {
        unreachable!("the Access tab writes only checked revokes")
    }

    /// As authz, strictly: None meeting any global role is `ALREADY_GRANTED`, `Some(r)` meeting
    /// another one, or none, `GRANT_CHANGED`.
    async fn grant_global_checked(
        &self,
        kind: String,
        principal: Principal,
        expected: Option<String>,
        role: String,
    ) -> Result<(), Error> {
        assert_eq!(kind, crate::catalog::KIND);
        let code = if expected.is_none() {
            authzapi::ALREADY_GRANTED
        } else {
            authzapi::GRANT_CHANGED
        };
        let what = format!("grant-global {} {role}", access_cursor_of(&principal));
        self.checked(GLOBAL, &principal, expected.as_deref(), code, Some(role), what)
    }

    /// As authz: only while the global role is `shown`, else `GRANT_CHANGED`.
    async fn revoke_global_checked(&self, kind: String, principal: Principal, shown: String) -> Result<(), Error> {
        assert_eq!(kind, crate::catalog::KIND);
        let what = format!("revoke-global {}", access_cursor_of(&principal));
        self.checked(GLOBAL, &principal, Some(&shown), authzapi::GRANT_CHANGED, None, what)
    }

    async fn grant_creator(&self, _: String, _: String, _: Principal) -> Result<(), Error> {
        unreachable!("the Access tab gives no creator grant")
    }

    async fn grant_checked(
        &self,
        kind: String,
        resource: String,
        principal: Principal,
        expected: Option<String>,
        role: String,
        _: Option<String>,
    ) -> Result<(), Error> {
        assert_eq!(kind, crate::catalog::KIND);
        let code = if expected.is_none() {
            authzapi::ALREADY_GRANTED
        } else {
            authzapi::GRANT_CHANGED
        };
        let what = format!("grant {resource} {} {role}", access_cursor_of(&principal));
        self.checked(&resource, &principal, expected.as_deref(), code, Some(role), what)
    }

    async fn revoke_checked(
        &self,
        kind: String,
        resource: String,
        principal: Principal,
        shown: String,
        _: Option<String>,
    ) -> Result<(), Error> {
        assert_eq!(kind, crate::catalog::KIND);
        let what = format!("revoke {resource} {}", access_cursor_of(&principal));
        self.checked(&resource, &principal, Some(&shown), authzapi::GRANT_CHANGED, None, what)
    }

    async fn drop_resource(&self, _: String, _: String) -> Result<(), Error> {
        unreachable!("the Access tab drops no resource")
    }
}

#[async_trait]
impl Directory for RoleAuthz {
    async fn users_by_id(&self, ids: Vec<String>) -> Result<Vec<UserSummary>, Error> {
        if self.names_down {
            return Err(Error::unavailable("accounts unreachable"));
        }
        let known = ids
            .into_iter()
            .filter_map(|id| self.names.get(&id).map(|handle| (id, handle.clone())));
        Ok(known
            .map(|(user_id, handle)| UserSummary {
                user_id,
                handle,
                ..UserSummary::default()
            })
            .collect())
    }

    async fn find_by_handle(&self, _: String) -> Result<Option<UserSummary>, Error> {
        unreachable!("the Access tab finds no handle")
    }
}

#[async_trait]
impl ClientDirectory for RoleAuthz {
    async fn find_client(&self, client_id: String) -> Result<Option<accountsapi::ClientSummary>, Error> {
        let name = self.names.get(&client_id).cloned();
        Ok(name.map(|display_name| accountsapi::ClientSummary {
            client_id,
            display_name,
            confidential: true,
        }))
    }
}

/// The Access tab's handles, all of them `authz`.
fn access_over(authz: Arc<RoleAuthz>) -> AccessDeps {
    AccessDeps {
        query: authz.clone(),
        write: authz.clone(),
        users: authz.clone(),
        clients: authz,
    }
}

fn access_rows(body: &PanelBody) -> Vec<(String, String, Vec<String>)> {
    table(body)
        .rows
        .iter()
        .map(|r| {
            let c = &r.cells;
            let actions = std::iter::once(&c[2])
                .chain(&c[2].more)
                .map(|x| x.value.clone())
                .collect();
            (c[0].value.clone(), c[1].value.clone(), actions)
        })
        .collect()
}

fn strings(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

/// The roles lorehub declares, as authz lists them by name, plus authz's creator with the full catalog.
fn lore_roles() -> Vec<(String, Vec<String>)> {
    let mut roles: Vec<(String, Vec<String>)> = PRESET_ROLES
        .iter()
        .map(|(name, actions)| (name.to_string(), strings(actions)))
        .collect();
    roles.push(("creator".to_string(), strings(&ACTIONS)));
    roles.push(("repo-creator".to_string(), strings(&[CREATE_REPO])));
    roles.push(("public-viewer".to_string(), strings(&["read", "presign"])));
    roles.sort();
    roles
}

#[tokio::test]
async fn the_access_tab_lists_the_repository_holders_with_their_role_and_its_actions() {
    let Some(pool) = migrated().await else { return };
    let inserted = Inserted::new(&pool);
    let (g, p, unknown) = (fresh_id(&pool).await, fresh_id(&pool).await, fresh_id(&pool).await);
    committed(&inserted, &g, &format!("t9h-{}", to_hex(&g)), true, &[]).await;
    committed(&inserted, &p, &format!("t9h-{}-p", to_hex(&g)), false, &[]).await;
    let (r, elsewhere) = (to_hex(&g), to_hex(&unknown));
    let mut grants = vec![
        (r.clone(), client("bridge"), "creator".to_string()),
        (r.clone(), user("p1"), "developer".to_string()),
        (r.clone(), user("p2"), "gone".to_string()),
        (elsewhere, user("p4"), "admin".to_string()),
    ];
    grants.extend((0..26).map(|i| (r.clone(), user(&format!("q{i:02}")), "viewer".to_string())));
    let authz = Arc::new(RoleAuthz {
        grants,
        roles: lore_roles(),
        ..RoleAuthz::default()
    });
    let admin = LorehubAdmin::new(pool.clone(), access_over(authz.clone()), None, None, None);

    let first = admin.panel(on(&g, REPO_ACCESS)).await.unwrap();
    let shown = access_rows(&first);
    let all: Vec<&str> = ACTIONS.iter().copied().filter(|a| *a != CREATE_REPO).collect();
    let row = |who: &str, role: &str, actions: &[&str]| (who.to_string(), role.to_string(), strings(actions));
    assert_eq!(
        shown[..4],
        [
            row("bridge", "Admin (creator)", &all),
            row("p1", "Developer", &["read", "presign", "write", "review"]),
            row("p2", "Gone", &[NO_ACCESS]),
            row("q00", "Viewer", &["read", "presign"]),
        ],
        "clients first, then users by id; a grant elsewhere is no row"
    );
    let t = table(&first);
    assert_eq!((t.rows.len(), t.page.total), (PAGE_SIZE, Some(29)));
    assert_eq!(t.page.next_cursor.as_deref(), Some("user:q21"));

    let rest = admin
        .panel(PanelQuery {
            cursor: t.page.next_cursor.clone(),
            ..on(&g, REPO_ACCESS)
        })
        .await
        .unwrap();
    let names: Vec<String> = access_rows(&rest).into_iter().map(|r| r.0).collect();
    assert_eq!(names, ["q22", "q23", "q24", "q25"]);
    assert_eq!(
        (table(&rest).page.next_cursor.as_deref(), table(&rest).page.total),
        (None, Some(29))
    );

    let bad = admin
        .panel(PanelQuery {
            cursor: Some("q20".into()),
            ..on(&g, REPO_ACCESS)
        })
        .await
        .unwrap_err();
    assert_eq!(bad.status, Status::Invalid);
    for (what, id) in [("unknown", &unknown), ("pending", &p)] {
        let e = admin.panel(on(id, REPO_ACCESS)).await.expect_err(what);
        assert_eq!(e.status, Status::NotFound, "{what}: {e:?}");
    }
    let downs = [
        RoleAuthz {
            down: true,
            ..RoleAuthz::default()
        },
        RoleAuthz {
            roles_down: true,
            ..RoleAuthz::default()
        },
    ];
    for authz in downs {
        let down = LorehubAdmin::new(pool.clone(), access_over(Arc::new(authz)), None, None, None);
        let e = down.panel(on(&g, REPO_ACCESS)).await.expect_err("authz is down");
        assert_eq!(
            e.status,
            Status::Unavailable,
            "an unreachable authz never reads as no holders"
        );
    }
}

#[tokio::test]
async fn add_change_and_remove_write_the_repository_grant_through_authz_with_no_loreserver() {
    let Some(pool) = migrated().await else { return };
    let inserted = Inserted::new(&pool);
    let (g, p) = (fresh_id(&pool).await, fresh_id(&pool).await);
    let name = format!("t9a-{}", to_hex(&g));
    committed(&inserted, &g, &name, true, &[]).await;
    committed(&inserted, &p, &format!("{name}-p"), false, &[]).await;
    let r = to_hex(&g);
    let names = [("p1", "Ann#0001"), ("bridge", "Bridge service")];
    let authz = Arc::new(RoleAuthz {
        grants: vec![
            (r.clone(), user("p1"), "viewer".into()),
            (r.clone(), client("bridge"), "creator".into()),
        ],
        roles: lore_roles(),
        names: names.iter().map(|(id, n)| (id.to_string(), n.to_string())).collect(),
        ..RoleAuthz::default()
    });
    // No bridge: `self.lore()` answers Unavailable, so these must run before it.
    let admin = LorehubAdmin::new(pool.clone(), access_over(authz.clone()), None, None, None);
    let entity = Some(repo_ref(&g));
    let act = |action: &str, item: Option<&str>, input: &[(&str, &str)]| InvokeCall {
        entity: entity.clone(),
        item: item.map(Into::into),
        ..call(action, input)
    };
    let options = strings(&["Viewer", "Reviewer", "Developer", "Lead", "Admin", "Admin (creator)"]);

    let Then::Form(add) = admin.prepare(prep(ACCESS_ADD, entity.clone(), None)).await.unwrap() else {
        panic!("a form")
    };
    assert_eq!(add.title, Some(format!("Add a user to {name}")));
    let fields: Vec<_> = add
        .fields
        .iter()
        .map(|f| (f.key.as_str(), f.kind.clone(), f.required))
        .collect();
    assert_eq!(
        fields,
        [
            (FIELD_USER, FieldKind::Ref(USER_KIND.into()), true),
            (FIELD_ROLE, FieldKind::Enum(options.clone()), true),
        ],
        "a user picked by name and the offered roles, no repo-creator"
    );
    let added = admin
        .invoke(act(ACCESS_ADD, None, &[(FIELD_USER, "p9"), (FIELD_ROLE, "Developer")]))
        .await
        .unwrap();
    assert!(matches!(added, InvokeOutcome::Ok { .. }), "{added:?}");
    assert_eq!(authz.writes(), [format!("grant {r} user:p9 developer")]);
    for role in ["Owner", "Repo-creator", "Public-viewer", "developer", ""] {
        let refused = admin
            .invoke(act(ACCESS_ADD, None, &[(FIELD_USER, "p9"), (FIELD_ROLE, role)]))
            .await
            .unwrap();
        assert_eq!(refused, errors(&[(FIELD_ROLE, NOT_A_ROLE)]), "{role:?}");
    }
    let nobody = admin
        .invoke(act(ACCESS_ADD, None, &[(FIELD_ROLE, "Viewer")]))
        .await
        .unwrap();
    assert_eq!(nobody, errors(&[(FIELD_USER, REQUIRED)]));
    assert_eq!(authz.writes().len(), 1, "a refused form writes nothing");

    let p1 = access_item("viewer", &user("p1"));
    let Then::Form(change) = admin
        .prepare(prep(ACCESS_CHANGE, entity.clone(), Some(&p1)))
        .await
        .unwrap()
    else {
        panic!("a form")
    };
    assert_eq!(change.title, Some(format!("Change the role of Ann#0001 on {name}")));
    assert_eq!(change.fields.len(), 1);
    let role = &change.fields[0];
    assert_eq!(
        (&role.kind, role.default.as_deref()),
        (&FieldKind::Enum(options), Some("Viewer"))
    );
    let bridge = access_item("creator", &client("bridge"));
    let Then::Form(of_client) = admin
        .prepare(prep(ACCESS_CHANGE, entity.clone(), Some(&bridge)))
        .await
        .unwrap()
    else {
        panic!("a form")
    };
    assert_eq!(
        of_client.title,
        Some(format!("Change the role of Bridge service on {name}")),
        "a client by name"
    );
    assert!(form_spec_errors(&change).is_empty(), "{:?}", form_spec_errors(&change));
    for held in ["repo-creator", "gone"] {
        let item = access_item(held, &user("p1"));
        let Then::Form(form) = admin
            .prepare(prep(ACCESS_CHANGE, entity.clone(), Some(&item)))
            .await
            .unwrap()
        else {
            panic!("a form")
        };
        assert!(
            form_spec_errors(&form).is_empty(),
            "{held}: {:?}",
            form_spec_errors(&form)
        );
        assert_eq!(
            form.fields[0].default, None,
            "{held} is not offered, so it is no default"
        );
    }
    let gone = access_item("viewer", &user("p8"));
    let Then::Confirm(remove_gone) = admin
        .prepare(prep(ACCESS_REMOVE, entity.clone(), Some(&gone)))
        .await
        .unwrap()
    else {
        panic!("a confirm")
    };
    assert_eq!(
        remove_gone.title,
        format!("Remove {UNKNOWN_USER_NAME} from {name}?"),
        "never the id"
    );
    let changed = admin
        .invoke(act(ACCESS_CHANGE, Some(&p1), &[(FIELD_ROLE, "Lead")]))
        .await
        .unwrap();
    assert!(matches!(changed, InvokeOutcome::Ok { .. }), "{changed:?}");
    assert_eq!(authz.writes()[1], format!("grant {r} user:p1 lead"));

    let Then::Confirm(remove) = admin
        .prepare(prep(ACCESS_REMOVE, entity.clone(), Some(&p1)))
        .await
        .unwrap()
    else {
        panic!("a confirm")
    };
    let title = format!("Remove Ann#0001 from {name}?");
    assert_eq!(
        (remove.title.as_str(), remove.tone),
        (title.as_str(), ConfirmTone::Danger)
    );
    assert!(remove.body.contains("Viewer"), "{}", remove.body);
    let removed = admin.invoke(act(ACCESS_REMOVE, Some(&bridge), &[])).await.unwrap();
    assert!(matches!(removed, InvokeOutcome::Ok { .. }), "{removed:?}");
    assert_eq!(authz.writes()[2], format!("revoke {r} client:bridge"));

    let rowless = [
        (ACCESS_CHANGE, None),
        (ACCESS_REMOVE, Some("viewer")),
        (ACCESS_CHANGE, Some("viewer player:p1")),
    ];
    for (action, item) in rowless {
        let e = admin
            .invoke(act(action, item, &[(FIELD_ROLE, "Lead")]))
            .await
            .expect_err("no row");
        assert_eq!(e.status, Status::Invalid, "{action} {item:?}");
        let e = admin
            .prepare(prep(action, entity.clone(), item))
            .await
            .expect_err("no row");
        assert_eq!(e.status, Status::Invalid, "{action} {item:?}");
    }
    for id in [&p, &fresh_id(&pool).await] {
        let call = InvokeCall {
            entity: Some(repo_ref(id)),
            ..act(ACCESS_REMOVE, Some(&p1), &[])
        };
        let e = admin.invoke(call).await.unwrap_err();
        assert_eq!(e.status, Status::NotFound, "a pending or unknown repository: {e:?}");
        let e = admin
            .prepare(prep(ACCESS_ADD, Some(repo_ref(id)), None))
            .await
            .unwrap_err();
        assert_eq!(e.status, Status::NotFound, "{e:?}");
    }
    assert_eq!(authz.writes().len(), 3, "a refused call writes nothing");

    let refusing = Arc::new(RoleAuthz {
        roles: lore_roles(),
        refuse: Some(Error::not_found("authz: unknown user p9")),
        ..RoleAuthz::default()
    });
    let admin = LorehubAdmin::new(pool.clone(), access_over(refusing), None, None, None);
    let e = admin
        .invoke(act(ACCESS_ADD, None, &[(FIELD_USER, "p9"), (FIELD_ROLE, "Lead")]))
        .await
        .unwrap_err();
    assert_eq!(
        (e.status, e.msg.as_str()),
        (Status::NotFound, "authz: unknown user p9"),
        "authz's refusal passes through"
    );
}

#[tokio::test]
async fn add_change_and_remove_refuse_a_holder_whose_role_is_not_the_one_shown_and_write_nothing() {
    let Some(pool) = migrated().await else { return };
    let inserted = Inserted::new(&pool);
    let g = fresh_id(&pool).await;
    committed(&inserted, &g, &format!("t9c-{}", to_hex(&g)), true, &[]).await;
    let r = to_hex(&g);
    let authz = Arc::new(RoleAuthz {
        grants: vec![(r.clone(), user("p1"), "viewer".into())],
        roles: lore_roles(),
        ..RoleAuthz::default()
    });
    let admin = LorehubAdmin::new(pool.clone(), access_over(authz.clone()), None, None, None);
    let act = |action: &str, item: Option<&str>, input: &[(&str, &str)]| InvokeCall {
        entity: Some(repo_ref(&g)),
        item: item.map(Into::into),
        ..call(action, input)
    };
    let changed = |e: Error| {
        assert_eq!(
            (e.status, e.msg.as_str()),
            (Status::Conflict, ACCESS_CHANGED),
            "asks to reload"
        )
    };

    let again = admin
        .invoke(act(ACCESS_ADD, None, &[(FIELD_USER, "p1"), (FIELD_ROLE, "Lead")]))
        .await
        .unwrap();
    assert_eq!(
        again,
        errors(&[(FIELD_USER, ALREADY_HAS_ACCESS)]),
        "Add on a holder points to Change role"
    );
    let same = admin
        .invoke(act(ACCESS_ADD, None, &[(FIELD_USER, "p1"), (FIELD_ROLE, "Viewer")]))
        .await
        .unwrap();
    assert_eq!(
        same,
        errors(&[(FIELD_USER, ALREADY_HAS_ACCESS)]),
        "Add with the role p1 holds is refused too"
    );
    let (as_lead, nobody) = (access_item("lead", &user("p1")), access_item("viewer", &user("p7")));
    for item in [&as_lead, &nobody] {
        changed(
            admin
                .invoke(act(ACCESS_CHANGE, Some(item), &[(FIELD_ROLE, "Admin")]))
                .await
                .unwrap_err(),
        );
    }
    changed(admin.invoke(act(ACCESS_REMOVE, Some(&as_lead), &[])).await.unwrap_err());
    // A row whose holder has no grant any more is refused as well.
    changed(admin.invoke(act(ACCESS_REMOVE, Some(&nobody), &[])).await.unwrap_err());
    assert!(
        authz.writes().is_empty(),
        "a refused write writes nothing: {:?}",
        authz.writes()
    );

    // The row drawn while p1 was a viewer, after another operator made p1 a lead.
    let as_viewer = access_item("viewer", &user("p1"));
    let made_lead = admin
        .invoke(act(ACCESS_CHANGE, Some(&as_viewer), &[(FIELD_ROLE, "Lead")]))
        .await
        .unwrap();
    assert!(matches!(made_lead, InvokeOutcome::Ok { .. }), "{made_lead:?}");
    // The same change again finds p1 a lead, not the viewer the row showed: refused.
    changed(
        admin
            .invoke(act(ACCESS_CHANGE, Some(&as_viewer), &[(FIELD_ROLE, "Lead")]))
            .await
            .unwrap_err(),
    );
    changed(
        admin
            .invoke(act(ACCESS_CHANGE, Some(&as_viewer), &[(FIELD_ROLE, "Admin")]))
            .await
            .unwrap_err(),
    );
    changed(
        admin
            .invoke(act(ACCESS_REMOVE, Some(&as_viewer), &[]))
            .await
            .unwrap_err(),
    );
    let removed = admin.invoke(act(ACCESS_REMOVE, Some(&as_lead), &[])).await.unwrap();
    assert!(matches!(removed, InvokeOutcome::Ok { .. }), "{removed:?}");
    changed(admin.invoke(act(ACCESS_REMOVE, Some(&as_lead), &[])).await.unwrap_err());
    assert_eq!(
        authz.writes(),
        [format!("grant {r} user:p1 lead"), format!("revoke {r} user:p1")]
    );

    let refusing = Arc::new(RoleAuthz {
        roles: lore_roles(),
        refuse: Some(Error::conflict(authzapi::RESOURCE_DROPPED)),
        ..RoleAuthz::default()
    });
    let admin = LorehubAdmin::new(pool.clone(), access_over(refusing), None, None, None);
    let e = admin.invoke(act(ACCESS_REMOVE, Some(&as_lead), &[])).await.unwrap_err();
    assert_eq!(
        (e.status, e.msg.as_str()),
        (Status::Conflict, authzapi::RESOURCE_DROPPED),
        "another Conflict passes"
    );
}

#[test]
fn the_access_tab_declares_the_visibility_panel_above_the_holders_with_make_public_and_make_private() {
    let m = manifest();
    let decl = |id: &str| m.contributions.iter().find(|c| c.id == id).unwrap();
    let (visibility, holders) = (decl(REPO_VISIBILITY), decl(REPO_ACCESS));
    assert_eq!(visibility.point, holders.point, "on the Access tab");
    assert!(visibility.order < holders.order, "above the holders");
    assert_eq!(
        (visibility.title.as_str(), visibility.deadline_ms),
        ("Visibility", ACCESS_DEADLINE_MS)
    );
    let row: Vec<_> = m
        .actions
        .iter()
        .filter(|a| a.point == ActionPoint::TableRow(REPO_VISIBILITY.into()))
        .collect();
    let shape: Vec<_> = row
        .iter()
        .map(|a| (a.id.as_str(), a.label.as_str(), a.min_role, a.prepare, a.danger))
        .collect();
    assert_eq!(
        shape,
        [
            (VISIBILITY_PUBLIC, "Make public", Role::Operator, true, false),
            (VISIBILITY_PRIVATE, "Make private", Role::Operator, true, false),
        ],
        "two actions, so the admin.action record names the direction"
    );
}

/// A provider over `authz` with no loreserver whose anonymous client is `anon`.
fn public_admin(pool: &PgPool, authz: &Arc<RoleAuthz>) -> LorehubAdmin {
    LorehubAdmin::new(pool.clone(), access_over(authz.clone()), None, None, None)
        .with_public_client(Some("anon".into()))
}

/// The Visibility panel's one row: its value, tone and actions.
fn visibility_row(body: &PanelBody) -> (String, Option<Tone>, Vec<String>) {
    let t = table(body);
    assert_eq!(t.rows.len(), 1, "one row");
    let r = &t.rows[0];
    (r.cells[0].value.clone(), r.cells[0].tone, r.actions.clone())
}

/// The Visibility panel's note with no action: its state and banner.
fn visibility_note(body: &PanelBody) -> (String, Option<(Tone, String)>) {
    let Primitive::PropertyList(list) = &body.primitive else {
        panic!("a PropertyList, got {body:?}")
    };
    assert_eq!(list.items.len(), 1);
    let banner = body.banner.as_ref().map(|b| (b.tone, b.text.clone()));
    (list.items[0].1.value.clone(), banner)
}

fn anon_names() -> HashMap<String, String> {
    HashMap::from([("anon".to_string(), "Anonymous browsing".to_string())])
}

#[tokio::test]
async fn make_private_and_make_public_write_the_anonymous_viewer_grant_and_the_holders_leave_it_out() {
    let Some(pool) = migrated().await else { return };
    let inserted = Inserted::new(&pool);
    let (g, h) = (fresh_id(&pool).await, fresh_id(&pool).await);
    let name = format!("t9v-{}", to_hex(&g));
    committed(&inserted, &g, &name, true, &[]).await;
    committed(&inserted, &h, &format!("{name}-h"), true, &[]).await;
    let (r, s) = (to_hex(&g), to_hex(&h));
    let authz = Arc::new(RoleAuthz {
        grants: vec![
            (r.clone(), client("anon"), "public-viewer".into()),
            (r.clone(), user("p1"), "lead".into()),
        ],
        roles: lore_roles(),
        names: anon_names(),
        ..RoleAuthz::default()
    });
    // No bridge: `self.lore()` answers Unavailable, so these must run before it.
    let admin = public_admin(&pool, &authz);
    let act = |action: &str, id: &RepositoryId| InvokeCall {
        entity: Some(repo_ref(id)),
        ..call(action, &[])
    };

    let public = admin.panel(on(&g, REPO_VISIBILITY)).await.unwrap();
    assert_eq!(
        visibility_row(&public),
        ("Public".into(), Some(Tone::Info), strings(&[VISIBILITY_PRIVATE]))
    );
    let head = (public.meta.as_deref(), public.banner.is_none(), public.foot.as_deref());
    assert_eq!(head, (Some("public"), true, Some(VISIBILITY_HELP)));
    let Then::Confirm(confirm) = admin
        .prepare(prep(VISIBILITY_PRIVATE, Some(repo_ref(&g)), None))
        .await
        .unwrap()
    else {
        panic!("a confirm")
    };
    assert_eq!(
        (confirm.title.as_str(), confirm.confirm_label.as_str()),
        (format!("Make {name} private?").as_str(), "Make private")
    );
    let made = admin.invoke(act(VISIBILITY_PRIVATE, &g)).await.unwrap();
    assert!(matches!(made, InvokeOutcome::Ok { .. }), "{made:?}");
    assert_eq!(authz.writes(), [format!("revoke {r} client:anon")]);

    let private = admin.panel(on(&h, REPO_VISIBILITY)).await.unwrap();
    assert_eq!(
        visibility_row(&private),
        ("Private".into(), None, strings(&[VISIBILITY_PUBLIC]))
    );
    assert_eq!(private.meta.as_deref(), Some("private"));
    let Then::Confirm(confirm) = admin
        .prepare(prep(VISIBILITY_PUBLIC, Some(repo_ref(&h)), None))
        .await
        .unwrap()
    else {
        panic!("a confirm")
    };
    assert_eq!(confirm.title, format!("Make {name}-h public?"));
    let made = admin.invoke(act(VISIBILITY_PUBLIC, &h)).await.unwrap();
    assert!(matches!(made, InvokeOutcome::Ok { .. }), "{made:?}");
    assert_eq!(authz.writes()[1], format!("grant {s} client:anon public-viewer"));

    let holders = admin.panel(on(&g, REPO_ACCESS)).await.unwrap();
    let shown: Vec<_> = access_rows(&holders)
        .into_iter()
        .map(|(who, role, _)| (who, role))
        .collect();
    assert_eq!(
        shown,
        [("p1".to_string(), "Lead".to_string())],
        "the anonymous client is no holder"
    );
    assert_eq!(table(&holders).page.total, Some(1), "nor counted");
    // Unconfigured, the same client is an ordinary holder.
    let plain = LorehubAdmin::new(pool.clone(), access_over(authz.clone()), None, None, None);
    assert_eq!(
        table(&plain.panel(on(&g, REPO_ACCESS)).await.unwrap()).page.total,
        Some(2)
    );
}

#[tokio::test]
async fn a_visibility_write_on_a_changed_state_asks_to_reload_and_another_role_is_never_replaced() {
    let Some(pool) = migrated().await else { return };
    let inserted = Inserted::new(&pool);
    let (g, h, k) = (fresh_id(&pool).await, fresh_id(&pool).await, fresh_id(&pool).await);
    let name = format!("t9x-{}", to_hex(&g));
    committed(&inserted, &g, &name, true, &[]).await;
    committed(&inserted, &h, &format!("{name}-h"), true, &[]).await;
    committed(&inserted, &k, &format!("{name}-k"), true, &[]).await;
    let r = to_hex(&g);
    let authz = Arc::new(RoleAuthz {
        grants: vec![
            (r.clone(), client("anon"), "public-viewer".into()),
            (to_hex(&h), client("anon"), "developer".into()),
        ],
        roles: lore_roles(),
        names: anon_names(),
        ..RoleAuthz::default()
    });
    let admin = public_admin(&pool, &authz);
    let act = |action: &str, id: &RepositoryId| InvokeCall {
        entity: Some(repo_ref(id)),
        ..call(action, &[])
    };
    let changed = |e: Error| {
        assert_eq!(
            (e.status, e.msg.as_str()),
            (Status::Conflict, VISIBILITY_CHANGED),
            "asks to reload"
        )
    };

    // g is public and k private: the other action is from a stale tab.
    changed(
        admin
            .prepare(prep(VISIBILITY_PUBLIC, Some(repo_ref(&g)), None))
            .await
            .unwrap_err(),
    );
    changed(
        admin
            .prepare(prep(VISIBILITY_PRIVATE, Some(repo_ref(&k)), None))
            .await
            .unwrap_err(),
    );
    changed(admin.invoke(act(VISIBILITY_PUBLIC, &g)).await.unwrap_err());
    changed(admin.invoke(act(VISIBILITY_PRIVATE, &k)).await.unwrap_err());
    assert!(
        authz.writes().is_empty(),
        "a refused write writes nothing: {:?}",
        authz.writes()
    );
    let made = admin.invoke(act(VISIBILITY_PRIVATE, &g)).await.unwrap();
    assert!(matches!(made, InvokeOutcome::Ok { .. }), "{made:?}");
    // Another operator's tab, drawn while g was public.
    changed(admin.invoke(act(VISIBILITY_PRIVATE, &g)).await.unwrap_err());

    let managed = admin.panel(on(&h, REPO_VISIBILITY)).await.unwrap();
    assert_eq!(
        visibility_row(&managed),
        ("Public (Developer)".into(), Some(Tone::Warn), Vec::new()),
        "no action"
    );
    let banner = managed.banner.as_ref().expect("a banner names the role");
    assert!(
        banner.text.contains("developer") && banner.text.contains("Access control"),
        "{}",
        banner.text
    );
    assert_eq!(managed.meta, None);
    for action in [VISIBILITY_PUBLIC, VISIBILITY_PRIVATE] {
        let e = admin.prepare(prep(action, Some(repo_ref(&h)), None)).await.unwrap_err();
        assert_eq!(
            (e.status, e.msg.as_str()),
            (Status::Invalid, VISIBILITY_MANAGED),
            "{action}"
        );
        // authz refuses a write past a stale panel: the developer grant is never replaced.
        changed(admin.invoke(act(action, &h)).await.unwrap_err());
    }
    assert_eq!(authz.writes(), [format!("revoke {r} client:anon")]);
}

#[tokio::test]
async fn make_public_is_refused_while_public_viewer_is_missing_or_widened_and_make_private_still_works() {
    let Some(pool) = migrated().await else { return };
    let inserted = Inserted::new(&pool);
    let (g, h) = (fresh_id(&pool).await, fresh_id(&pool).await);
    let name = format!("t9w-{}", to_hex(&g));
    committed(&inserted, &g, &name, true, &[]).await;
    committed(&inserted, &h, &format!("{name}-h"), true, &[]).await;
    let r = to_hex(&g);
    let widened: Vec<(String, Vec<String>)> = lore_roles()
        .into_iter()
        .map(|(n, a)| {
            if n == "public-viewer" {
                (n, strings(&["read", "presign", "write", "owner"]))
            } else {
                (n, a)
            }
        })
        .collect();
    let missing: Vec<(String, Vec<String>)> = lore_roles().into_iter().filter(|(n, _)| n != "public-viewer").collect();
    let act = |action: &str, id: &RepositoryId| InvokeCall {
        entity: Some(repo_ref(id)),
        ..call(action, &[])
    };

    for (roles, why) in [(widened, "also holds write, owner"), (missing, PUBLIC_ROLE_MISSING)] {
        let authz = Arc::new(RoleAuthz {
            grants: vec![(r.clone(), client("anon"), "public-viewer".into())],
            roles,
            names: anon_names(),
            ..RoleAuthz::default()
        });
        let admin = public_admin(&pool, &authz);
        let refused = |e: Error| assert!(e.status == Status::Invalid && e.msg.contains(why), "{why}: {e:?}");

        // h is private: no Make public, and a warning names why.
        let private = admin.panel(on(&h, REPO_VISIBILITY)).await.unwrap();
        assert_eq!(
            visibility_row(&private),
            ("Private".into(), None, Vec::new()),
            "{why}: no Make public"
        );
        let banner = private.banner.as_ref().expect("a banner says why");
        assert!(
            banner.tone == Tone::Warn && banner.text.contains(why),
            "{why}: {}",
            banner.text
        );
        refused(
            admin
                .prepare(prep(VISIBILITY_PUBLIC, Some(repo_ref(&h)), None))
                .await
                .unwrap_err(),
        );
        refused(admin.invoke(act(VISIBILITY_PUBLIC, &h)).await.unwrap_err());
        assert!(
            authz.writes().is_empty(),
            "{why}: a refused Make public writes nothing: {:?}",
            authz.writes()
        );

        // g is public: Make private stays offered and still revokes.
        let public = admin.panel(on(&g, REPO_VISIBILITY)).await.unwrap();
        assert_eq!(
            visibility_row(&public),
            ("Public".into(), Some(Tone::Info), strings(&[VISIBILITY_PRIVATE])),
            "{why}"
        );
        assert!(
            public.banner.as_ref().is_some_and(|b| b.text.contains(why)),
            "{why}: the warning shows here too"
        );
        let Then::Confirm(_) = admin
            .prepare(prep(VISIBILITY_PRIVATE, Some(repo_ref(&g)), None))
            .await
            .unwrap()
        else {
            panic!("a confirm")
        };
        let made = admin.invoke(act(VISIBILITY_PRIVATE, &g)).await.unwrap();
        assert!(matches!(made, InvokeOutcome::Ok { .. }), "{why}: {made:?}");
        assert_eq!(authz.writes(), [format!("revoke {r} client:anon")], "{why}");
    }
}

#[tokio::test]
async fn without_a_configured_or_known_anonymous_client_the_visibility_panel_offers_no_toggle() {
    let Some(pool) = migrated().await else { return };
    let inserted = Inserted::new(&pool);
    let g = fresh_id(&pool).await;
    committed(&inserted, &g, &format!("t9y-{}", to_hex(&g)), true, &[]).await;
    let authz = Arc::new(RoleAuthz {
        roles: lore_roles(),
        names: anon_names(),
        ..RoleAuthz::default()
    });
    let act = InvokeCall {
        entity: Some(repo_ref(&g)),
        ..call(VISIBILITY_PUBLIC, &[])
    };

    let unset = LorehubAdmin::new(pool.clone(), access_over(authz.clone()), None, None, None);
    let body = unset.panel(on(&g, REPO_VISIBILITY)).await.unwrap();
    let note = (
        "not configured".to_string(),
        Some((Tone::Info, PUBLIC_NOT_CONFIGURED.to_string())),
    );
    assert_eq!(visibility_note(&body), note);
    for action in [VISIBILITY_PUBLIC, VISIBILITY_PRIVATE] {
        let e = unset.prepare(prep(action, Some(repo_ref(&g)), None)).await.unwrap_err();
        assert_eq!(
            (e.status, e.msg.as_str()),
            (Status::Invalid, PUBLIC_NOT_CONFIGURED),
            "{action}"
        );
        let e = unset
            .invoke(InvokeCall {
                action: action.into(),
                ..act.clone()
            })
            .await
            .unwrap_err();
        assert_eq!(
            (e.status, e.msg.as_str()),
            (Status::Invalid, PUBLIC_NOT_CONFIGURED),
            "{action}"
        );
    }
    assert!(authz.writes().is_empty());

    let ghost = LorehubAdmin::new(pool.clone(), access_over(authz.clone()), None, None, None)
        .with_public_client(Some("ghost".into()));
    let body = ghost.panel(on(&g, REPO_VISIBILITY)).await.unwrap();
    let note = (
        "anonymous client missing".to_string(),
        Some((Tone::Warn, PUBLIC_CLIENT_MISSING.to_string())),
    );
    assert_eq!(visibility_note(&body), note, "accounts no longer knows it");
}

#[tokio::test]
async fn the_repositories_table_reads_visibility_from_every_page_of_the_anonymous_client_s_grants() {
    let Some(pool) = migrated().await else { return };
    let inserted = Inserted::new(&pool);
    let ids = [
        fresh_id(&pool).await,
        fresh_id(&pool).await,
        fresh_id(&pool).await,
        fresh_id(&pool).await,
    ];
    let prefix = format!("t9z-{}", to_hex(&ids[0]));
    for (i, id) in ids.iter().enumerate() {
        committed(&inserted, id, &format!("{prefix}-{i}"), true, &[]).await;
    }
    // Three public repositories, more than the fake's two grants a page; the fourth private.
    let grants = ids[..3]
        .iter()
        .map(|id| (to_hex(id), client("anon"), "public-viewer".to_string()))
        .collect();
    let authz = Arc::new(RoleAuthz {
        grants,
        roles: lore_roles(),
        names: anon_names(),
        ..RoleAuthz::default()
    });
    let query = PanelQuery {
        search: Some(prefix.clone()),
        ..panel_query(REPOS_LIST)
    };
    let shown = |body: PanelBody| -> BTreeMap<String, String> {
        table(&body)
            .rows
            .iter()
            .map(|r| (r.cells[0].value.clone(), r.cells[1].value.clone()))
            .collect()
    };
    let expect = |public: usize| -> BTreeMap<String, String> {
        (0..4)
            .map(|i| {
                (
                    format!("{prefix}-{i}"),
                    if i < public { "Public" } else { "Private" }.to_string(),
                )
            })
            .collect()
    };

    let admin = public_admin(&pool, &authz);
    assert_eq!(shown(admin.panel(query.clone()).await.unwrap()), expect(3));
    let unset = LorehubAdmin::new(pool.clone(), access_over(authz), None, None, None);
    assert_eq!(
        shown(unset.panel(query).await.unwrap()),
        expect(0),
        "unconfigured, every repository is private"
    );
}

#[test]
fn the_user_repositories_tab_declares_its_table_count_add_repository_and_the_row_actions() {
    let m = manifest();
    let tab = m.contributions.iter().find(|c| c.id == USER_REPOS).expect("the tab");
    assert!(
        matches!(&tab.point, Point::EntityTab { kind, tab, .. } if kind == USER_KIND && tab == TAB_REPOSITORIES),
        "{:?}",
        tab.point
    );
    assert_eq!(tab.deadline_ms, ACCESS_DEADLINE_MS);
    let count = m
        .contributions
        .iter()
        .find(|c| c.id == USER_REPOS_COUNT)
        .expect("the count");
    assert_eq!(
        count.point,
        Point::EntityTabCount {
            kind: USER_KIND.into(),
            tab: TAB_REPOSITORIES.into()
        }
    );
    let actions: Vec<_> = m
        .actions
        .iter()
        .filter(|a| [USER_REPO_ADD, USER_REPO_CHANGE, USER_REPO_REMOVE].contains(&a.id.as_str()))
        .map(|a| {
            (
                a.id.as_str(),
                a.point.clone(),
                a.label.as_str(),
                a.min_role,
                a.prepare,
                a.danger,
            )
        })
        .collect();
    let (tool, row) = (
        ActionPoint::PanelTool(USER_REPOS.into()),
        ActionPoint::TableRow(USER_REPOS.into()),
    );
    assert_eq!(
        actions,
        [
            (USER_REPO_ADD, tool, "Add Repository…", Role::Operator, true, false),
            (
                USER_REPO_CHANGE,
                row.clone(),
                "Change role…",
                Role::Operator,
                true,
                false
            ),
            (USER_REPO_REMOVE, row, "Remove", Role::Operator, true, true),
        ]
    );
}

fn user_ref(id: &str) -> EntityRef {
    EntityRef {
        kind: USER_KIND.into(),
        id: id.into(),
    }
}

/// One row of a user's Repositories table: the repository cell's value and its trailing cells,
/// the role, the row's entity link and its item.
type RepoRowView = (String, Vec<String>, String, Option<EntityRef>, Option<String>);

fn repo_rows(body: &PanelBody) -> Vec<RepoRowView> {
    table(body)
        .rows
        .iter()
        .map(|r| {
            let more = r.cells[0].more.iter().map(|c| c.value.clone()).collect();
            (
                r.cells[0].value.clone(),
                more,
                r.cells[1].value.clone(),
                r.entity.clone(),
                r.item.clone(),
            )
        })
        .collect()
}

#[tokio::test]
async fn the_user_repositories_tab_lists_names_the_wildcard_and_unknown_ids_across_pages() {
    let Some(pool) = migrated().await else { return };
    let inserted = Inserted::new(&pool);
    let (mut g, mut p, mut u) = (fresh_id(&pool).await, fresh_id(&pool).await, fresh_id(&pool).await);
    // Below every `ff…` filler whatever the draw, so the first page ends on the last filler.
    for id in [&mut g, &mut p, &mut u] {
        id[0] &= 0x7f;
    }
    let name = format!("t9r-{}", to_hex(&g));
    committed(&inserted, &g, &name, true, &[]).await;
    committed(&inserted, &p, &format!("{name}-p"), false, &[]).await;
    let (r, pending, unknown) = (to_hex(&g), to_hex(&p), to_hex(&u));
    let mut grants = vec![
        (r.clone(), user("p1"), "developer".to_string()),
        (pending.clone(), user("p1"), "viewer".to_string()),
        (unknown.clone(), user("p1"), "lead".to_string()),
        ("urc-*".to_string(), user("p1"), "admin".to_string()),
        (r.clone(), user("p2"), "admin".to_string()),
        (r.clone(), client("p1"), "admin".to_string()),
    ];
    let fillers: Vec<String> = (0..22).map(|i| format!("ff{i:030x}")).collect();
    grants.extend(fillers.iter().map(|f| (f.clone(), user("p1"), "viewer".to_string())));
    let authz = Arc::new(RoleAuthz {
        grants,
        roles: lore_roles(),
        ..RoleAuthz::default()
    });
    // No bridge: the tab reads authz and lorehub's table only.
    let admin = LorehubAdmin::new(pool.clone(), access_over(authz.clone()), None, None, None);
    let tab = |cursor: Option<&str>| PanelQuery {
        entity: Some(user_ref("p1")),
        cursor: cursor.map(Into::into),
        ..panel_query(USER_REPOS)
    };

    let first = admin.panel(tab(None)).await.unwrap();
    let t = table(&first);
    assert_eq!(
        (t.rows.len(), t.page.total),
        (PAGE_SIZE, Some(26)),
        "every authz page read; no other principal's grant"
    );
    assert_eq!(
        t.page.next_cursor.as_deref(),
        Some(fillers[21].as_str()),
        "the last resource shown"
    );
    let rows = repo_rows(&first);
    let unknown_row = |resource: &str, role: &str| {
        let item = Some(user_repo_item(&role.to_lowercase(), resource));
        (
            UNKNOWN_REPOSITORY.to_string(),
            vec![resource[..7].to_string()],
            role.to_string(),
            None,
            item,
        )
    };
    let item = Some(user_repo_item("developer", &r));
    let named = (
        name.clone(),
        Vec::new(),
        "Developer".to_string(),
        Some(repo_ref(&g)),
        item,
    );
    assert!(rows.contains(&named), "a granted repository by name, linked: {rows:?}");
    assert!(
        rows.contains(&unknown_row(&pending, "Viewer")),
        "a pending repository is unknown: {rows:?}"
    );
    assert!(
        rows.contains(&unknown_row(&unknown, "Lead")),
        "an id with no row is unknown: {rows:?}"
    );
    assert_eq!(rows[24], unknown_row(&fillers[21], "Viewer"), "in resource order");

    let rest = admin.panel(tab(t.page.next_cursor.as_deref())).await.unwrap();
    let item = Some(user_repo_item("admin", "urc-*"));
    let wildcard = (
        UNKNOWN_REPOSITORY.to_string(),
        strings(&["urc-*"]),
        "Admin".to_string(),
        None,
        item,
    );
    assert_eq!(repo_rows(&rest), [wildcard], "the wildcard sorts last and is unknown");
    assert_eq!(
        (table(&rest).page.next_cursor.as_deref(), table(&rest).page.total),
        (None, Some(26))
    );

    let count = admin
        .panel(PanelQuery {
            entity: Some(user_ref("p1")),
            ..panel_query(USER_REPOS_COUNT)
        })
        .await
        .unwrap();
    let Primitive::Cell(n) = &count.primitive else {
        panic!("a count cell")
    };
    assert_eq!(n.value, "26");

    let e = admin.panel(tab(Some(""))).await.unwrap_err();
    assert_eq!(e.status, Status::Invalid, "an empty cursor");
    let on_repo = PanelQuery {
        entity: Some(repo_ref(&g)),
        ..panel_query(USER_REPOS)
    };
    assert_eq!(
        admin.panel(on_repo).await.unwrap_err().status,
        Status::Invalid,
        "only a user has the tab"
    );
    let down_authz = Arc::new(RoleAuthz {
        down: true,
        ..RoleAuthz::default()
    });
    let down = LorehubAdmin::new(pool.clone(), access_over(down_authz), None, None, None);
    for contribution in [USER_REPOS, USER_REPOS_COUNT] {
        let q = PanelQuery {
            entity: Some(user_ref("p1")),
            ..panel_query(contribution)
        };
        let e = down.panel(q).await.expect_err("authz is down");
        assert_eq!(
            e.status,
            Status::Unavailable,
            "an unreachable authz never reads as no repositories"
        );
    }
}

#[tokio::test]
async fn add_repository_change_role_and_remove_write_the_users_grant_with_no_loreserver() {
    let Some(pool) = migrated().await else { return };
    let inserted = Inserted::new(&pool);
    let (g, h, p) = (fresh_id(&pool).await, fresh_id(&pool).await, fresh_id(&pool).await);
    let name = format!("t9w-{}", to_hex(&g));
    committed(&inserted, &g, &name, true, &[]).await;
    committed(&inserted, &h, &format!("{name}-h"), true, &[]).await;
    committed(&inserted, &p, &format!("{name}-p"), false, &[]).await;
    let (rg, rh) = (to_hex(&g), to_hex(&h));
    let authz = Arc::new(RoleAuthz {
        grants: vec![
            (rg.clone(), user("p1"), "viewer".into()),
            ("urc-*".into(), user("p1"), "repo-creator".into()),
        ],
        roles: lore_roles(),
        names: HashMap::from([("p1".to_string(), "Ann#0001".to_string())]),
        ..RoleAuthz::default()
    });
    // No bridge: `self.lore()` answers Unavailable, so these must run before it.
    let admin = LorehubAdmin::new(pool.clone(), access_over(authz.clone()), None, None, None);
    let act = |action: &str, item: Option<&str>, input: &[(&str, &str)]| InvokeCall {
        entity: Some(user_ref("p1")),
        item: item.map(Into::into),
        ..call(action, input)
    };
    let options = strings(&["Viewer", "Reviewer", "Developer", "Lead", "Admin", "Admin (creator)"]);

    let Then::Form(add) = admin
        .prepare(prep(USER_REPO_ADD, Some(user_ref("p1")), None))
        .await
        .unwrap()
    else {
        panic!("a form")
    };
    assert_eq!(add.title.as_deref(), Some("Give Ann#0001 access to a repository"));
    let fields: Vec<_> = add
        .fields
        .iter()
        .map(|f| (f.key.as_str(), f.kind.clone(), f.required))
        .collect();
    assert_eq!(
        fields,
        [
            (FIELD_REPOSITORY, FieldKind::Ref(KIND.into()), true),
            (FIELD_ROLE, FieldKind::Enum(options.clone()), true)
        ],
        "a repository picked by name and the offered roles, no repo-creator"
    );
    let added = admin
        .invoke(act(
            USER_REPO_ADD,
            None,
            &[(FIELD_REPOSITORY, &rh), (FIELD_ROLE, "Developer")],
        ))
        .await;
    assert!(matches!(added, Ok(InvokeOutcome::Ok { .. })), "{added:?}");
    assert_eq!(
        authz.writes(),
        [format!("grant {rh} user:p1 developer")],
        "the picked repository, this user"
    );
    let held = admin
        .invoke(act(
            USER_REPO_ADD,
            None,
            &[(FIELD_REPOSITORY, &rg), (FIELD_ROLE, "Lead")],
        ))
        .await
        .unwrap();
    assert_eq!(
        held,
        errors(&[(FIELD_REPOSITORY, ALREADY_ON_REPOSITORY)]),
        "Add on a held repository points to Change role"
    );
    let same = admin
        .invoke(act(
            USER_REPO_ADD,
            None,
            &[(FIELD_REPOSITORY, &rg), (FIELD_ROLE, "Viewer")],
        ))
        .await
        .unwrap();
    assert_eq!(
        same,
        errors(&[(FIELD_REPOSITORY, ALREADY_ON_REPOSITORY)]),
        "Add with the role p1 holds is refused too"
    );
    let pending = to_hex(&p);
    for (picked, role, error) in [
        (pending.as_str(), "Viewer", (FIELD_REPOSITORY, NOT_A_REPOSITORY)),
        ("urc-*", "Viewer", (FIELD_REPOSITORY, NOT_A_REPOSITORY)),
        ("", "Viewer", (FIELD_REPOSITORY, REQUIRED)),
        (rh.as_str(), "Repo-creator", (FIELD_ROLE, NOT_A_ROLE)),
        (rh.as_str(), "Public-viewer", (FIELD_ROLE, NOT_A_ROLE)),
    ] {
        let refused = admin
            .invoke(act(
                USER_REPO_ADD,
                None,
                &[(FIELD_REPOSITORY, picked), (FIELD_ROLE, role)],
            ))
            .await;
        assert_eq!(refused.unwrap(), errors(&[error]), "{picked:?} {role}");
    }
    assert_eq!(authz.writes().len(), 1, "a refused form writes nothing");

    let as_viewer = user_repo_item("viewer", &rg);
    let Then::Form(change) = admin
        .prepare(prep(USER_REPO_CHANGE, Some(user_ref("p1")), Some(&as_viewer)))
        .await
        .unwrap()
    else {
        panic!("a form")
    };
    assert_eq!(change.title, Some(format!("Change the role of Ann#0001 on {name}")));
    assert_eq!(
        (&change.fields[0].kind, change.fields[0].default.as_deref()),
        (&FieldKind::Enum(options), Some("Viewer"))
    );
    let wildcard = user_repo_item("repo-creator", "urc-*");
    let Then::Form(on_wildcard) = admin
        .prepare(prep(USER_REPO_CHANGE, Some(user_ref("p1")), Some(&wildcard)))
        .await
        .unwrap()
    else {
        panic!("a form")
    };
    let unknown = format!("{UNKNOWN_REPOSITORY} urc-*");
    assert_eq!(
        on_wildcard.title,
        Some(format!("Change the role of Ann#0001 on {unknown}"))
    );
    assert_eq!(
        on_wildcard.fields[0].default, None,
        "repo-creator is not offered, so it is no default"
    );
    assert!(
        form_spec_errors(&on_wildcard).is_empty(),
        "{:?}",
        form_spec_errors(&on_wildcard)
    );
    let Then::Confirm(remove) = admin
        .prepare(prep(USER_REPO_REMOVE, Some(user_ref("p1")), Some(&as_viewer)))
        .await
        .unwrap()
    else {
        panic!("a confirm")
    };
    assert_eq!(
        (remove.title, remove.tone),
        (format!("Remove Ann#0001 from {name}?"), ConfirmTone::Danger)
    );

    let changed = admin
        .invoke(act(USER_REPO_CHANGE, Some(&as_viewer), &[(FIELD_ROLE, "Lead")]))
        .await
        .unwrap();
    assert!(matches!(changed, InvokeOutcome::Ok { .. }), "{changed:?}");
    assert_eq!(
        authz.writes()[1],
        format!("grant {rg} user:p1 lead"),
        "expected the shown viewer"
    );
    let reload = |e: Error| {
        assert_eq!(
            (e.status, e.msg.as_str()),
            (Status::Conflict, ACCESS_CHANGED),
            "asks to reload"
        )
    };
    reload(
        admin
            .invoke(act(USER_REPO_CHANGE, Some(&as_viewer), &[(FIELD_ROLE, "Admin")]))
            .await
            .unwrap_err(),
    );
    reload(
        admin
            .invoke(act(USER_REPO_REMOVE, Some(&as_viewer), &[]))
            .await
            .unwrap_err(),
    );
    assert_eq!(authz.writes().len(), 2, "a stale row writes nothing");
    let removed = admin
        .invoke(act(USER_REPO_REMOVE, Some(&user_repo_item("lead", &rg)), &[]))
        .await
        .unwrap();
    assert!(matches!(removed, InvokeOutcome::Ok { .. }), "{removed:?}");
    let removed = admin.invoke(act(USER_REPO_REMOVE, Some(&wildcard), &[])).await.unwrap();
    assert!(matches!(removed, InvokeOutcome::Ok { .. }), "{removed:?}");
    assert_eq!(
        authz.writes()[2..],
        [format!("revoke {rg} user:p1"), "revoke urc-* user:p1".to_string()]
    );

    for item in [None, Some("viewer"), Some(" urc-*")] {
        let e = admin
            .invoke(act(USER_REPO_REMOVE, item, &[]))
            .await
            .expect_err("no row");
        assert_eq!(e.status, Status::Invalid, "{item:?}");
        let e = admin
            .prepare(prep(USER_REPO_CHANGE, Some(user_ref("p1")), item))
            .await
            .expect_err("no row");
        assert_eq!(e.status, Status::Invalid, "{item:?}");
    }
    let on_repo = InvokeCall {
        entity: Some(repo_ref(&g)),
        ..act(USER_REPO_REMOVE, Some(&as_viewer), &[])
    };
    assert_eq!(
        admin.invoke(on_repo).await.unwrap_err().status,
        Status::Invalid,
        "only a user"
    );
    for entity in [Some(repo_ref(&g)), None] {
        let e = admin
            .prepare(prep(USER_REPO_ADD, entity.clone(), None))
            .await
            .expect_err("not a user");
        assert_eq!(
            e.status,
            Status::Invalid,
            "only a user has the Add Repository form: {entity:?}"
        );
        let input = [(FIELD_REPOSITORY, rh.as_str()), (FIELD_ROLE, "Lead")];
        let add = InvokeCall {
            entity: entity.clone(),
            ..act(USER_REPO_ADD, None, &input)
        };
        assert_eq!(
            admin.invoke(add).await.unwrap_err().status,
            Status::Invalid,
            "only a user: {entity:?}"
        );
    }
    assert_eq!(authz.writes().len(), 4, "a refused call writes nothing");

    let refusing = Arc::new(RoleAuthz {
        roles: lore_roles(),
        refuse: Some(Error::not_found("authz: unknown user p1")),
        ..RoleAuthz::default()
    });
    let admin = LorehubAdmin::new(pool.clone(), access_over(refusing), None, None, None);
    let e = admin
        .invoke(act(
            USER_REPO_ADD,
            None,
            &[(FIELD_REPOSITORY, &rh), (FIELD_ROLE, "Lead")],
        ))
        .await
        .unwrap_err();
    assert_eq!(
        (e.status, e.msg.as_str()),
        (Status::NotFound, "authz: unknown user p1"),
        "authz's refusal passes"
    );
    let down_authz = Arc::new(RoleAuthz {
        down: true,
        ..RoleAuthz::default()
    });
    let down = LorehubAdmin::new(pool.clone(), access_over(down_authz), None, None, None);
    let e = down
        .invoke(act(
            USER_REPO_ADD,
            None,
            &[(FIELD_REPOSITORY, &rh), (FIELD_ROLE, "Lead")],
        ))
        .await
        .unwrap_err();
    assert_eq!(e.status, Status::Unavailable, "an unreachable authz");
}

#[test]
fn the_can_create_repositories_switch_is_a_prepared_tool_on_a_panel_above_the_repositories_table() {
    let m = manifest();
    let panel = m
        .contributions
        .iter()
        .find(|c| c.id == USER_REPO_CREATOR)
        .expect("the panel");
    let table = m.contributions.iter().find(|c| c.id == USER_REPOS).expect("the table");
    assert_eq!(panel.point, table.point, "on the Repositories tab");
    assert!(panel.order < table.order, "above the table");
    assert_eq!(panel.deadline_ms, ACCESS_DEADLINE_MS);
    let switch = m
        .actions
        .iter()
        .find(|a| a.id == USER_REPO_CREATOR_SET)
        .expect("the switch");
    assert_eq!(
        (
            switch.point.clone(),
            switch.label.as_str(),
            switch.min_role,
            switch.prepare,
            switch.danger
        ),
        (
            ActionPoint::PanelTool(USER_REPO_CREATOR.into()),
            "Can create repositories…",
            Role::Operator,
            true,
            false
        )
    );
}

/// What the switch's form submits with the box `on`: its hidden shown role, and the box only when
/// checked, as an unchecked box posts nothing.
fn switch_input(form: &controlplane::FormSpec, on: bool) -> BTreeMap<String, String> {
    let mut input = form.hidden.clone();
    if on {
        input.insert(FIELD_CAN_CREATE.to_string(), "true".to_string());
    }
    input
}

fn can_create(body: &PanelBody) -> String {
    property(body, CAN_CREATE).value.clone()
}

#[tokio::test]
async fn the_can_create_repositories_switch_sets_and_clears_the_global_repo_creator_with_no_loreserver() {
    let authz = Arc::new(RoleAuthz {
        roles: lore_roles(),
        names: HashMap::from([("p1".to_string(), "Ann#0001".to_string())]),
        ..RoleAuthz::default()
    });
    // No bridge and no database: the switch reads and writes authz alone.
    let admin = LorehubAdmin::new(lazy_pool(), access_over(authz.clone()), None, None, None);
    let shown = || PanelQuery {
        entity: Some(user_ref("p1")),
        ..panel_query(USER_REPO_CREATOR)
    };
    let form = || async {
        let Then::Form(form) = admin
            .prepare(prep(USER_REPO_CREATOR_SET, Some(user_ref("p1")), None))
            .await
            .unwrap()
        else {
            panic!("a form")
        };
        form
    };
    let act = |input: BTreeMap<String, String>| InvokeCall {
        entity: Some(user_ref("p1")),
        input,
        ..call(USER_REPO_CREATOR_SET, &[])
    };
    let reload = |e: Error| {
        assert_eq!(
            (e.status, e.msg.as_str()),
            (Status::Conflict, GLOBAL_ROLE_CHANGED),
            "asks to reload"
        )
    };

    assert_eq!(can_create(&admin.panel(shown()).await.unwrap()), "no");
    let off = form().await;
    assert_eq!(off.title.as_deref(), Some("Can Ann#0001 create repositories?"));
    let fields: Vec<_> = off
        .fields
        .iter()
        .map(|f| (f.key.as_str(), f.kind.clone(), f.default.as_deref()))
        .collect();
    assert_eq!(
        fields,
        [(FIELD_CAN_CREATE, FieldKind::Bool, Some("false"))],
        "one switch, preset off"
    );
    assert_eq!(
        off.hidden.get(HIDDEN_SHOWN).map(String::as_str),
        Some(""),
        "it carries the none it showed"
    );
    assert!(form_spec_errors(&off).is_empty(), "{:?}", form_spec_errors(&off));
    let unchanged = admin.invoke(act(switch_input(&off, false))).await.unwrap();
    assert!(matches!(unchanged, InvokeOutcome::NoOp { .. }), "{unchanged:?}");
    assert!(authz.writes().is_empty(), "off again writes nothing");

    let set = admin.invoke(act(switch_input(&off, true))).await.unwrap();
    assert_eq!(
        set,
        InvokeOutcome::Ok {
            message: "Ann#0001 can now create repositories.".into(),
            reveal: None,
            redirect: None
        }
    );
    assert_eq!(
        authz.writes(),
        ["grant-global user:p1 repo-creator"],
        "checked against none"
    );
    assert_eq!(can_create(&admin.panel(shown()).await.unwrap()), "yes");
    reload(admin.invoke(act(switch_input(&off, true))).await.unwrap_err());
    assert_eq!(authz.writes().len(), 1, "a stale off form refuses to grant again");

    let on = form().await;
    assert_eq!(on.fields[0].default.as_deref(), Some("true"), "preset on");
    assert_eq!(on.hidden.get(HIDDEN_SHOWN).map(String::as_str), Some("repo-creator"));
    let unchanged = admin.invoke(act(switch_input(&on, true))).await.unwrap();
    assert!(matches!(unchanged, InvokeOutcome::NoOp { .. }), "{unchanged:?}");
    let cleared = admin.invoke(act(switch_input(&on, false))).await.unwrap();
    assert!(matches!(cleared, InvokeOutcome::Ok { .. }), "{cleared:?}");
    assert_eq!(
        authz.writes()[1..],
        ["revoke-global user:p1".to_string()],
        "checked against repo-creator"
    );
    assert_eq!(can_create(&admin.panel(shown()).await.unwrap()), "no");
    reload(admin.invoke(act(switch_input(&on, false))).await.unwrap_err());
    assert_eq!(authz.writes().len(), 2, "a stale on form refuses to revoke again");

    let bad = BTreeMap::from([
        (HIDDEN_SHOWN.to_string(), String::new()),
        (FIELD_CAN_CREATE.to_string(), "yes".into()),
    ]);
    assert_eq!(
        admin.invoke(act(bad)).await.unwrap(),
        errors(&[(FIELD_CAN_CREATE, "must be true or false")])
    );
    let e = admin.invoke(act(BTreeMap::new())).await.expect_err("no shown role");
    assert_eq!(e.status, Status::Invalid, "a call without the form's shown role");
    let on_repo = InvokeCall {
        entity: Some(EntityRef {
            kind: KIND.into(),
            id: "r".into(),
        }),
        ..act(switch_input(&on, true))
    };
    assert_eq!(
        admin.invoke(on_repo).await.unwrap_err().status,
        Status::Invalid,
        "only a user"
    );
    assert_eq!(authz.writes().len(), 2, "a refused call writes nothing");

    let refusing = Arc::new(RoleAuthz {
        refuse: Some(Error::not_found("authz: unknown user p1")),
        ..RoleAuthz::default()
    });
    let admin = LorehubAdmin::new(lazy_pool(), access_over(refusing), None, None, None);
    let e = admin.invoke(act(switch_input(&off, true))).await.unwrap_err();
    assert_eq!(
        (e.status, e.msg.as_str()),
        (Status::NotFound, "authz: unknown user p1"),
        "authz's refusal passes"
    );
    let down = LorehubAdmin::new(
        lazy_pool(),
        access_over(Arc::new(RoleAuthz {
            down: true,
            ..RoleAuthz::default()
        })),
        None,
        None,
        None,
    );
    let e = down.panel(shown()).await.expect_err("authz is down");
    assert_eq!(e.status, Status::Unavailable, "an unreachable authz never reads as no");
    let e = down
        .prepare(prep(USER_REPO_CREATOR_SET, Some(user_ref("p1")), None))
        .await
        .expect_err("authz is down");
    assert_eq!(e.status, Status::Unavailable);

    // The user is named before the write, so an accounts outage leaves authz untouched.
    let nameless = Arc::new(RoleAuthz {
        roles: lore_roles(),
        names_down: true,
        ..RoleAuthz::default()
    });
    let admin = LorehubAdmin::new(lazy_pool(), access_over(nameless.clone()), None, None, None);
    for (shown, on) in [(&off, true), (&on, false)] {
        let e = admin
            .invoke(act(switch_input(shown, on)))
            .await
            .expect_err("accounts is down");
        assert_eq!(
            (e.status, e.msg.as_str()),
            (Status::Unavailable, "accounts unreachable"),
            "on: {on}"
        );
    }
    assert!(nameless.writes().is_empty(), "no authz write without the user's name");
}

#[tokio::test]
async fn another_global_role_is_shown_by_name_and_the_switch_never_replaces_it() {
    let authz = Arc::new(RoleAuthz {
        roles: lore_roles(),
        globals: vec![(user("p1"), "admin".into())],
        ..RoleAuthz::default()
    });
    let admin = LorehubAdmin::new(lazy_pool(), access_over(authz.clone()), None, None, None);
    let shown = PanelQuery {
        entity: Some(user_ref("p1")),
        ..panel_query(USER_REPO_CREATOR)
    };
    assert_eq!(
        can_create(&admin.panel(shown).await.unwrap()),
        "admin, set on the Access control page"
    );
    let e = admin
        .prepare(prep(USER_REPO_CREATOR_SET, Some(user_ref("p1")), None))
        .await
        .expect_err("managed elsewhere");
    assert_eq!((e.status, e.msg.as_str()), (Status::Invalid, GLOBAL_ROLE_MANAGED));
    let act = |shown: &str, on: bool| {
        let mut input = BTreeMap::from([(HIDDEN_SHOWN.to_string(), shown.to_string())]);
        if on {
            input.insert(FIELD_CAN_CREATE.to_string(), "true".to_string());
        }
        InvokeCall {
            entity: Some(user_ref("p1")),
            input,
            ..call(USER_REPO_CREATOR_SET, &[])
        }
    };
    // Forms drawn before the role was set: authz refuses both, so the operator reloads.
    for (form_shown, on) in [("", true), ("repo-creator", false)] {
        let e = admin.invoke(act(form_shown, on)).await.expect_err("the role changed");
        assert_eq!(
            (e.status, e.msg.as_str()),
            (Status::Conflict, GLOBAL_ROLE_CHANGED),
            "{form_shown:?} {on}"
        );
    }
    let e = admin
        .invoke(act("admin", false))
        .await
        .expect_err("never a form's role");
    assert_eq!((e.status, e.msg.as_str()), (Status::Invalid, GLOBAL_ROLE_MANAGED));
    assert!(authz.writes().is_empty(), "admin is kept");
    let still = PanelQuery {
        entity: Some(user_ref("p1")),
        ..panel_query(USER_REPO_CREATOR)
    };
    assert_eq!(
        can_create(&admin.panel(still).await.unwrap()),
        "admin, set on the Access control page"
    );
}

#[test]
fn the_events_page_lays_out_its_timeline_and_counts_with_type_links_and_the_event_plane_link() {
    let m = manifest();
    let page = m.pages.iter().find(|p| p.id == EVENTS).unwrap();
    assert_eq!(
        page.subtitle,
        "Pushes, branch changes and locks across all repositories."
    );
    assert_eq!(
        page.layout,
        Layout::Grid21(vec![EVENT_TIMELINE.into()], vec![EVENT_COUNTS.into()])
    );
    assert_eq!(page.params, [PARAM_TYPE]);
    let title = |id: &str| m.contributions.iter().find(|c| c.id == id).unwrap().title.clone();
    assert_eq!(
        (title(EVENT_TIMELINE), title(EVENT_COUNTS)),
        ("Timeline".to_string(), "Last 24 h".to_string())
    );
    let tab = m.contributions.iter().find(|c| c.id == REPO_EVENTS).unwrap();
    let Point::EntityTab {
        kind,
        tab,
        tab_label,
        columns,
        params,
    } = &tab.point
    else {
        panic!("{:?}", tab.point)
    };
    assert_eq!(
        (kind.as_str(), tab.as_str(), tab_label.as_str(), *columns),
        (KIND, TAB_EVENTS, "Events", 1)
    );
    assert!(params.is_empty(), "the tab has no type filter");

    let tools: Vec<_> = m
        .actions
        .iter()
        .filter(|a| a.point == ActionPoint::PanelTool(EVENT_TIMELINE.into()))
        .collect();
    let labels: Vec<&str> = tools.iter().map(|a| a.label.as_str()).collect();
    assert_eq!(labels, ["All", "push", "branch", "lock", "unlock"]);
    assert_eq!(tools[0].id, EVENT_ALL);
    assert_eq!(tools[0].then, Then::Link(events_link(None)));
    for (tool, kind) in tools[1..].iter().zip(EVENT_TYPES) {
        let Then::Link(Link::Page { module, page, params }) = &tool.then else {
            panic!("{:?}", tool.then)
        };
        assert_eq!((module.as_str(), page.as_str()), ("lorehub", EVENTS));
        assert_eq!(
            params.get(PARAM_TYPE).map(String::as_str),
            Some(kind),
            "{} narrows to its type",
            tool.id
        );
    }
    for tool in &tools {
        assert!(tool.when_empty, "{} stays on a timeline narrowed to nothing", tool.id);
        assert_eq!((tool.min_role, tool.emphasis), (Role::Viewer, Emphasis::Ghost));
    }
    let plane = m.actions.iter().find(|a| a.id == EVENT_PLANE).unwrap();
    assert_eq!(plane.point, ActionPoint::PanelTool(EVENT_COUNTS.into()));
    assert!(plane.trailing_icon);
    let Then::Link(Link::Page { module, page, params }) = &plane.then else {
        panic!("{:?}", plane.then)
    };
    assert_eq!(
        (module.as_str(), page.as_str()),
        (EVENT_LOG_PAGE_MODULE, EVENT_LOG_PAGE)
    );
    assert!(params.is_empty());
}

fn event_row(id: i64) -> EventRow {
    EventRow {
        id,
        at: "2026-12-01T10:00:00Z".into(),
        at_us: 1_000 + id,
        repository: [7; 16],
        topic: "lorehub.branch_pushed".into(),
        actor: None,
        branch: None,
        branch_name: None,
        path: None,
        owner: None,
        locked: None,
        head: None,
        previous_head: None,
        last_head: None,
        change: None,
    }
}

fn timeline(body: &PanelBody) -> &Timeline {
    match &body.primitive {
        Primitive::Timeline(t) => t,
        other => panic!("a Timeline, got {other:?}"),
    }
}

#[test]
fn a_timeline_pages_by_its_oldest_shown_entry_and_a_narrowed_empty_one_says_no_events_match() {
    let rows: Vec<EventRow> = (0..=EVENT_PAGE_SIZE as i64).rev().map(event_row).collect();
    let body = events_body(rows.clone(), false, true);
    let t = timeline(&body);
    assert_eq!(t.entries.len(), EVENT_PAGE_SIZE);
    assert_eq!(
        t.cursor_before,
        Some(event_cursor_of(&rows[EVENT_PAGE_SIZE - 1])),
        "older than the last shown"
    );
    assert!(t.days && !t.live && !t.date_only);
    assert_eq!(body.meta.as_deref(), Some(EVENT_META));
    assert_eq!(body.foot.as_deref(), Some("Showing 50 events"));

    let tab = events_body(rows[..3].to_vec(), false, false);
    assert_eq!(timeline(&tab).cursor_before, None, "no older page");
    assert_eq!((tab.meta, tab.foot), (None, None), "the tab draws no meta and no count");

    let Primitive::Empty { title, .. } = events_body(Vec::new(), true, true).primitive else {
        panic!("Empty")
    };
    assert_eq!(title, NO_EVENTS_MATCH);
    let none = events_body(Vec::new(), false, true);
    assert!(
        timeline(&none).entries.is_empty(),
        "no event at all is the portal's empty timeline"
    );
    assert_eq!(none.foot, None);

    let before = parse_event_cursor(&event_cursor_of(&rows[3])).unwrap();
    assert_eq!((before.at_us, before.id), (rows[3].at_us, rows[3].id));
    let over = format!("{}.1", MAX_EVENT_CURSOR_MICROS + 1);
    for bad in [
        "",
        "12",
        "a.1",
        "1.",
        "1.-2",
        "1.2.3",
        "-1.1",
        over.as_str(),
        "9223372036854775808.1",
    ] {
        assert_eq!(
            parse_event_cursor(bad).expect_err(bad).status,
            Status::Invalid,
            "{bad:?}"
        );
    }
    for at_us in [0, MAX_EVENT_CURSOR_MICROS] {
        assert_eq!(parse_event_cursor(&format!("{at_us}.1")).unwrap().at_us, at_us);
    }

    let counts = counts_body(&EventCounts {
        pushes: 4,
        created: 3,
        deleted: 1,
        taken: 29,
        released: 22,
    });
    let Primitive::PropertyList(list) = counts.primitive else {
        panic!("PropertyList")
    };
    let items: Vec<(&str, &str)> = list.items.iter().map(|(k, v)| (k.as_str(), v.value.as_str())).collect();
    assert_eq!(
        items,
        [
            ("Pushes", "4"),
            ("Branches created / deleted", "3 / 1"),
            ("Locks taken / released", "29 / 22")
        ]
    );
}

/// An event of `repo` `ago` before now on the branch of 16 bytes of `branch`, with `summary`.
async fn summary_event(
    pool: &PgPool,
    repo: &RepositoryId,
    branch: Option<u8>,
    topic: &str,
    ago: &str,
    actor: Option<&str>,
    summary: &str,
) {
    sqlx::query(
        "INSERT INTO lorehub.events (at, repository, topic, branch, actor, summary) \
         VALUES (now() - $1::text::interval, $2, $3, $4, $5, $6::jsonb)",
    )
    .bind(ago)
    .bind(&repo[..])
    .bind(topic)
    .bind(branch.map(|b| vec![b; 16]))
    .bind(actor)
    .bind(summary)
    .execute(pool)
    .await
    .unwrap();
}

fn verbs(entries: &[TimelineEntry]) -> Vec<&str> {
    entries.iter().map(|e| e.verb.as_str()).collect()
}

#[tokio::test]
async fn the_timelines_read_granted_events_newest_first_by_type_and_page_by_keyset() {
    let Some(pool) = migrated().await else { return };
    let inserted = Inserted::new(&pool);
    let (g, p) = (fresh_id(&pool).await, fresh_id(&pool).await);
    committed(&inserted, &g, &format!("t9i-{}", to_hex(&g)), true, &[(1, "main")]).await;
    committed(&inserted, &p, &format!("t9i-{}", to_hex(&p)), false, &[]).await;
    let lock = "lorehub.lock_changed";
    summary_event(
        &pool,
        &g,
        None,
        "lorehub.repository_changed",
        "6 minutes",
        Some("p0"),
        r#"{"change":"registered"}"#,
    )
    .await;
    let pushed = r#"{"branch_name":"main","previous_head":"aaaaaaaa11","head":"bbbbbbbb22"}"#;
    summary_event(&pool, &g, Some(1), PUSHED, "5 minutes", Some("p1"), pushed).await;
    let created = r#"{"branch_name":"feat","head":"cccccccc33"}"#;
    summary_event(&pool, &g, Some(2), "lorehub.branch_created", "4 minutes", None, created).await;
    let deleted = r#"{"branch_name":"feat","last_head":"dddddddd44"}"#;
    summary_event(&pool, &g, Some(2), "lorehub.branch_deleted", "3 minutes", None, deleted).await;
    let taken = r#"{"path":"Maps/a.umap","owner":"p2","locked":true}"#;
    summary_event(&pool, &g, Some(1), lock, "2 minutes", Some("p2"), taken).await;
    let released = r#"{"path":"Maps/b.umap","owner":"p3","locked":false}"#;
    summary_event(&pool, &g, Some(9), lock, "1 minute", Some("p3"), released).await;
    summary_event(&pool, &p, Some(1), PUSHED, "1 minute", Some("p1"), pushed).await;
    let admin = LorehubAdmin::new(pool.clone(), unused_access(), None, None, None);

    let tab = admin.panel(on(&g, REPO_EVENTS)).await.unwrap();
    let t = timeline(&tab);
    assert_eq!(
        verbs(&t.entries),
        [
            "released",
            "locked",
            "deleted branch",
            "created branch",
            "pushed",
            "registered"
        ]
    );
    assert!(
        t.entries.iter().all(|e| e.target == Some(repo_ref(&g))),
        "every entry names its repository"
    );
    let [released, locked, deleted, created, pushed, registered] = &t.entries[..] else {
        panic!("six entries")
    };
    assert_eq!(released.actor, None, "the owner is not who released it");
    assert_eq!(
        (released.summary.as_str(), released.icon.as_str()),
        ("Maps/b.umap held by", "unlock")
    );
    let badges: Vec<(CellKind, &str)> = released.badges.iter().map(|c| (c.kind, c.value.as_str())).collect();
    assert_eq!(
        badges,
        [(CellKind::User, "p3"), (CellKind::Mono, "0909090")],
        "a gone branch is its short id"
    );
    assert_eq!(released.badges[0].label.as_ref().map(|l| l.kind.as_str()), Some("user"));
    assert_eq!(locked.actor.as_ref().map(|a| a.value.as_str()), Some("p2"));
    assert_eq!(
        (locked.summary.as_str(), locked.tone),
        ("Maps/a.umap", Some(Tone::Warn))
    );
    assert_eq!(
        locked.badges[0].value, "main",
        "a lock's branch is named from lorehub.branch_heads"
    );
    assert_eq!(
        (deleted.detail.as_deref(), deleted.tone),
        (Some("head ddddddd"), Some(Tone::Err))
    );
    assert_eq!(
        (created.detail.as_deref(), created.badges[0].value.as_str()),
        (Some("at ccccccc"), "feat")
    );
    assert_eq!(
        (pushed.detail.as_deref(), pushed.icon.as_str()),
        (Some("aaaaaaa → bbbbbbb"), "up")
    );
    assert_eq!(
        pushed
            .actor
            .as_ref()
            .and_then(|a| a.label.as_ref())
            .map(|l| l.id.as_str()),
        Some("p1")
    );
    assert!(registered.badges.is_empty());
    assert!(
        t.entries[0].at.ends_with('Z') && t.entries[0].at.contains('T'),
        "{}",
        t.entries[0].at
    );
    assert_eq!((tab.meta.as_ref(), tab.foot.as_ref()), (None, None));
    let typed = admin
        .panel(with(on(&g, REPO_EVENTS), PARAM_TYPE, "push"))
        .await
        .unwrap();
    assert_eq!(timeline(&typed).entries.len(), 6, "the tab has no type filter");
    let e = admin.panel(on(&p, REPO_EVENTS)).await.expect_err("pending");
    assert_eq!(e.status, Status::NotFound);

    let mut conn = pool.acquire().await.unwrap();
    for (kind, want) in [
        (EventKind::Push, vec!["pushed"]),
        (EventKind::Branch, vec!["deleted branch", "created branch"]),
        (EventKind::Lock, vec!["locked"]),
        (EventKind::Unlock, vec!["released"]),
    ] {
        let rows = admin_reads::events(&mut conn, Some(&g), Some(kind), None, 10)
            .await
            .unwrap();
        let entries: Vec<TimelineEntry> = rows.iter().map(crate::admin::event_entry).collect();
        assert_eq!(verbs(&entries), want, "{kind:?}");
    }
    assert!(
        admin_reads::events(&mut conn, Some(&p), None, None, 10)
            .await
            .unwrap()
            .is_empty(),
        "pending: hidden"
    );
    let mut ties: Vec<i64> = sqlx::query_scalar(
        "INSERT INTO lorehub.events (at, repository, topic, summary) \
         SELECT now(), $1, $2, '{}'::jsonb FROM generate_series(1, 3) RETURNING id",
    )
    .bind(&g[..])
    .bind(PUSHED)
    .fetch_all(&mut *conn)
    .await
    .unwrap();
    ties.sort_unstable_by(|a, b| b.cmp(a));
    let mut seen = Vec::new();
    let mut before = None;
    loop {
        let rows = admin_reads::events(&mut conn, Some(&g), None, before.as_ref(), 3)
            .await
            .unwrap();
        seen.extend(rows.iter().take(2).map(|r| r.id));
        if rows.len() <= 2 {
            break;
        }
        before = Some(parse_event_cursor(&event_cursor_of(&rows[1])).unwrap());
    }
    assert_eq!(
        seen[..3],
        ties[..],
        "rows sharing one at page by id DESC across the boundary"
    );
    let mut unique = seen.clone();
    unique.sort_unstable();
    unique.dedup();
    assert_eq!(
        (seen.len(), unique.len()),
        (9, 9),
        "every event once across pages: {seen:?}"
    );
    drop(conn);

    let page = admin
        .panel(with(panel_query(EVENT_TIMELINE), PARAM_TYPE, "lock"))
        .await
        .unwrap();
    let t = timeline(&page);
    assert!(t.entries.iter().all(|e| e.verb == "locked"), "{:?}", verbs(&t.entries));
    assert_eq!(page.meta.as_deref(), Some(EVENT_META));
    let bad = admin
        .panel(with(panel_query(EVENT_TIMELINE), PARAM_TYPE, "protect"))
        .await
        .expect_err("no such type");
    assert_eq!(bad.status, Status::Invalid);
    let mut older = panel_query(EVENT_TIMELINE);
    older.before = Some("yesterday".into());
    assert_eq!(admin.panel(older).await.expect_err("malformed").status, Status::Invalid);
    for at_us in [i64::MAX, MAX_EVENT_CURSOR_MICROS + 1] {
        let mut far = panel_query(EVENT_TIMELINE);
        far.before = Some(format!("{at_us}.1"));
        let status = admin.panel(far).await.map(|_| ()).map_err(|e| e.status);
        assert_eq!(status, Err(Status::Invalid), "a cursor at {at_us}");
    }
    for at_us in [0, MAX_EVENT_CURSOR_MICROS] {
        let mut edge = panel_query(EVENT_TIMELINE);
        edge.before = Some(format!("{at_us}.{}", i64::MAX));
        admin
            .panel(edge)
            .await
            .unwrap_or_else(|e| panic!("the edge {at_us} reaches the query: {e:?}"));
    }
}

#[tokio::test]
async fn the_counts_read_the_last_24_hours_of_granted_events_by_kind() {
    let Some(pool) = migrated().await else { return };
    let (a, pending) = (fresh_id(&pool).await, fresh_id(&pool).await);
    let mut tx = pool.begin().await.unwrap();
    exec(&mut tx, "SET TRANSACTION ISOLATION LEVEL REPEATABLE READ", &[]).await;
    let before = admin_reads::event_counts(&mut tx).await.unwrap();
    repo(&mut tx, &a, "t9i-counts", true, "now()").await;
    repo(&mut tx, &pending, "t9i-counts-p", false, "now()").await;
    let lock = |locked: bool| format!(r#"{{"locked":{locked}}}"#);
    let insert = "INSERT INTO lorehub.events (at, repository, topic, summary) \
                  VALUES (now() - $1::text::interval, $2, $3, $4::jsonb)";
    for (repo_id, topic, ago, summary) in [
        (&a, PUSHED, "1 hour", "{}".to_string()),
        (&a, PUSHED, "23 hours", "{}".to_string()),
        (&a, PUSHED, "25 hours", "{}".to_string()),
        (&pending, PUSHED, "1 hour", "{}".to_string()),
        (&a, "lorehub.branch_created", "1 hour", "{}".to_string()),
        (&a, "lorehub.branch_deleted", "1 hour", "{}".to_string()),
        (&a, "lorehub.lock_changed", "1 hour", lock(true)),
        (&a, "lorehub.lock_changed", "2 hours", lock(true)),
        (&a, "lorehub.lock_changed", "1 hour", lock(false)),
        (&a, "lorehub.repository_changed", "1 hour", "{}".to_string()),
    ] {
        sqlx::query(insert)
            .bind(ago)
            .bind(&repo_id[..])
            .bind(topic)
            .bind(summary)
            .execute(&mut *tx)
            .await
            .unwrap();
    }
    let after = admin_reads::event_counts(&mut tx).await.unwrap();
    tx.rollback().await.unwrap();
    let moved = EventCounts {
        pushes: after.pushes - before.pushes,
        created: after.created - before.created,
        deleted: after.deleted - before.deleted,
        taken: after.taken - before.taken,
        released: after.released - before.released,
    };
    assert_eq!(
        moved,
        EventCounts {
            pushes: 2,
            created: 1,
            deleted: 1,
            taken: 2,
            released: 1
        },
        "the last 24 hours of granted repositories only"
    );
}

pub(super) fn server_query(contribution: &str) -> PanelQuery {
    panel_query(contribution)
}

#[test]
fn the_server_page_lays_out_status_then_streams_beside_health_under_one_deadline() {
    let m = manifest();
    let page = m.pages.iter().find(|p| p.id == SERVER).unwrap();
    assert_eq!(page.subtitle, "One loreserver per deployment.");
    assert_eq!(
        page.layout,
        Layout::Rows(vec![
            Layout::Stack(vec![SERVER_STATUS.to_string()]),
            Layout::Grid2(vec![SERVER_STREAMS.to_string()], vec![SERVER_HEALTH.to_string()]),
        ])
    );
    for (id, order, title) in [
        (SERVER_STATUS, 10, "loreserver"),
        (SERVER_STREAMS, 20, "Notification streams"),
        (SERVER_HEALTH, 30, "Health checks"),
    ] {
        let decl = m.contributions.iter().find(|c| c.id == id).unwrap();
        assert_eq!(
            (decl.order, decl.title.as_str(), decl.deadline_ms),
            (order, title, SERVER_DEADLINE_MS),
            "{id}"
        );
    }
    let portal_cut = Duration::from_millis(SERVER_DEADLINE_MS.into());
    assert!(
        SERVER_INFO_BOUND < portal_cut,
        "ServerInfo's own message wins over the portal's cut"
    );
    assert!(
        HEALTH_DEADLINE < portal_cut,
        "the health check's own message wins over the portal's cut"
    );
}

#[tokio::test]
async fn without_a_bridge_or_http_url_the_server_panels_are_unavailable() {
    let (ctx, _module) = try_wired(Arc::new(Silent), env(&[])).unwrap();
    let provider = provider(&ctx);
    for (id, message) in [
        (SERVER_STATUS, NO_LORESERVER),
        (SERVER_STREAMS, NO_LORESERVER),
        (SERVER_HEALTH, NO_HEALTH_URL),
    ] {
        let e = provider.panel(server_query(id)).await.expect_err(id);
        assert_eq!((e.status, e.msg.as_str()), (Status::Unavailable, message), "{id}");
    }
}

#[tokio::test]
async fn the_health_check_needs_only_the_http_url_and_draws_an_ok_or_a_fail_row() {
    for (status, result, more) in [
        ("200 OK", "ok", None),
        ("503 Service Unavailable", "fail", Some("HTTP 503")),
    ] {
        let (addr, _heads) = http_listener(Some(status)).await;
        let url = format!("http://{addr}");
        let (ctx, _module) = try_wired(Arc::new(Silent), env(&[(HTTP_URL_VAR, url.as_str())])).unwrap();
        let body = provider(&ctx).panel(server_query(SERVER_HEALTH)).await.unwrap();
        assert_eq!(
            body.meta.as_deref(),
            Some(format!("HTTP {addr} · on page load").as_str())
        );
        let t = table(&body);
        assert_eq!(t.rows.len(), 1);
        let cells = &t.rows[0].cells;
        assert_eq!(
            (cells[0].value.as_str(), cells[1].value.as_str()),
            ("just now", "GET /health_check")
        );
        assert_eq!(cells[2].value, result, "{status}");
        assert_eq!(
            cells[2].tone,
            Some(if result == "ok" { Tone::Ok } else { Tone::Err }),
            "{status}"
        );
        assert_eq!(cells[2].more.first().map(|c| c.value.as_str()), more, "{status}");
        assert!(cells[3].value.ends_with(" ms"), "{status}: {:?}", cells[3]);
    }
}

#[tokio::test(start_paused = true)]
async fn a_health_check_past_its_deadline_draws_a_timeout_row() {
    let (addr, _heads) = http_listener(None).await;
    let admin = LorehubAdmin::new(lazy_pool(), unused_access(), None, Some(health_target(addr)), None);
    let body = admin.panel(server_query(SERVER_HEALTH)).await.unwrap();
    let cells = &table(&body).rows[0].cells;
    assert_eq!((cells[2].value.as_str(), cells[2].tone), ("fail", Some(Tone::Err)));
    assert!(cells[2].more.is_empty(), "the latency says why: {:?}", cells[2]);
    assert_eq!(cells[3].value, "timeout");
}

#[test]
fn a_failed_health_check_names_its_error() {
    let probe = Probe {
        answer: Err("lorehub: /health_check at http://x: refused".into()),
        took: Duration::from_millis(3),
    };
    let body = health_body("x", &probe);
    let cells = &table(&body).rows[0].cells;
    assert_eq!(cells[2].more[0].value, "lorehub: /health_check at http://x: refused");
    assert_eq!(cells[3].value, "3 ms");
}

/// A provider over `fake`'s bridge, probing `health`.
async fn status_provider(fake: &FakeLore, health: Option<HealthTarget>) -> (LorehubAdmin, String) {
    let addr = fake.serve(None).await;
    let config = config_of(&bridge_vars(&format!("http://{addr}"))).unwrap().unwrap();
    let bridge = Bridge::new(config, Mint::answering(vec![token("t1")]));
    (
        LorehubAdmin::new(lazy_pool(), unused_access(), Some(Arc::new(bridge)), health, None),
        addr.to_string(),
    )
}

fn property<'a>(body: &'a PanelBody, label: &str) -> &'a Cell {
    let Primitive::PropertyList(list) = &body.primitive else {
        panic!("{body:?}")
    };
    &list
        .items
        .iter()
        .find(|(l, _)| l == label)
        .unwrap_or_else(|| panic!("{label}: {list:?}"))
        .1
}

#[tokio::test]
async fn the_status_panel_draws_server_info_endpoints_and_the_health_check() {
    let fake = FakeLore::default();
    fake.state.lock().unwrap().info = ServerInfoResponse {
        version: "0.1.0".into(),
        features: vec!["locks".into(), "lfs".into()],
        settings: [("secret".to_string(), "hidden".to_string())].into(),
        host: Some(HostInfo {
            arch: "x86_64".into(),
            hostname: "lore-1".into(),
            environment: "prod".into(),
            ..Default::default()
        }),
    };
    let (http, _heads) = http_listener(Some("200 OK")).await;
    let (admin, grpc) = status_provider(&fake, Some(health_target(http))).await;
    let body = admin.panel(server_query(SERVER_STATUS)).await.unwrap();
    assert_eq!(body.meta.as_deref(), Some("lore-1"));
    assert_eq!(property(&body, "Version").value, "loreserver 0.1.0");
    assert_eq!(property(&body, "Host").value, "lore-1");
    let endpoints = property(&body, "Endpoints");
    assert_eq!(endpoints.value, format!("gRPC {grpc}"));
    assert_eq!(
        endpoints.more.iter().map(|c| c.value.clone()).collect::<Vec<_>>(),
        [format!("HTTP {http}")]
    );
    let checked = property(&body, "Last health check");
    assert_eq!((checked.value.as_str(), checked.tone), ("ok", Some(Tone::Ok)));
    assert_eq!(checked.more[0].value, "GET /health_check");
    assert!(checked.more[1].value.starts_with("just now · "), "{checked:?}");
    let features = property(&body, "Features");
    assert_eq!(
        (features.value.as_str(), features.more[0].value.as_str()),
        ("locks", "lfs")
    );
    assert_eq!(property(&body, "Platform").value, "x86_64 · prod");
    assert!(!format!("{body:?}").contains("hidden"), "settings are never shown");
}

#[test]
fn the_status_panel_without_an_http_url_or_host_draws_dashes() {
    let body = status_body(&ServerInfoResponse::default(), "g:1", None, None);
    assert_eq!(body.meta.as_deref(), Some("—"));
    assert_eq!(property(&body, "Version").value, "—");
    assert_eq!(property(&body, "Host").value, "—");
    assert!(property(&body, "Endpoints").more.is_empty());
    assert_eq!(property(&body, "Last health check").value, "LORE_HTTP_URL is not set");
    assert_eq!(property(&body, "Features").value, "—");
    assert_eq!(property(&body, "Platform").value, "—");
}

#[tokio::test(start_paused = true)]
async fn a_server_info_that_never_answers_is_unavailable_at_the_provider_bound() {
    let (silent, _heads) = http_listener(None).await;
    let config = config_of(&bridge_vars(&format!("http://{silent}"))).unwrap().unwrap();
    let bridge = Bridge::new(config, Mint::answering(vec![token("t1")]));
    let admin = LorehubAdmin::new(lazy_pool(), unused_access(), Some(Arc::new(bridge)), None, None);
    let started = tokio::time::Instant::now();
    let e = admin.panel(server_query(SERVER_STATUS)).await.expect_err("no answer");
    assert_eq!(
        (e.status, e.msg.as_str()),
        (Status::Unavailable, "loreserver did not answer ServerInfo within 4 s")
    );
    assert!(started.elapsed() >= SERVER_INFO_BOUND);
}

#[tokio::test(start_paused = true)]
async fn a_hung_server_info_and_health_check_answer_within_the_server_deadline() {
    let (silent, _heads) = http_listener(None).await;
    let (silent_http, _http_heads) = http_listener(None).await;
    let config = config_of(&bridge_vars(&format!("http://{silent}"))).unwrap().unwrap();
    let bridge = Bridge::new(config, Mint::answering(vec![token("t1")]));
    let health = Some(health_target(silent_http));
    let admin = LorehubAdmin::new(lazy_pool(), unused_access(), Some(Arc::new(bridge)), health, None);
    let started = tokio::time::Instant::now();
    let e = admin.panel(server_query(SERVER_STATUS)).await.expect_err("no answer");
    let took = started.elapsed();
    assert_eq!(
        (e.status, e.msg.as_str()),
        (Status::Unavailable, "loreserver did not answer ServerInfo within 4 s")
    );
    assert!(
        took >= HEALTH_DEADLINE,
        "the health check ran to its deadline: {took:?}"
    );
    assert!(
        took < Duration::from_millis(SERVER_DEADLINE_MS.into()),
        "the two probes run side by side: {took:?}"
    );
}

fn stream(name: &str, open: bool, opens: usize, last_error: Option<&str>, hints: usize) -> StreamRow {
    StreamRow {
        name: name.into(),
        open,
        opens,
        last_error: last_error.map(Into::into),
        hints,
    }
}

#[test]
fn the_streams_panel_draws_running_degraded_and_down_rows_by_name() {
    let body = streams_body(vec![
        stream("b-reopened", true, 3, Some("lorehub: Subscribe: Unavailable: gone"), 1),
        stream("a-open", true, 1, None, 12),
        stream("c-reopening", false, 1, Some("lorehub: the Subscribe stream ended"), 0),
        stream("d-never", false, 0, None, 0),
    ]);
    assert_eq!(
        (body.meta.as_deref(), body.foot.as_deref()),
        (Some(STREAMS_META), Some(STREAMS_FOOT))
    );
    let Primitive::ServiceStatus(ServiceStatus {
        items,
        columns,
        value_label,
    }) = &body.primitive
    else {
        panic!("{body:?}")
    };
    assert_eq!((*columns, value_label.as_deref()), (1, Some("events")));
    let drawn: Vec<(&str, ServiceState, Option<&str>, Option<&str>)> = items
        .iter()
        .map(|i| (i.name.as_str(), i.state, i.value.as_deref(), i.note.as_deref()))
        .collect();
    assert_eq!(
        drawn,
        [
            ("a-open", ServiceState::Running, Some("12 events"), None),
            (
                "b-reopened",
                ServiceState::Running,
                Some("1 event"),
                Some("reopened 2× since this replica took the lead; last error: lorehub: Subscribe: Unavailable: gone"),
            ),
            (
                "c-reopening",
                ServiceState::Degraded,
                Some("0 events"),
                Some("last error: lorehub: the Subscribe stream ended")
            ),
            (
                "d-never",
                ServiceState::Down,
                Some("0 events"),
                Some("waiting for its first open")
            ),
        ]
    );
    assert!(items.iter().all(|i| i.history.is_empty()), "no history bars");
}

#[tokio::test]
async fn the_streams_panel_shows_only_the_leader_s_streams_by_repository_name() {
    let Some(pool) = migrated().await else { return };
    let inserted = Inserted::new(&pool);
    let (named, unknown) = (fresh_id(&pool).await, fresh_id(&pool).await);
    let name = format!("t9j-{}", to_hex(&named));
    committed(&inserted, &named, &name, true, &[]).await;
    let lead = Arc::new(Health::new(Duration::from_secs(60)));
    let admin = LorehubAdmin::new(pool.clone(), unused_access(), None, None, None).leading_by(lead.clone());

    let body = admin.panel(server_query(SERVER_STREAMS)).await.unwrap();
    let Primitive::Empty { title, .. } = &body.primitive else {
        panic!("{body:?}")
    };
    assert_eq!(title, NOT_LEADER, "a follower shows no streams");

    lead.lead();
    let body = admin.panel(server_query(SERVER_STREAMS)).await.unwrap();
    let Primitive::Empty { title, .. } = &body.primitive else {
        panic!("{body:?}")
    };
    assert_eq!(title, NO_STREAMS);

    lead.streams().show(named, Arc::new(Activity::default()));
    lead.streams().show(unknown, Arc::new(Activity::default()));
    let body = admin.panel(server_query(SERVER_STREAMS)).await.unwrap();
    let Primitive::ServiceStatus(status) = &body.primitive else {
        panic!("{body:?}")
    };
    let mut names: Vec<&str> = status.items.iter().map(|i| i.name.as_str()).collect();
    names.sort();
    let hex = to_hex(&unknown);
    let mut want = vec![name.as_str(), hex.as_str()];
    want.sort();
    assert_eq!(names, want, "a repository with no granted row shows its id");
    assert!(status.items.iter().all(|i| i.state == ServiceState::Down));
}

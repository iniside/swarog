//! The control-plane portal routes. Each handler resolves a typed view model through the
//! engine and renders it through the templates in `crate::render`.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::middleware;
use axum::response::Response;
use axum::routing::get;
use axum::{Form, Router};
use axum_extra::extract::CookieJar;
use controlplane::{
    ActionPoint, ContributionDecl, EntityRef, InvokeCall, InvokeOutcome, Manifest, PanelBody,
    PanelQuery, Point, PrepareCall, Primitive, Then,
};
use crate::engine::actions::{self, Chrome, Claim, Claimant, Flash, FlashTone, FormRow, Invoked, StoredSpec};
use crate::engine::columns;
use crate::engine::labels;
use crate::engine::forms;
use crate::engine::manifests::Snapshot;
use crate::engine::panels::{self, PanelState, PanelView};
use crate::engine::roles::{self, Operator};
use crate::engine::search;
use crate::engine::Engine;
use crate::render::{
    self, ActionResultView, Crumb, DashboardView, EntityView, FormFrame, FormInstance, LayoutRow,
    MenuView, ModalSpec, PageView, PanelInput, SearchGroupView, SearchView, SlotView, TabView,
};
use crate::{see_other, AdminState};

mod replies;
mod views;

pub(crate) use views::{action_item, panel_form_save, panel_tools, slot};

use replies::{html, is_htmx, missing_page, not_found, redirect, screen, toast, toast_as, Missing};
use views::{action_items, action_url, in_tiles, nav_sections, section_crumb, shell};

#[derive(Clone)]
pub(crate) struct Portal {
    pub(crate) st: Arc<AdminState>,
    pub(crate) engine: Arc<Engine>,
}

pub(crate) fn router(portal: Portal) -> Router {
    Router::new()
        .route("/admin", get(dashboard))
        .route("/admin/p/:module/:page", get(page))
        .route("/admin/e/:kind/:id", get(entity))
        .route("/admin/_panel/:module/:contribution", get(panel))
        .route("/admin/_menu/:kind/:id", get(menu))
        .route("/admin/_search", get(search_route))
        .route("/admin/_action/:module/:action", get(action_modal).post(action_submit))
        .layer(middleware::from_fn(crate::security_headers))
        .with_state(portal)
}

// ---------------------------------------------------------------------------
// Shared resolution
// ---------------------------------------------------------------------------

struct Ctx {
    csrf: String,
    operator: Operator,
}

async fn authorize(p: &Portal, jar: &CookieJar, is_post: bool) -> Result<Ctx, Box<Response>> {
    let authed = p.st.gate(jar, is_post).await?;
    let operator = roles::resolve(&p.st, &authed).await?;
    Ok(Ctx { csrf: authed.csrf, operator })
}

fn nav_key(module: &str, id: &str) -> String {
    format!("{module}/{id}")
}

fn panel_url(module: &str, contribution: &str) -> String {
    format!("/admin/_panel/{}/{}", render::encode(module), render::encode(contribution))
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

/// `GET /admin?range=`.
async fn dashboard(
    State(p): State<Portal>,
    jar: CookieJar,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let ctx = match authorize(&p, &jar, false).await {
        Ok(c) => c,
        Err(r) => return *r,
    };
    let snapshot = p.engine.snapshot();
    let range = match panels::parse_range(query.get(panels::QUERY_RANGE).map(String::as_str)) {
        Ok(range) => range,
        Err(detail) => {
            let miss =
                Missing { status: StatusCode::BAD_REQUEST, what: "/admin".to_string(), title: "Bad request", detail };
            return missing_page(&p, &ctx, &snapshot, &headers, &query, miss).await;
        }
    };
    let pick = |point: Point| {
        snapshot
            .contributions(|pt| *pt == point)
            .into_iter()
            .map(|(m, c)| {
                let mut s = slot(&ctx.operator, m, c, None, false);
                s.url = render::with_param(&s.url, &[], panels::QUERY_RANGE, Some(panels::range_key(range)));
                s
            })
            .collect::<Vec<_>>()
    };
    let crumbs = vec![Crumb { label: "Dashboard".to_string(), href: None }];
    let view = DashboardView {
        shell: shell(&p, &ctx, &snapshot, &query, None, crumbs).await,
        subtitle: crate::dashboard_subtitle(p.st.deployment.as_deref()),
        tiles: pick(Point::DashboardTile),
        attention: pick(Point::DashboardAttention),
        panels: pick(Point::DashboardPanel),
        wide: pick(Point::DashboardWide),
        ranges: render::ranges(range),
    };
    screen(&p, "dashboard", &view)
}

/// `GET /admin/p/{module}/{page}`.
async fn page(
    State(p): State<Portal>,
    jar: CookieJar,
    headers: HeaderMap,
    Path((module, page_id)): Path<(String, String)>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let ctx = match authorize(&p, &jar, false).await {
        Ok(c) => c,
        Err(r) => return *r,
    };
    let snapshot = p.engine.snapshot();
    let Some((manifest, _)) = snapshot.route(&module) else {
        let miss = Missing {
            status: StatusCode::NOT_FOUND,
            what: module.clone(),
            title: "Unknown module",
            detail: format!("No module serves “{module}”."),
        };
        return missing_page(&p, &ctx, &snapshot, &headers, &query, miss).await;
    };
    let Some(decl) = manifest.pages.iter().find(|pg| pg.id == page_id) else {
        let miss = Missing {
            status: StatusCode::NOT_FOUND,
            what: format!("{module}/{page_id}"),
            title: "Unknown page",
            detail: format!("The {module} module declares no page “{page_id}”."),
        };
        return missing_page(&p, &ctx, &snapshot, &headers, &query, miss).await;
    };
    let layout = render::layout_rows(&decl.layout);
    // A `Link::Page` reaches every panel the page places, tiles and columns alike, through
    // the typed search and queue-state keys and the keys the page declares.
    let forwarded: Vec<(String, String)> = [render::QUERY_SEARCH, render::QUERY_STATE]
        .into_iter()
        .chain(decl.params.iter().map(String::as_str))
        .filter_map(|key| query.get(key).map(|value| (key.to_string(), value.clone())))
        .collect();
    let mut missing = Vec::new();
    let mut slots = |ids: &[String]| -> Vec<SlotView> {
        ids.iter()
            .filter_map(|id| {
                let found = manifest.contributions.iter().find(|c| &c.id == id);
                if found.is_none() {
                    missing.push(id.clone());
                }
                found.map(|c| {
                    let mut s = slot(&ctx.operator, &module, c, None, in_tiles(manifest, c));
                    s.url = render::with_param(&s.url, &forwarded, "", None);
                    s
                })
            })
            .collect()
    };
    let tiles = slots(&decl.tiles);
    let rows: Vec<LayoutRow> = layout
        .into_iter()
        .map(|(layout, ids)| LayoutRow {
            layout,
            columns: ids
                .into_iter()
                .map(&mut slots)
                .collect(),
        })
        .collect();
    let head_actions = decl
        .head_actions
        .iter()
        .filter_map(|id| manifest.actions.iter().find(|a| &a.id == id))
        .filter(|a| !matches!(a.point, ActionPoint::PanelForm(_)) && !manifest.is_mode_action(&a.id))
        .map(|a| action_item(&ctx.operator, &ctx.csrf, &module, manifest, a, None))
        .collect();
    let entry = snapshot.nav.iter().find(|n| n.module == module && n.page == page_id);
    let sections = nav_sections(&snapshot);
    let mut crumbs: Vec<Crumb> = entry.and_then(|n| section_crumb(&sections, &n.section)).into_iter().collect();
    crumbs.push(Crumb { label: decl.title.clone(), href: None });
    let active = entry.map(|n| nav_key(&n.module, &n.id));
    let view = PageView {
        shell: shell(&p, &ctx, &snapshot, &query, active, crumbs).await,
        module: module.clone(),
        title: decl.title.clone(),
        subtitle: decl.subtitle.clone(),
        head_actions,
        tiles,
        rows,
        missing,
    };
    screen(&p, "page", &view)
}

/// `GET /admin/e/{kind}/{id}?tab=`.
async fn entity(
    State(p): State<Portal>,
    jar: CookieJar,
    headers: HeaderMap,
    Path((kind, id)): Path<(String, String)>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let ctx = match authorize(&p, &jar, false).await {
        Ok(c) => c,
        Err(r) => return *r,
    };
    let snapshot = p.engine.snapshot();
    let Some((owner, kind_decl)) = snapshot.kind_owner(&kind) else {
        let miss = Missing {
            status: StatusCode::NOT_FOUND,
            what: format!("{kind}:{id}"),
            title: "Unknown entity kind",
            detail: format!("No module declares the entity kind “{kind}”."),
        };
        return missing_page(&p, &ctx, &snapshot, &headers, &query, miss).await;
    };
    let entity = EntityRef { kind: kind.clone(), id: id.clone() };
    let op = &ctx.operator;
    let headers = snapshot
        .contributions(|pt| matches!(pt, Point::EntityHeader(k) if *k == kind))
        .into_iter()
        .map(|(m, c)| slot(op, m, c, Some(&entity), false))
        .collect();
    let summaries = snapshot
        .contributions(|pt| matches!(pt, Point::EntitySummary(k) if *k == kind))
        .into_iter()
        .map(|(m, c)| slot(op, m, c, Some(&entity), false))
        .collect();
    let tab_decls = snapshot.contributions(|pt| matches!(pt, Point::EntityTab { kind: k, .. } if *k == kind));
    let mut tabs: Vec<TabView> = Vec::new();
    for (m, c) in &tab_decls {
        if let Point::EntityTab { tab, tab_label, .. } = &c.point {
            let (down, readonly) = (!snapshot.module_ok(m), c.readonly.is_some());
            match tabs.iter_mut().find(|t| &t.id == tab) {
                Some(t) => {
                    t.down |= down;
                    t.readonly |= readonly;
                }
                None => {
                    let url = render::entity_tab_url(&entity, tab, &BTreeMap::new());
                    let counts = Vec::new();
                    tabs.push(TabView { id: tab.clone(), label: tab_label.clone(), url, counts, down, readonly });
                }
            }
        }
    }
    for (m, c) in snapshot.contributions(|pt| matches!(pt, Point::EntityTabCount { kind: k, .. } if *k == kind)) {
        if let Point::EntityTabCount { tab, .. } = &c.point {
            if let Some(t) = tabs.iter_mut().find(|t| &t.id == tab && !(t.down && !snapshot.module_ok(m))) {
                t.counts.push(slot(op, m, c, Some(&entity), false));
            }
        }
    }
    let selected_tab = query
        .get(render::QUERY_TAB)
        .filter(|t| tabs.iter().any(|x| &&x.id == t))
        .cloned()
        .or_else(|| tabs.first().map(|t| t.id.clone()));
    let selected: Vec<&(&str, &ContributionDecl)> = tab_decls
        .iter()
        .filter(|(_, c)| matches!(&c.point, Point::EntityTab { tab, .. } if Some(tab) == selected_tab.as_ref()))
        .collect();
    let tab_grid = selected
        .first()
        .is_some_and(|(_, c)| matches!(c.point, Point::EntityTab { columns: 2, .. }));
    // A `Link::EntityTab` reaches each panel of the selected tab through the keys that panel's
    // `Point::EntityTab::params` declare.
    let tab_panels = selected
        .iter()
        .map(|(m, c)| {
            let mut s = slot(op, m, c, Some(&entity), false);
            if let Point::EntityTab { params, .. } = &c.point {
                let entity_key = ("entity".to_string(), render::entity_param(&entity));
                let forwarded: Vec<(String, String)> = std::iter::once(entity_key)
                    .chain(params.iter().filter_map(|key| query.get(key).map(|value| (key.clone(), value.clone()))))
                    .collect();
                s.url = render::with_param(&panel_url(m, &c.id), &forwarded, "", None);
            }
            s
        })
        .collect();
    let on_tab = |k: &String, tab: &String| *k == kind && Some(tab) == selected_tab.as_ref();
    let tab_tiles = snapshot
        .contributions(|pt| matches!(pt, Point::EntityTabTile { kind: k, tab } if on_tab(k, tab)))
        .into_iter()
        .map(|(m, c)| slot(op, m, c, Some(&entity), false))
        .collect();
    let header_actions =
        action_items(&snapshot, &ctx, Some(&entity), |pt| matches!(pt, ActionPoint::HeaderAction(k) if *k == kind));
    let has_menu = snapshot
        .modules
        .values()
        .flat_map(|r| r.manifest.actions.iter())
        .any(|a| matches!(&a.point, ActionPoint::RowAction(k) if *k == kind));
    let entry = snapshot.nav.iter().find(|n| n.module == owner);
    let sections = nav_sections(&snapshot);
    let mut crumbs: Vec<Crumb> = entry.and_then(|n| section_crumb(&sections, &n.section)).into_iter().collect();
    if let Some(n) = entry {
        crumbs.push(Crumb { label: n.label.clone(), href: Some(render::page_url(&n.module, &n.page)) });
    }
    crumbs.push(Crumb { label: id.clone(), href: None });
    let active = entry.map(|n| nav_key(&n.module, &n.id));
    let view = EntityView {
        shell: shell(&p, &ctx, &snapshot, &query, active, crumbs).await,
        kind_label: kind_decl.label.clone(),
        avatar_color: render::avatar_color(&id),
        avatar_initials: render::initials(&id),
        menu_url: has_menu.then(|| format!("/admin/_menu/{}/{}", render::encode(&kind), render::encode(&id))),
        entity_id: id,
        headers,
        summaries,
        header_actions,
        tabs,
        selected_tab,
        tab_grid,
        tab_tiles,
        tab_panels,
    };
    screen(&p, "entity", &view)
}

/// `GET /admin/_panel/{module}/{contribution}?entity=kind:id&...` — one panel; every
/// state answers 200 so the fragment swaps in.
async fn panel(
    State(p): State<Portal>,
    jar: CookieJar,
    Path((module, contribution)): Path<(String, String)>,
    Query(mut query): Query<BTreeMap<String, String>>,
) -> Response {
    let ctx = match authorize(&p, &jar, false).await {
        Ok(c) => c,
        Err(r) => return *r,
    };
    let snapshot = p.engine.snapshot();
    let Some((manifest, decl)) = snapshot
        .route(&module)
        .and_then(|(m, _)| m.contributions.iter().find(|c| c.id == contribution).map(|c| (m, c)))
    else {
        return not_found(&p, &format!("{module}/{contribution}"));
    };
    let drawn_by = match decl.point {
        Point::EntityListColumn { .. } => Some("a list column; its table draws it"),
        Point::EntityLabel { .. } => Some("an entity label; the refs it names draw it"),
        _ => None,
    };
    if let Some(drawn_by) = drawn_by {
        return toast(&p, StatusCode::NOT_FOUND, format!("{module}/{contribution} is {drawn_by}"));
    }
    let raw_entity = query.remove("entity");
    let entity = match &raw_entity {
        None => None,
        Some(raw) => match actions::parse_entity(raw) {
            Some(e) => Some(e),
            None => return toast(&p, StatusCode::BAD_REQUEST, "entity must be kind:id".to_string()),
        },
    };
    let raw_range = query.remove(panels::QUERY_RANGE);
    let search = query.remove(render::QUERY_SEARCH);
    let cursor = query.remove(render::QUERY_CURSOR);
    let before = query.remove(render::QUERY_BEFORE);
    let queue_state = query.remove(render::QUERY_STATE);
    let declared = panels::declared_params(manifest, decl);
    // The one place deciding that an empty filter value (a select's "all" option) narrows
    // nothing: it never reaches a provider's `PanelQuery.params`, local or remote, nor the
    // panel's own URLs. Every non-empty value is a real value, `"any"` included.
    query.retain(|key, value| declared.contains(key.as_str()) && !value.is_empty());
    let mut kept = query.clone();
    let typed = [
        (panels::QUERY_RANGE, &raw_range),
        (render::QUERY_SEARCH, &search),
        (render::QUERY_CURSOR, &cursor),
        (render::QUERY_BEFORE, &before),
        (render::QUERY_STATE, &queue_state),
    ];
    kept.extend(typed.into_iter().filter_map(|(key, value)| value.clone().map(|v| (key.to_string(), v))));
    let mut url_query: Vec<(String, String)> = raw_entity.into_iter().map(|e| ("entity".to_string(), e)).collect();
    url_query.extend(kept);
    let range = if panels::is_dashboard(&decl.point) {
        match panels::parse_range(raw_range.as_deref()) {
            Ok(range) => Some(range),
            Err(msg) => return toast(&p, StatusCode::BAD_REQUEST, msg),
        }
    } else {
        None
    };
    let req = PanelQuery {
        module: module.clone(),
        contribution: contribution.clone(),
        entity: entity.clone(),
        search: search.clone(),
        cursor,
        before,
        queue_state,
        range,
        params: query,
        refs: Vec::new(),
    };
    let mut view: PanelView = panels::resolve(&p.engine, &snapshot, &ctx.operator, &module, decl, req).await;
    let mut form = None;
    let form_body = match (view.state, &view.body) {
        (PanelState::Ok, Some(body @ PanelBody { primitive: Primitive::Form(_), .. })) => Some(body.clone()),
        _ => None,
    };
    if let Some(mut body) = form_body {
        match panel_form_instance(&p, &ctx, manifest, &module, decl, entity.as_ref(), &mut body).await {
            Ok(Some((post_url, form_id))) => {
                form = Some((post_url, form_id));
                view.body = Some(body);
            }
            Ok(None) => {
                view.state = PanelState::Readonly;
                view.body = Some(body);
            }
            Err(msg) => {
                view.state = PanelState::Error;
                view.body = None;
                view.error = Some(msg);
            }
        }
    }
    let list_columns = match (view.state, view.body.as_ref().map(|b| &b.primitive)) {
        (PanelState::Ok | PanelState::Readonly, Some(Primitive::DataTable(table))) => match &table.list_columns_for {
            Some(kind) => columns::fan_out(&snapshot, &ctx.operator, kind, columns::refs(table, kind)).await,
            None => Vec::new(),
        },
        _ => Vec::new(),
    };
    let labels = match &view.body {
        Some(body) => labels::pass(&snapshot, &ctx.operator, &body.primitive).await,
        None => labels::Labels::new(),
    };
    let tools = panel_tools(&ctx.operator, &ctx.csrf, &module, manifest, &contribution);
    let row_menu_kinds: Vec<String> = snapshot
        .modules
        .values()
        .flat_map(|r| r.manifest.actions.iter())
        .filter_map(|a| match &a.point {
            ActionPoint::RowAction(kind) => Some(kind.clone()),
            _ => None,
        })
        .collect();
    let header_kinds: Vec<String> = snapshot
        .contributions(|pt| matches!(pt, Point::EntityHeader(_)))
        .into_iter()
        .filter_map(|(_, c)| match &c.point {
            Point::EntityHeader(kind) => Some(kind.clone()),
            _ => None,
        })
        .collect();
    let path = panel_url(&module, &contribution);
    let fallback = entity.as_ref().map(|e| e.id.clone()).unwrap_or_default();
    let no_errors = BTreeMap::new();
    let input = PanelInput {
        module: &view.module,
        contribution: &view.contribution,
        title: &view.title,
        icon: &decl.icon,
        mode: render::mode_of(&decl.point, in_tiles(manifest, decl)),
        state: view.state,
        path: &path,
        query: &url_query,
        entity: entity.as_ref(),
        search: search.as_deref(),
        error: view.error.as_deref(),
        age_s: view.age_s,
        last_value: view.last_value.as_ref(),
        min_role: crate::role_name(decl.min_role),
        fallback_title: &fallback,
        readonly: decl.readonly.as_deref(),
        body: view.body.as_ref(),
        actions: &tools,
        list_columns: &list_columns,
        labels: &labels,
        row_menu_kinds: &row_menu_kinds,
        header_kinds: &header_kinds,
        csrf: &ctx.csrf,
        form: form.map(|(post_url, form_id)| FormInstance {
            post_url,
            form_id,
            posted: None,
            errors: &no_errors,
            banner: None,
            locked: false,
        }),
    };
    let rendered = render::panel(&input);
    html(StatusCode::OK, render::fragment(&p.st.env, "primitives.html", "panel_fragment", &rendered))
}

/// The form instance an `ok` Form panel's `body` posts as, storing the form with its
/// chrome: `Ok(None)` (readonly) when the viewer may use no action of the form, `Err` (an
/// error panel) when the spec cannot be served or the instance cannot be stored. A form
/// without modes posts as the contribution's one `PanelForm` action. A form with modes keeps
/// only the modes the viewer is admitted to, in `body` as well, and posts as the first one's
/// action; the submit runs the action of the mode it names.
async fn panel_form_instance(
    p: &Portal,
    ctx: &Ctx,
    manifest: &Manifest,
    module: &str,
    decl: &ContributionDecl,
    entity: Option<&EntityRef>,
    body: &mut PanelBody,
) -> Result<Option<(String, String)>, String> {
    let point = ActionPoint::PanelForm(decl.id.clone());
    let Primitive::Form(spec) = &mut body.primitive else {
        return Ok(None);
    };
    let action = if spec.modes.is_empty() {
        let saves = manifest.actions.iter().filter(|a| a.point == point).count();
        if saves > 1 {
            return Err(format!("Form unavailable: {saves} PanelForm actions and the form names no mode"));
        }
        let Some((action, _)) = panel_form_save(&ctx.operator, module, manifest, &decl.id) else {
            return Ok(None);
        };
        let errors = controlplane::form_spec_errors(spec);
        if !errors.is_empty() {
            return Err(format!("Form unavailable: {}", errors.join("; ")));
        }
        action
    } else {
        let mut errors = controlplane::form_spec_errors(spec);
        errors.extend(controlplane::form_mode_errors(manifest, &point, spec));
        if !errors.is_empty() {
            return Err(format!("Form unavailable: {}", errors.join("; ")));
        }
        if actions::admit_modes(&ctx.operator, manifest, spec).is_err() {
            return Ok(None);
        }
        let first = spec.modes.first().and_then(|m| manifest.actions.iter().find(|a| a.id == m.action));
        let Some(action) = first else {
            return Ok(None);
        };
        render::seen::record(&action.point);
        action
    };
    let post_url = action_url(module, &action.id);
    let form = spec.clone();
    let stored = StoredSpec::Form { form: Box::new(form), chrome: Chrome::of(body) };
    let mint = forms::Mint {
        login: &ctx.operator.login,
        module,
        action: &action.id,
        contribution: Some(&decl.id),
        entity,
        item: None,
        items: &[],
        spec: &stored,
    };
    match forms::mint(&p.st.pool, &decl.id, &mint).await {
        Ok(form_id) => Ok(Some((post_url, form_id))),
        Err(err) => {
            tracing::error!(%err, module, contribution = %decl.id, "admin forms: minting a panel form failed");
            Err("Form unavailable".to_string())
        }
    }
}

/// `GET /admin/_menu/{kind}/{id}` — the row actions for one entity, grouped by module.
async fn menu(State(p): State<Portal>, jar: CookieJar, Path((kind, id)): Path<(String, String)>) -> Response {
    let ctx = match authorize(&p, &jar, false).await {
        Ok(c) => c,
        Err(r) => return *r,
    };
    let snapshot = p.engine.snapshot();
    let entity = EntityRef { kind: kind.clone(), id };
    let items =
        action_items(&snapshot, &ctx, Some(&entity), |pt| matches!(pt, ActionPoint::RowAction(k) if *k == kind));
    let view = MenuView {
        entity,
        groups: render::menu_groups(items, |m| !snapshot.module_ok(m)),
        complete: snapshot.complete(),
    };
    html(StatusCode::OK, render::fragment(&p.st.env, "primitives.html", "menu", &view))
}

/// `GET /admin/_search?q=&kind=`.
async fn search_route(
    State(p): State<Portal>,
    jar: CookieJar,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if let Err(r) = authorize(&p, &jar, false).await {
        return *r;
    }
    let q = query.get("q").cloned().unwrap_or_default();
    let kind = query.get("kind").cloned().unwrap_or_default();
    if q.len() > search::MAX_QUERY_BYTES {
        return toast(&p, StatusCode::BAD_REQUEST, format!("q exceeds {} bytes", search::MAX_QUERY_BYTES));
    }
    let snapshot = p.engine.snapshot();
    let groups = search::run(&snapshot, &q, &kind)
        .await
        .into_iter()
        .map(|g| SearchGroupView {
            module: g.module,
            label: g.label,
            icon: g.icon,
            hits: g.hits.iter().map(render::search_hit).collect(),
            error: g.error,
        })
        .collect();
    let view = SearchView::new(q, kind, groups);
    html(StatusCode::OK, render::fragment(&p.st.env, "primitives.html", "search", &view))
}

fn modal_spec(spec: &StoredSpec) -> Option<ModalSpec<'_>> {
    match spec {
        StoredSpec::Form { form, .. } => Some(ModalSpec::Form(form)),
        StoredSpec::Confirm(confirm) => Some(ModalSpec::Confirm(confirm)),
        StoredSpec::Click => None,
    }
}

/// `GET /admin/_action/{module}/{action}?entity=kind:id&item=` (or `&items=` repeated, for a
/// `multi` action on selected rows) — the modal of a `Then::Form` or `Then::Confirm` action
/// over a freshly minted form instance that stores the item or the set; a `prepare` action's
/// spec comes from its provider for that item or set.
async fn action_modal(
    State(p): State<Portal>,
    jar: CookieJar,
    headers: HeaderMap,
    Path((module, action)): Path<(String, String)>,
    Query(query): Query<Vec<(String, String)>>,
) -> Response {
    let ctx = match authorize(&p, &jar, false).await {
        Ok(c) => c,
        Err(r) => return *r,
    };
    let snapshot = p.engine.snapshot();
    let Some(found) = actions::find(&snapshot, &module, &action) else {
        return not_found(&p, &format!("{module}/{action}"));
    };
    if let Err(refusal) = actions::admit(&ctx.operator, found.manifest, found.decl) {
        return toast(&p, StatusCode::FORBIDDEN, refusal.hint());
    }
    if let Then::Link(link) = &found.decl.then {
        return redirect(&headers, &render::link_url(link));
    }
    let declared = match &found.decl.then {
        _ if matches!(found.decl.point, ActionPoint::PanelForm(_)) => None,
        Then::Form(form) => Some(StoredSpec::Form { form: Box::new(form.clone()), chrome: Chrome::default() }),
        Then::Confirm(confirm) => Some(StoredSpec::Confirm(confirm.clone())),
        Then::Invoke | Then::Link(_) | Then::Copy => None,
    };
    let Some(declared) = declared else {
        return toast(&p, StatusCode::BAD_REQUEST, format!("{module}/{action} has no modal"));
    };
    let entity = match actions::first(&query, "entity") {
        None => None,
        Some(raw) => match actions::parse_entity(raw) {
            Some(e) => Some(e),
            None => return toast(&p, StatusCode::BAD_REQUEST, "entity must be kind:id".to_string()),
        },
    };
    let item = actions::first(&query, render::QUERY_ITEM);
    if item.is_some_and(|i| !actions::validate_item(i)) {
        return toast(&p, StatusCode::BAD_REQUEST, "item is empty, too long or has control characters".to_string());
    }
    let posted: Vec<&str> = query.iter().filter(|(k, _)| k == render::QUERY_ITEMS).map(|(_, v)| v.as_str()).collect();
    let items = if posted.is_empty() {
        Vec::new()
    } else {
        if !found.decl.multi {
            return toast(&p, StatusCode::BAD_REQUEST, format!("{module}/{action} does not run on selected rows"));
        }
        if let Some(error) = controlplane::multi_decl_error(found.decl) {
            return toast(&p, StatusCode::SERVICE_UNAVAILABLE, format!("This action cannot be opened: {error}"));
        }
        if item.is_some() {
            return toast(&p, StatusCode::BAD_REQUEST, "an item and selected rows were both given".to_string());
        }
        match actions::item_set(posted) {
            Ok(items) => items,
            Err(msg) => return toast(&p, StatusCode::BAD_REQUEST, msg),
        }
    };
    let mut spec = if found.decl.prepare {
        let req = PrepareCall {
            module: module.clone(),
            action: action.clone(),
            entity: entity.clone(),
            item: item.map(str::to_string),
            items: items.clone(),
            operator: ctx.operator.login.clone(),
        };
        let prepared = actions::prepare(found.face.as_ref(), req).await;
        match actions::prepared_spec(&found.decl.then, prepared) {
            Ok(spec) => spec,
            Err((status, msg)) => {
                tracing::warn!(module = %module, action = %action, %status, %msg, "admin: preparing a modal failed");
                return toast(&p, status, msg);
            }
        }
    } else {
        declared
    };
    if let StoredSpec::Form { form, .. } = &mut spec {
        if !form.modes.is_empty() {
            if !items.is_empty() {
                let msg = format!("This action cannot be opened: {module}/{action} prepared a form with modes for selected rows");
                return toast(&p, StatusCode::SERVICE_UNAVAILABLE, msg);
            }
            let errors = controlplane::form_mode_errors(found.manifest, &found.decl.point, form);
            if !errors.is_empty() {
                let msg = format!("This action cannot be opened: {}", errors.join("; "));
                return toast(&p, StatusCode::SERVICE_UNAVAILABLE, msg);
            }
            if let Err(refusal) = actions::admit_modes(&ctx.operator, found.manifest, form) {
                return toast(&p, StatusCode::FORBIDDEN, refusal.hint());
            }
        }
    }
    let Some(shown) = modal_spec(&spec) else {
        return toast(&p, StatusCode::BAD_REQUEST, format!("{module}/{action} has no modal"));
    };
    let mint = forms::Mint {
        login: &ctx.operator.login,
        module: &module,
        action: &action,
        contribution: None,
        entity: entity.as_ref(),
        item,
        items: &items,
        spec: &spec,
    };
    let form_id = match forms::mint(&p.st.pool, &action, &mint).await {
        Ok(id) => id,
        Err(err) => {
            tracing::error!(%err, module = %module, action = %action, "admin forms: minting a modal form failed");
            return toast(&p, StatusCode::SERVICE_UNAVAILABLE, "Form unavailable".to_string());
        }
    };
    let post_url = action_url(&module, &action);
    let view = render::modal(found.decl, shown, post_url, ctx.csrf, form_id, None, &BTreeMap::new());
    html(StatusCode::OK, render::fragment(&p.st.env, "modal.html", "modal", &view))
}

/// The answer to a click or submit that a claim already holds or completed: never an error.
const REPEATED: &str = "Already submitted — this action is being processed or has completed";

/// One POST to `/admin/_action/{module}/{action}` after CSRF and action lookup.
struct Submit<'a> {
    p: &'a Portal,
    headers: &'a HeaderMap,
    snapshot: &'a Snapshot,
    found: &'a actions::Found<'a>,
    operator: &'a Operator,
    csrf: &'a str,
    who: Claimant,
    body: &'a [(String, String)],
}

/// `POST /admin/_action/{module}/{action}`: CSRF → action lookup → a form instance
/// (`_form`) or a token-less click claim → checks → invoke → settle → `admin.action` →
/// outcome mapping (Ok and NoOp are a 303 PRG carrying the flash token).
async fn action_submit(
    State(p): State<Portal>,
    jar: CookieJar,
    headers: HeaderMap,
    Path((module, action)): Path<(String, String)>,
    Form(body): Form<Vec<(String, String)>>,
) -> Response {
    let authed = match p.st.gate(&jar, true).await {
        Ok(a) => a,
        Err(r) => return *r,
    };
    if p.st.check_csrf(&authed, &body).is_some() {
        return toast(&p, StatusCode::FORBIDDEN, "invalid csrf token".to_string());
    }
    let operator = match roles::resolve(&p.st, &authed).await {
        Ok(o) => o,
        Err(r) => return *r,
    };
    let snapshot = p.engine.snapshot();
    let Some(found) = actions::find(&snapshot, &module, &action) else {
        return not_found(&p, &format!("{module}/{action}"));
    };
    if !found.decl.then.invokes() {
        return toast(&p, StatusCode::BAD_REQUEST, format!("{module}/{action}: a link or copy action has no invoke"));
    }
    let who = Claimant { login: operator.login.clone(), module: module.clone(), action: action.clone() };
    let s = Submit {
        p: &p,
        headers: &headers,
        snapshot: &snapshot,
        found: &found,
        operator: &operator,
        csrf: &authed.csrf,
        who,
        body: &body,
    };
    match actions::first(&body, actions::FIELD_FORM) {
        Some(form_id) => submit_form(&s, form_id).await,
        None => submit_click(&s).await,
    }
}

fn store_unavailable(p: &Portal, err: anyhow::Error) -> Response {
    tracing::error!(%err, "admin forms: store unavailable");
    toast(p, StatusCode::SERVICE_UNAVAILABLE, "Form store unavailable; try again".to_string())
}

/// The repeated-click answer: the neutral toast to htmx, else a bare 303 with no flash.
fn repeated(s: &Submit<'_>, entity: Option<&EntityRef>) -> Response {
    if is_htmx(s.headers) {
        return toast_as(s.p, StatusCode::OK, REPEATED.to_string(), "info");
    }
    see_other(&actions::ok_target(None, s.body, entity))
}

/// Claims the form instance `id`; a claim that returns no row is classified once, and a
/// `Retry` claims exactly once more.
async fn take_form(s: &Submit<'_>, id: &str) -> Result<FormRow, Box<Response>> {
    let pool = &s.p.st.pool;
    match forms::claim_form(pool, id, &s.who).await {
        Ok(Some(row)) => return Ok(row),
        Ok(None) => {}
        Err(err) => return Err(Box::new(store_unavailable(s.p, err))),
    }
    let (row, now) = forms::lookup(pool, id).await.map_err(|err| Box::new(store_unavailable(s.p, err)))?;
    let entity = row.as_ref().and_then(|r| r.entity.as_ref());
    match actions::classify_form(row.as_ref(), &s.who, now) {
        Claim::Reject => {
            Err(Box::new(toast(s.p, StatusCode::BAD_REQUEST, "This form is no longer valid; reopen it".to_string())))
        }
        Claim::Repeated => Err(Box::new(repeated(s, entity))),
        Claim::Retry => match forms::claim_form(pool, id, &s.who).await {
            Ok(Some(row)) => Ok(row),
            Ok(None) => Err(Box::new(repeated(s, entity))),
            Err(err) => Err(Box::new(store_unavailable(s.p, err))),
        },
    }
}

/// Upserts and claims the click row `id`; a claim that returns no row is classified once,
/// and a `Retry` upserts and claims exactly once more.
async fn take_click(
    s: &Submit<'_>,
    id: &str,
    entity: Option<&EntityRef>,
    item: Option<&str>,
) -> Result<FormRow, Box<Response>> {
    let pool = &s.p.st.pool;
    let attempt = || async {
        forms::upsert_click(pool, id, &s.who, entity, item).await?;
        forms::claim_click(pool, id, &s.who).await
    };
    match attempt().await {
        Ok(Some(row)) => return Ok(row),
        Ok(None) => {}
        Err(err) => return Err(Box::new(store_unavailable(s.p, err))),
    }
    let (row, now) = forms::lookup(pool, id).await.map_err(|err| Box::new(store_unavailable(s.p, err)))?;
    match actions::classify_click(row.as_ref(), &s.who, now) {
        Claim::Reject => {
            Err(Box::new(toast(s.p, StatusCode::BAD_REQUEST, "This click does not match its action".to_string())))
        }
        Claim::Repeated => Err(Box::new(repeated(s, entity))),
        Claim::Retry => match attempt().await {
            Ok(Some(row)) => Ok(row),
            Ok(None) => Err(Box::new(repeated(s, entity))),
            Err(err) => Err(Box::new(store_unavailable(s.p, err))),
        },
    }
}

/// The form path: claim → allowed keys → the action (the picked mode's, for a form with
/// modes) → `admit` → decode → invoke with a call built only from the row and that action. Every pre-invoke rejection first releases the claim.
async fn submit_form(s: &Submit<'_>, form_id: &str) -> Response {
    let row = match take_form(s, form_id).await {
        Ok(row) => row,
        Err(resp) => return *resp,
    };
    let pool = &s.p.st.pool;
    if let Err(msg) = actions::check_form_keys(&row.spec, s.body) {
        forms::settle(pool, &row, false).await;
        return toast(s.p, StatusCode::BAD_REQUEST, msg);
    }
    // A form with modes runs the action of the mode its body names among the modes the row
    // holds, never an action the body names; without modes, the action the row was minted for.
    let decl = match actions::posted_mode(&row.spec, s.body) {
        Ok(None) => Ok(s.found.decl),
        Ok(Some(mode)) => actions::mode_decl(s.found.manifest, &s.found.decl.point, mode),
        Err(msg) => Err(msg),
    };
    let decl = match decl {
        Ok(decl) => decl,
        Err(msg) => {
            forms::settle(pool, &row, false).await;
            return toast(s.p, StatusCode::BAD_REQUEST, msg);
        }
    };
    if let Err(refusal) = actions::admit(s.operator, s.found.manifest, decl) {
        forms::settle(pool, &row, false).await;
        return toast(s.p, StatusCode::FORBIDDEN, refusal.hint());
    }
    if !row.items.is_empty() && (!decl.multi || controlplane::multi_decl_error(decl).is_some()) {
        forms::settle(pool, &row, false).await;
        return toast(s.p, StatusCode::BAD_REQUEST, format!("{}/{} does not run on selected rows", row.module, decl.id));
    }
    let submission = match actions::build_submission(&row.spec, s.body) {
        Ok(submission) => submission,
        Err(errors) => {
            forms::settle(pool, &row, false).await;
            return reshow(s, &row, &errors, None, StatusCode::UNPROCESSABLE_ENTITY);
        }
    };
    let req = InvokeCall {
        module: row.module.clone(),
        action: decl.id.clone(),
        entity: row.entity.clone(),
        input: submission.input,
        expected_revision: submission.expected_revision,
        reason: submission.reason,
        operator: s.operator.login.clone(),
        item: row.item.clone(),
        items: row.items.clone(),
        request_id: Some(row.id.clone()),
    };
    let invoked = actions::invoke(s.found.face.as_ref(), req.clone()).await;
    forms::settle(pool, &row, actions::consumes(&invoked)).await;
    if let Some(resp) = audit(s, &req, &invoked).await {
        return resp;
    }
    answer(s, Some(&row), &req, invoked).await
}

/// The token-less path of a plain `Then::Invoke` button: no field input, deduplicated by
/// the operator's click claim on that button.
async fn submit_click(s: &Submit<'_>) -> Response {
    if let Err(msg) = actions::check_click_keys(s.body) {
        return toast(s.p, StatusCode::BAD_REQUEST, msg);
    }
    let entity = match actions::first(s.body, actions::FIELD_ENTITY) {
        None => None,
        Some(raw) => match actions::parse_entity(raw) {
            Some(e) => Some(e),
            None => return toast(s.p, StatusCode::BAD_REQUEST, format!("{} must be kind:id", actions::FIELD_ENTITY)),
        },
    };
    let decl = s.found.decl;
    let from_form = matches!(decl.point, ActionPoint::PanelForm(_)) || s.found.manifest.is_mode_action(&decl.id);
    if !matches!(decl.then, Then::Invoke) || from_form {
        let msg = format!("{}/{} must be submitted from its form", s.who.module, decl.id);
        return toast(s.p, StatusCode::BAD_REQUEST, msg);
    }
    let item = actions::first(s.body, actions::FIELD_ITEM);
    if item.is_some_and(|i| !actions::validate_item(i)) {
        return toast(s.p, StatusCode::BAD_REQUEST, "item is empty, too long or has control characters".to_string());
    }
    let id = actions::click_row_id(&s.who, entity.as_ref(), item);
    let row = match take_click(s, &id, entity.as_ref(), item).await {
        Ok(row) => row,
        Err(resp) => return *resp,
    };
    let pool = &s.p.st.pool;
    if let Err(refusal) = actions::admit(s.operator, s.found.manifest, decl) {
        forms::settle(pool, &row, false).await;
        return toast(s.p, StatusCode::FORBIDDEN, refusal.hint());
    }
    let req = InvokeCall {
        module: s.who.module.clone(),
        action: decl.id.clone(),
        entity,
        input: BTreeMap::new(),
        expected_revision: None,
        reason: None,
        operator: s.operator.login.clone(),
        item: item.map(str::to_string),
        items: Vec::new(),
        request_id: Some(actions::click_request_id(&row)),
    };
    let invoked = actions::invoke(s.found.face.as_ref(), req.clone()).await;
    forms::settle(pool, &row, actions::consumes(&invoked)).await;
    if let Some(resp) = audit(s, &req, &invoked).await {
        return resp;
    }
    answer(s, None, &req, invoked).await
}

/// Appends the attempt's `admin.action`. Only an applied action escalates a failed append
/// to a 500: any other answer would mask the outcome the operator must act on.
async fn audit(s: &Submit<'_>, req: &InvokeCall, invoked: &Invoked) -> Option<Response> {
    let Err(e) = actions::record(&s.p.st, s.operator, req, invoked).await else {
        return None;
    };
    if matches!(invoked, Invoked::Outcome(InvokeOutcome::Ok { .. })) {
        tracing::error!(err = %e, module = %req.module, action = %req.action, "admin.action append failed");
        let msg = "action applied but audit append failed".to_string();
        return Some(toast(s.p, StatusCode::INTERNAL_SERVER_ERROR, msg));
    }
    tracing::warn!(err = %e, module = %req.module, action = %req.action, "admin.action append failed");
    None
}

async fn flash_redirect(s: &Submit<'_>, target: String, flash: Flash) -> Response {
    if flash.message.is_empty() && flash.reveal.is_none() {
        return redirect(s.headers, &target);
    }
    match actions::stash_flash(&s.p.st.pool, &flash).await {
        Ok(token) => redirect(s.headers, &actions::with_flash(&target, &token)),
        // The provider already applied the action; the show-once value is lost
        // rather than ever served twice.
        Err(err) => {
            tracing::error!(%err, "admin flash: stash failed; redirecting without it");
            redirect(s.headers, &target)
        }
    }
}

const CONFLICT_BANNER: &str = "This changed since you opened it. Reload the page and try again.";

/// Maps a settled invoke to its answer; `row` is the form instance, `None` for a click,
/// whose 422 and 409 are toasts.
async fn answer(s: &Submit<'_>, row: Option<&FormRow>, req: &InvokeCall, invoked: Invoked) -> Response {
    let status = actions::http_status(&invoked);
    let conflict = |banner: String| match row {
        Some(row) => reshow_locked(s, row, banner, status),
        None => toast(s.p, status, "This changed since you opened it — reload".to_string()),
    };
    match invoked {
        Invoked::Outcome(InvokeOutcome::Ok { message, reveal, redirect: link }) => {
            let target = actions::ok_target(link.as_ref(), s.body, req.entity.as_ref());
            flash_redirect(s, target, Flash { message, reveal: reveal.map(|r| *r), tone: FlashTone::Success }).await
        }
        Invoked::Outcome(InvokeOutcome::NoOp { message }) => {
            let target = actions::ok_target(None, s.body, req.entity.as_ref());
            flash_redirect(s, target, Flash { message, reveal: None, tone: FlashTone::Info }).await
        }
        Invoked::Outcome(InvokeOutcome::FieldErrors(errors)) => match row {
            Some(row) => reshow(s, row, &errors, None, status),
            None => {
                let joined: Vec<String> = errors.iter().map(|(k, v)| format!("{k}: {v}")).collect();
                toast(s.p, status, joined.join("; "))
            }
        },
        Invoked::Outcome(InvokeOutcome::Conflict { current_revision }) => conflict(format!(
            "This changed since you opened it (now revision {current_revision}). Reload the page and try again."
        )),
        Invoked::Failed(error) if error.status == opsapi::Status::Conflict => conflict(CONFLICT_BANNER.to_string()),
        Invoked::Failed(error) => toast(s.p, status, error.to_string()),
        Invoked::TimedOut => toast(
            s.p,
            status,
            format!("no answer within {}ms; the outcome is unknown", actions::INVOKE_DEADLINE.as_millis()),
        ),
    }
}

fn reshow_locked(s: &Submit<'_>, row: &FormRow, banner: String, status: StatusCode) -> Response {
    render_instance(s, row, &BTreeMap::new(), Some(banner), true, status)
}

fn reshow(
    s: &Submit<'_>,
    row: &FormRow,
    errors: &BTreeMap<String, String>,
    banner: Option<String>,
    status: StatusCode,
) -> Response {
    render_instance(s, row, errors, banner, false, status)
}

/// The form instance `row` shown again from its stored spec with the posted body and the
/// SAME `_form`: in its panel when it is a panel form, else in its modal.
fn render_instance(
    s: &Submit<'_>,
    row: &FormRow,
    errors: &BTreeMap<String, String>,
    banner: Option<String>,
    locked: bool,
    status: StatusCode,
) -> Response {
    let post_url = action_url(&row.module, &row.action);
    if let (Some(contribution), StoredSpec::Form { form: spec, chrome }) = (&row.contribution, &row.spec) {
        let Some((manifest, decl)) = s
            .snapshot
            .route(&row.module)
            .and_then(|(m, _)| m.contributions.iter().find(|c| &c.id == contribution).map(|c| (m, c)))
        else {
            return not_found(s.p, &format!("{}/{contribution}", row.module));
        };
        let path = panel_url(&row.module, contribution);
        let query: Vec<(String, String)> =
            row.entity.iter().map(|e| ("entity".to_string(), render::entity_param(e))).collect();
        let tools = panel_tools(s.operator, s.csrf, &row.module, manifest, contribution);
        let frame = FormFrame {
            module: &row.module,
            decl,
            mode: render::mode_of(&decl.point, in_tiles(manifest, decl)),
            path: &path,
            query: &query,
            entity: row.entity.as_ref(),
            actions: &tools,
            csrf: s.csrf,
        };
        let instance = FormInstance { post_url, form_id: row.id.clone(), posted: Some(s.body), errors, banner, locked };
        let rendered = render::panel_form_result(&frame, spec, chrome, instance);
        return html(status, render::fragment(&s.p.st.env, "primitives.html", "panel_fragment", &rendered));
    }
    let Some(shown) = modal_spec(&row.spec) else {
        return toast(s.p, status, "This action has no form to show again".to_string());
    };
    let instance = FormInstance { post_url, form_id: row.id.clone(), posted: Some(s.body), errors, banner, locked };
    render_result(s.p, status, &render::modal_rerender(s.found.decl, shown, s.csrf.to_string(), instance))
}

fn render_result(p: &Portal, status: StatusCode, view: &ActionResultView) -> Response {
    html(status, render::fragment(&p.st.env, "modal.html", "result", view))
}

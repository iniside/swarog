//! The read handlers: the dashboard, page, entity and panel screens, the entity row menu,
//! search and the modal spec.

use std::collections::{BTreeMap, HashMap};

use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum_extra::extract::CookieJar;
use controlplane::{ActionPoint, ContributionDecl, EntityRef, Manifest, PanelBody, PanelQuery, Point, Primitive};

use crate::engine::actions::{self, Chrome, StoredSpec};
use crate::engine::columns;
use crate::engine::forms;
use crate::engine::labels;
use crate::engine::panels::{self, PanelState, PanelView};
use crate::engine::search;
use crate::render::{
    self, Crumb, DashboardView, EntityView, FormInstance, LayoutRow, MenuView, ModalSpec, PageView, PanelInput,
    SearchGroupView, SearchView, SlotView, TabView,
};

use super::replies::{html, missing_page, not_found, screen, toast, Missing};
use super::views::{action_items, action_url, in_tiles, nav_sections, section_crumb, shell};
use super::{action_item, authorize, nav_key, panel_form_save, panel_tools, panel_url, slot, Ctx, Portal};

/// `GET /admin?range=`.
pub(super) async fn dashboard(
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
            let miss = Missing {
                status: StatusCode::BAD_REQUEST,
                what: "/admin".to_string(),
                title: "Bad request",
                detail,
            };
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
    let crumbs = vec![Crumb {
        label: "Dashboard".to_string(),
        href: None,
    }];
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
pub(super) async fn page(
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
            columns: ids.into_iter().map(&mut slots).collect(),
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
    let mut crumbs: Vec<Crumb> = entry
        .and_then(|n| section_crumb(&sections, &n.section))
        .into_iter()
        .collect();
    crumbs.push(Crumb {
        label: decl.title.clone(),
        href: None,
    });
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
pub(super) async fn entity(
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
    let entity = EntityRef {
        kind: kind.clone(),
        id: id.clone(),
    };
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
                    tabs.push(TabView {
                        id: tab.clone(),
                        label: tab_label.clone(),
                        url,
                        counts,
                        down,
                        readonly,
                    });
                }
            }
        }
    }
    for (m, c) in snapshot.contributions(|pt| matches!(pt, Point::EntityTabCount { kind: k, .. } if *k == kind)) {
        if let Point::EntityTabCount { tab, .. } = &c.point {
            if let Some(t) = tabs
                .iter_mut()
                .find(|t| &t.id == tab && !(t.down && !snapshot.module_ok(m)))
            {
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
                    .chain(
                        params
                            .iter()
                            .filter_map(|key| query.get(key).map(|value| (key.clone(), value.clone()))),
                    )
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
    let header_actions = action_items(
        &snapshot,
        &ctx,
        Some(&entity),
        |pt| matches!(pt, ActionPoint::HeaderAction(k) if *k == kind),
    );
    let has_menu = snapshot
        .modules
        .values()
        .flat_map(|r| r.manifest.actions.iter())
        .any(|a| matches!(&a.point, ActionPoint::RowAction(k) if *k == kind));
    let entry = snapshot.nav.iter().find(|n| n.module == owner);
    let sections = nav_sections(&snapshot);
    let mut crumbs: Vec<Crumb> = entry
        .and_then(|n| section_crumb(&sections, &n.section))
        .into_iter()
        .collect();
    if let Some(n) = entry {
        crumbs.push(Crumb {
            label: n.label.clone(),
            href: Some(render::page_url(&n.module, &n.page)),
        });
    }
    crumbs.push(Crumb {
        label: id.clone(),
        href: None,
    });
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
pub(super) async fn panel(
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
        return toast(
            &p,
            StatusCode::NOT_FOUND,
            format!("{module}/{contribution} is {drawn_by}"),
        );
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
    kept.extend(
        typed
            .into_iter()
            .filter_map(|(key, value)| value.clone().map(|v| (key.to_string(), v))),
    );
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
        (
            PanelState::Ok,
            Some(
                body @ PanelBody {
                    primitive: Primitive::Form(_),
                    ..
                },
            ),
        ) => Some(body.clone()),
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
    html(
        StatusCode::OK,
        render::fragment(&p.st.env, "primitives.html", "panel_fragment", &rendered),
    )
}

/// The form instance an `ok` Form panel's `body` posts as, storing the form with its
/// chrome: `Ok(None)` (readonly) when the viewer may use no action of the form, `Err` (an
/// error panel) when the spec cannot be served or the instance cannot be stored. A form
/// without modes posts as the contribution's one `PanelForm` action. A form with modes keeps
/// only the modes the viewer is admitted to, in `body` as well, and posts as the first one's
/// action; the submit runs the action of the mode it names.
pub(super) async fn panel_form_instance(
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
            return Err(format!(
                "Form unavailable: {saves} PanelForm actions and the form names no mode"
            ));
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
        let first = spec
            .modes
            .first()
            .and_then(|m| manifest.actions.iter().find(|a| a.id == m.action));
        let Some(action) = first else {
            return Ok(None);
        };
        render::seen::record(&action.point);
        action
    };
    let post_url = action_url(module, &action.id);
    let form = spec.clone();
    let stored = StoredSpec::Form {
        form: Box::new(form),
        chrome: Chrome::of(body),
    };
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
pub(super) async fn menu(
    State(p): State<Portal>,
    jar: CookieJar,
    Path((kind, id)): Path<(String, String)>,
) -> Response {
    let ctx = match authorize(&p, &jar, false).await {
        Ok(c) => c,
        Err(r) => return *r,
    };
    let snapshot = p.engine.snapshot();
    let entity = EntityRef { kind: kind.clone(), id };
    let items = action_items(
        &snapshot,
        &ctx,
        Some(&entity),
        |pt| matches!(pt, ActionPoint::RowAction(k) if *k == kind),
    );
    let view = MenuView {
        entity,
        groups: render::menu_groups(items, |m| !snapshot.module_ok(m)),
        complete: snapshot.complete(),
    };
    html(
        StatusCode::OK,
        render::fragment(&p.st.env, "primitives.html", "menu", &view),
    )
}

/// `GET /admin/_search?q=&kind=`; with `pick=1` the JSON `search::Picks` of one kind.
pub(super) async fn search_route(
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
        return toast(
            &p,
            StatusCode::BAD_REQUEST,
            format!("q exceeds {} bytes", search::MAX_QUERY_BYTES),
        );
    }
    let snapshot = p.engine.snapshot();
    if query.get("pick").is_some_and(|v| v == "1") {
        if kind.is_empty() {
            return toast(&p, StatusCode::BAD_REQUEST, "pick needs a kind".to_string());
        }
        let groups = search::run(&snapshot, &q, &kind).await;
        return axum::Json(search::picks(&snapshot, &kind, groups)).into_response();
    }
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
    html(
        StatusCode::OK,
        render::fragment(&p.st.env, "primitives.html", "search", &view),
    )
}

pub(super) fn modal_spec(spec: &StoredSpec) -> Option<ModalSpec<'_>> {
    match spec {
        StoredSpec::Form { form, .. } => Some(ModalSpec::Form(form)),
        StoredSpec::Confirm(confirm) => Some(ModalSpec::Confirm(confirm)),
        StoredSpec::Click => None,
    }
}

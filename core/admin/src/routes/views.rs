//! View-model builders for the portal shell, navigation and action rows.

use std::collections::{BTreeMap, HashMap};

use controlplane::{ActionDecl, ActionPoint, ContributionDecl, EntityRef, Manifest, Point};

use crate::engine::actions::{self, Flash};
use crate::engine::manifests::Snapshot;
use crate::engine::roles::{self, Operator};
use crate::fakes;
use crate::render::{
    self, ActionItem, Crumb, FlashView, HealthView, NavSectionView, NavView, OperatorView, ScopeView, ShellView,
    SlotView,
};

use super::{nav_key, panel_url, Ctx, Portal};

pub(super) fn nav_sections(snapshot: &Snapshot) -> Vec<NavSectionView> {
    snapshot
        .sections
        .iter()
        .map(|section| NavSectionView {
            id: section.id.clone(),
            label: section.label.clone(),
            items: snapshot
                .nav
                .iter()
                .filter(|n| n.section == section.id)
                .map(|n| NavView {
                    key: nav_key(&n.module, &n.id),
                    label: n.label.clone(),
                    icon: n.icon.clone(),
                    href: render::page_url(&n.module, &n.page),
                    module: n.module.clone(),
                    down: !n.source_ok,
                    counter_url: n.counter.as_ref().map(|c| panel_url(&n.module, c)),
                })
                .collect(),
        })
        .collect()
}

/// The breadcrumb of a nav entry's section, linked to the section's first entry.
pub(super) fn section_crumb(sections: &[NavSectionView], section: &str) -> Option<Crumb> {
    let s = sections.iter().find(|s| s.id == section)?;
    Some(Crumb {
        label: s.label.clone(),
        href: s.items.first().map(|n| n.href.clone()),
    })
}

pub(super) async fn shell(
    p: &Portal,
    ctx: &Ctx,
    snapshot: &Snapshot,
    query: &HashMap<String, String>,
    active: Option<String>,
    crumbs: Vec<Crumb>,
) -> ShellView {
    let flash = match query.get("reveal") {
        Some(token) => actions::take_flash(&p.st.pool, token).await,
        None => None,
    };
    let mut scopes: Vec<ScopeView> = Vec::new();
    for decl in snapshot.modules.values().flat_map(|r| r.manifest.search.iter()) {
        if scopes.iter().all(|s| s.kind != decl.kind) {
            scopes.push(ScopeView {
                kind: decl.kind.clone(),
                label: decl.label.clone(),
                icon: decl.icon.clone(),
            });
        }
    }
    ShellView {
        operator: OperatorView::new(&ctx.operator.login, crate::role_name(ctx.operator.role)),
        csrf: ctx.csrf.clone(),
        sections: nav_sections(snapshot),
        active,
        crumbs,
        scopes,
        flash: flash.map(|f: Flash| FlashView {
            message: f.message,
            reveal: f.reveal.as_ref().map(render::reveal),
            tone: f.tone.name(),
        }),
        deployment: p.st.deployment.clone(),
        health: Some(health()),
        complete: snapshot.complete(),
    }
}

/// The top-bar health pill and its popover.
pub(super) fn health() -> HealthView {
    let services = fakes::services();
    let (running, unhealthy): (Vec<_>, Vec<_>) = services
        .iter()
        .cloned()
        .partition(|s| s.state == controlplane::ServiceState::Running);
    HealthView {
        healthy: running.len(),
        total: services.len(),
        unhealthy: render::service_items(&unhealthy),
        note: fakes::health_note(),
    }
}

/// Whether `decl` is in the tile row of its page in `manifest`.
pub(super) fn in_tiles(manifest: &Manifest, decl: &ContributionDecl) -> bool {
    let Point::Page(page) = &decl.point else {
        return false;
    };
    manifest
        .pages
        .iter()
        .filter(|pg| &pg.id == page)
        .any(|pg| pg.tiles.contains(&decl.id))
}

pub(crate) fn slot(
    operator: &Operator,
    module: &str,
    decl: &ContributionDecl,
    entity: Option<&EntityRef>,
    tiles: bool,
) -> SlotView {
    let mut url = panel_url(module, &decl.id);
    if let Some(e) = entity {
        url.push_str(&format!("?entity={}", render::encode(&render::entity_param(e))));
    }
    SlotView {
        module: module.to_string(),
        contribution: decl.id.clone(),
        title: decl.title.clone(),
        icon: decl.icon.clone(),
        url,
        denied: !roles::allows(operator, decl.min_role),
        min_role: crate::role_name(decl.min_role),
        mode: render::mode_of(&decl.point, tiles),
    }
}

/// The view item of `decl` for `operator` on `module`: admission by `actions::admit`, the
/// csrf in `vals`, and the action URL, bound to `entity`.
pub(crate) fn action_item(
    operator: &Operator,
    csrf: &str,
    module: &str,
    manifest: &Manifest,
    decl: &ActionDecl,
    entity: Option<&EntityRef>,
) -> ActionItem {
    let url = action_url(module, &decl.id);
    let (enabled, hint, refusal) = match actions::admit(operator, manifest, decl) {
        Ok(()) => (true, None, None),
        Err(refusal) => {
            let hint = refusal.hint();
            render::refused::record(&hint);
            (false, Some(hint), Some(refusal.kind()))
        }
    };
    let mut vals = BTreeMap::new();
    if !csrf.is_empty() {
        vals.insert(actions::FIELD_CSRF.to_string(), csrf.to_string());
    }
    render::seen::record(&decl.point);
    let item = ActionItem {
        module: module.to_string(),
        id: decl.id.clone(),
        label: decl.label.clone(),
        icon: decl.icon.clone(),
        danger: decl.danger,
        emphasis: render::emphasis_name(decl.emphasis),
        trailing_icon: decl.trailing_icon,
        icon_only: decl.icon_only,
        when_empty: decl.when_empty,
        queue_row: matches!(decl.point, ActionPoint::QueueRow(_)),
        table_row: matches!(decl.point, ActionPoint::TableRow(_)),
        multi: decl.multi && controlplane::multi_decl_error(decl).is_none(),
        url,
        enabled,
        hint,
        refusal,
        then: render::then_name(&decl.then),
        href: match &decl.then {
            controlplane::Then::Link(link) => Some(render::link_url(link)),
            _ => None,
        },
        vals,
    };
    render::bind(&item, entity, None)
}

pub(super) fn action_url(module: &str, action: &str) -> String {
    format!("/admin/_action/{}/{}", render::encode(module), render::encode(action))
}

/// The `PanelTool`, `QueueRow` and `TableRow` actions of `contribution` in `manifest`,
/// unbound, by `(order, id)`; a form's mode action is not one.
pub(crate) fn panel_tools(
    operator: &Operator,
    csrf: &str,
    module: &str,
    manifest: &Manifest,
    contribution: &str,
) -> Vec<ActionItem> {
    let mut tools: Vec<&ActionDecl> = manifest
        .actions
        .iter()
        .filter(|a| {
            a.point.contribution() == Some(contribution)
                && !matches!(a.point, ActionPoint::PanelForm(_))
                && !manifest.is_mode_action(&a.id)
        })
        .collect();
    tools.sort_by(|a, b| (a.order, &a.id).cmp(&(b.order, &b.id)));
    tools
        .into_iter()
        .map(|a| action_item(operator, csrf, module, manifest, a, None))
        .collect()
}

/// The `PanelForm` action of `contribution` in `manifest`.
pub(super) fn panel_form_action<'a>(manifest: &'a Manifest, contribution: &str) -> Option<&'a ActionDecl> {
    manifest
        .actions
        .iter()
        .find(|a| matches!(&a.point, ActionPoint::PanelForm(c) if c == contribution))
}

/// The Save of `contribution`'s panel form and the URL the form posts to: `None` when the
/// contribution has no `PanelForm` action or `operator` cannot use it.
pub(crate) fn panel_form_save<'a>(
    operator: &Operator,
    module: &str,
    manifest: &'a Manifest,
    contribution: &str,
) -> Option<(&'a ActionDecl, String)> {
    let action = panel_form_action(manifest, contribution)?;
    actions::admit(operator, manifest, action).ok()?;
    render::seen::record(&action.point);
    Some((action, action_url(module, &action.id)))
}

pub(super) fn action_items(
    snapshot: &Snapshot,
    ctx: &Ctx,
    entity: Option<&EntityRef>,
    want: impl Fn(&ActionPoint) -> bool,
) -> Vec<ActionItem> {
    snapshot
        .actions(want)
        .into_iter()
        .map(|(m, w, a)| action_item(&ctx.operator, &ctx.csrf, m, w, a, entity))
        .collect()
}

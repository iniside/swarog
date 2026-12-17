use std::collections::{BTreeMap, BTreeSet};

use checkmodules::ProcessControlPlane;
use controlplane::{ActionPoint, Emphasis, Manifest, Point, Then, Variants, SECTIONS};

/// The longest action or contribution id: a form instance id `<id>:<43-byte token>` then
/// stays within the 128-byte idempotency keys modules accept.
pub const MAX_ID_BYTES: usize = 64;

/// Every finding over the union of `manifests`, each one line naming its module.
pub fn findings(manifests: &[Manifest]) -> Vec<String> {
    let mut out = Vec::new();
    duplicate_modules(manifests, &mut out);
    for m in manifests {
        unique_ids(m, &mut out);
    }
    entity_kinds(manifests, &mut out);
    kind_owners(manifests, &mut out);
    entity_tabs(manifests, &mut out);
    for m in manifests {
        layouts(m, &mut out);
        readonly_writes(m, &mut out);
        head_actions(m, &mut out);
        nav_entries(m, &mut out);
        panel_actions(m, &mut out);
        prepared_actions(m, &mut out);
        trailing_icons(m, &mut out);
        copy_actions(m, &mut out);
        icon_only(m, &mut out);
        when_empty(m, &mut out);
        id_lengths(m, &mut out);
        form_specs(m, &mut out);
    }
    nav_sections(manifests, &mut out);
    section_merge(manifests, &mut out);
    out
}

fn duplicate_modules(manifests: &[Manifest], out: &mut Vec<String>) {
    let mut seen = BTreeSet::new();
    for m in manifests {
        if !seen.insert(m.module.as_str()) {
            out.push(format!("{}: two providers declare this module", m.module));
        }
    }
}

fn unique_ids(m: &Manifest, out: &mut Vec<String>) {
    let mut check = |what: &str, ids: Vec<&str>| {
        let mut seen = BTreeSet::new();
        for id in ids {
            if !seen.insert(id) {
                out.push(format!("{}: duplicate {what} id {id:?}", m.module));
            }
        }
    };
    check("contribution", m.contributions.iter().map(|c| c.id.as_str()).collect());
    check("action", m.actions.iter().map(|a| a.id.as_str()).collect());
    check("page", m.pages.iter().map(|p| p.id.as_str()).collect());
    check("nav entry", m.entries.iter().map(|e| e.id.as_str()).collect());
    check("search kind", m.search.iter().map(|s| s.kind.as_str()).collect());
    check("entity kind", m.entity_kinds.iter().map(|k| k.kind.as_str()).collect());
}

fn point_kind(point: &Point) -> Option<&str> {
    match point {
        Point::EntityHeader(kind)
        | Point::EntitySummary(kind)
        | Point::EntityTab { kind, .. }
        | Point::EntityTabCount { kind, .. }
        | Point::EntityTabTile { kind, .. }
        | Point::EntityListColumn { kind, .. }
        | Point::EntityLabel { kind } => Some(kind),
        Point::Page(_)
        | Point::DashboardTile
        | Point::DashboardAttention
        | Point::DashboardPanel
        | Point::DashboardWide
        | Point::NavCounter => None,
    }
}

fn action_kind(point: &ActionPoint) -> Option<&str> {
    match point {
        ActionPoint::RowAction(kind) | ActionPoint::HeaderAction(kind) => Some(kind),
        ActionPoint::PageHead(_)
        | ActionPoint::PanelTool(_)
        | ActionPoint::QueueRow(_)
        | ActionPoint::TableRow(_)
        | ActionPoint::PanelForm(_) => None,
    }
}

fn entity_kinds(manifests: &[Manifest], out: &mut Vec<String>) {
    let declared: BTreeSet<&str> = manifests
        .iter()
        .flat_map(|m| m.entity_kinds.iter().map(|k| k.kind.as_str()))
        .collect();
    for m in manifests {
        for c in &m.contributions {
            if let Some(kind) = point_kind(&c.point).filter(|k| !declared.contains(k)) {
                out.push(format!(
                    "{}: contribution {:?} targets entity kind {kind:?}, which no manifest declares",
                    m.module, c.id
                ));
            }
        }
        for a in &m.actions {
            if let Some(kind) = action_kind(&a.point).filter(|k| !declared.contains(k)) {
                out.push(format!(
                    "{}: action {:?} targets entity kind {kind:?}, which no manifest declares",
                    m.module, a.id
                ));
            }
        }
    }
}

/// A kind has one owner, the one manifest declaring it, and only the owner labels it, with at
/// most one `EntityLabel`: the portal asks no other module for the kind's labels.
fn kind_owners(manifests: &[Manifest], out: &mut Vec<String>) {
    let mut owners: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for m in manifests {
        for k in &m.entity_kinds {
            owners.entry(k.kind.as_str()).or_default().insert(m.module.as_str());
        }
    }
    for (kind, modules) in owners.iter().filter(|(_, modules)| modules.len() > 1) {
        let modules: Vec<&str> = modules.iter().copied().collect();
        out.push(format!(
            "entity kind {kind:?} is declared by more than one manifest: {}",
            modules.join(", ")
        ));
    }
    for m in manifests {
        let mut labels: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for c in &m.contributions {
            if let Point::EntityLabel { kind } = &c.point {
                labels.entry(kind.as_str()).or_default().push(c.id.as_str());
            }
        }
        for (kind, ids) in labels {
            let owned = owners
                .get(kind)
                .is_some_and(|modules| modules.contains(m.module.as_str()));
            if !owned && owners.contains_key(kind) {
                out.push(format!(
                    "{}: EntityLabel {:?} labels entity kind {kind:?}, which this module's manifest does not declare",
                    m.module,
                    ids.join(", ")
                ));
            }
            if owned && ids.len() > 1 {
                out.push(format!(
                    "{}: more than one EntityLabel of entity kind {kind:?}: {}",
                    m.module,
                    ids.join(", ")
                ));
            }
        }
    }
}

/// An `EntityTabCount` or `EntityTabTile` draws only on a tab an `EntityTab` of its kind
/// declares, in any manifest.
fn entity_tabs(manifests: &[Manifest], out: &mut Vec<String>) {
    let declared: BTreeSet<(&str, &str)> = manifests
        .iter()
        .flat_map(|m| m.contributions.iter())
        .filter_map(|c| match &c.point {
            Point::EntityTab { kind, tab, .. } => Some((kind.as_str(), tab.as_str())),
            _ => None,
        })
        .collect();
    for m in manifests {
        for c in &m.contributions {
            let (kind, tab) = match &c.point {
                Point::EntityTabCount { kind, tab } | Point::EntityTabTile { kind, tab } => (kind, tab),
                _ => continue,
            };
            if !declared.contains(&(kind.as_str(), tab.as_str())) {
                out.push(format!(
                    "{}: contribution {:?} targets tab {tab:?} of entity kind {kind:?}, which no EntityTab declares",
                    m.module, c.id
                ));
            }
        }
    }
}

/// An implemented action that [`Manifest::write_refusal`] refuses for its contribution's
/// `readonly` could never run.
fn readonly_writes(m: &Manifest, out: &mut Vec<String>) {
    for a in m.actions.iter().filter(|a| a.implemented) {
        if let Some((contribution, _)) = m.write_refusal(&a.id).and_then(|r| r.readonly) {
            out.push(format!(
                "{}: implemented action {:?} writes from contribution {contribution:?}, which declares readonly",
                m.module, a.id
            ));
        }
    }
}

fn layouts(m: &Manifest, out: &mut Vec<String>) {
    for page in &m.pages {
        let laid_out = page.layout.ids();
        for id in page.tiles.iter().filter(|id| laid_out.contains(id)) {
            out.push(format!(
                "{}: page {:?} places {id:?} in both its tiles and its layout",
                m.module, page.id
            ));
        }
        for id in page.tiles.iter().chain(laid_out) {
            let on_page = m
                .contributions
                .iter()
                .any(|c| &c.id == id && matches!(&c.point, Point::Page(p) if *p == page.id));
            if !on_page {
                out.push(format!(
                    "{}: page {:?} lays out {id:?}, which is not a contribution with Point::Page({:?})",
                    m.module, page.id, page.id
                ));
            }
        }
    }
}

fn head_actions(m: &Manifest, out: &mut Vec<String>) {
    for page in &m.pages {
        for id in &page.head_actions {
            match m.actions.iter().find(|a| &a.id == id) {
                None => out.push(format!(
                    "{}: page {:?} names head action {id:?}, which is not an action of this module",
                    m.module, page.id
                )),
                // The page head renders an action bound to no item or entity, so only a
                // `PageHead` of this page belongs there; any other point would render
                // unbound, and a `PanelForm` not at all.
                Some(a) if !matches!(&a.point, ActionPoint::PageHead(p) if *p == page.id) => out.push(format!(
                    "{}: page {:?} names head action {id:?}, which is {:?}, not PageHead({:?})",
                    m.module, page.id, a.point, page.id
                )),
                Some(_) => {}
            }
        }
        let primary: Vec<&str> = page
            .head_actions
            .iter()
            .filter(|id| {
                m.actions
                    .iter()
                    .any(|a| &a.id == *id && a.emphasis == Emphasis::Primary)
            })
            .map(String::as_str)
            .collect();
        if primary.len() > 1 {
            out.push(format!(
                "{}: page {:?} has more than one primary head action: {}",
                m.module,
                page.id,
                primary.join(", ")
            ));
        }
    }
}

/// Several `PanelForm` actions on one contribution are the modes of its form
/// (`FormSpec::modes`); the portal refuses a form without modes on such a contribution, since
/// the panel's spec is known only when it answers.
fn panel_actions(m: &Manifest, out: &mut Vec<String>) {
    for a in &m.actions {
        let Some(contribution) = a.point.contribution() else {
            continue;
        };
        let point = a.point.variant();
        if !m.contributions.iter().any(|c| c.id == contribution) {
            out.push(format!(
                "{}: action {:?} is {point}({contribution:?}), which is not a contribution of this module",
                m.module, a.id
            ));
        }
        if matches!(a.point, ActionPoint::PanelForm(_)) && !matches!(a.then, Then::Invoke) {
            out.push(format!("{}: PanelForm action {:?} is not Then::Invoke", m.module, a.id));
        }
    }
}

fn prepared_actions(m: &Manifest, out: &mut Vec<String>) {
    for a in m.actions.iter().filter(|a| a.prepare) {
        if !matches!(a.then, Then::Confirm(_) | Then::Form(_)) {
            out.push(format!(
                "{}: action {:?} sets prepare but is not Then::Confirm or Then::Form",
                m.module, a.id
            ));
        }
        if matches!(a.point, ActionPoint::PanelForm(_)) {
            out.push(format!(
                "{}: PanelForm action {:?} sets prepare, but a panel form has no modal",
                m.module, a.id
            ));
        }
    }
}

fn trailing_icons(m: &Manifest, out: &mut Vec<String>) {
    for a in m
        .actions
        .iter()
        .filter(|a| a.trailing_icon && !matches!(a.then, Then::Link(_)))
    {
        out.push(format!(
            "{}: action {:?} sets trailing_icon but is not Then::Link",
            m.module, a.id
        ));
    }
}

/// A `Then::Copy` copies the code block of the panel its point names, so only a `PanelTool`
/// has one to copy, and an empty panel (what `when_empty` draws it on) has none.
fn copy_actions(m: &Manifest, out: &mut Vec<String>) {
    for a in m.actions.iter().filter(|a| matches!(a.then, Then::Copy)) {
        if !matches!(a.point, ActionPoint::PanelTool(_)) {
            out.push(format!(
                "{}: action {:?} is Then::Copy but not a PanelTool",
                m.module, a.id
            ));
        }
        if a.when_empty {
            let why = "sets when_empty, and an empty panel has no code block";
            out.push(format!("{}: action {:?} is Then::Copy but {why}", m.module, a.id));
        }
    }
}

fn icon_only(m: &Manifest, out: &mut Vec<String>) {
    for a in m.actions.iter().filter(|a| a.icon_only) {
        if !matches!(a.point, ActionPoint::TableRow(_)) {
            out.push(format!(
                "{}: action {:?} sets icon_only but is not a TableRow",
                m.module, a.id
            ));
        }
        if a.icon.is_empty() {
            out.push(format!(
                "{}: action {:?} sets icon_only but has no icon",
                m.module, a.id
            ));
        }
    }
}

fn when_empty(m: &Manifest, out: &mut Vec<String>) {
    for a in m
        .actions
        .iter()
        .filter(|a| a.when_empty && !matches!(a.point, ActionPoint::PanelTool(_)))
    {
        out.push(format!(
            "{}: action {:?} sets when_empty but is not a PanelTool",
            m.module, a.id
        ));
    }
}

fn id_lengths(m: &Manifest, out: &mut Vec<String>) {
    let ids = m
        .actions
        .iter()
        .map(|a| ("action", &a.id))
        .chain(m.contributions.iter().map(|c| ("contribution", &c.id)));
    for (what, id) in ids.filter(|(_, id)| id.len() > MAX_ID_BYTES) {
        out.push(format!(
            "{}: {what} id {id:?} is longer than {MAX_ID_BYTES} bytes",
            m.module
        ));
    }
}

fn form_specs(m: &Manifest, out: &mut Vec<String>) {
    for a in &m.actions {
        if let Then::Form(spec) = &a.then {
            let modes = controlplane::form_mode_errors(m, &a.point, spec);
            for error in controlplane::form_spec_errors(spec).into_iter().chain(modes) {
                out.push(format!("{}: action {:?} form: {error}", m.module, a.id));
            }
        }
    }
}

fn nav_entries(m: &Manifest, out: &mut Vec<String>) {
    for entry in &m.entries {
        if !m.pages.iter().any(|p| p.id == entry.page) {
            out.push(format!(
                "{}: nav entry {:?} opens page {:?}, which this module does not declare",
                m.module, entry.id, entry.page
            ));
        }
        if let Some(counter) = &entry.counter {
            let is_counter = m
                .contributions
                .iter()
                .any(|c| &c.id == counter && c.point == Point::NavCounter);
            if !is_counter {
                out.push(format!(
                    "{}: nav entry {:?} names counter {counter:?}, which is not a Point::NavCounter contribution",
                    m.module, entry.id
                ));
            }
        }
    }
}

fn nav_sections(manifests: &[Manifest], out: &mut Vec<String>) {
    let known: BTreeSet<&str> = SECTIONS
        .iter()
        .map(|(id, _, _)| *id)
        .chain(manifests.iter().flat_map(|m| m.sections.iter().map(|s| s.id.as_str())))
        .collect();
    for m in manifests {
        for entry in &m.entries {
            if !known.contains(entry.section.as_str()) {
                out.push(format!(
                    "{}: nav entry {:?} names section {:?}, which is neither fixed nor declared",
                    m.module, entry.id, entry.section
                ));
            }
        }
    }
}

fn section_merge(manifests: &[Manifest], out: &mut Vec<String>) {
    let merge = controlplane::merge_sections(manifests);
    let winners: BTreeMap<&str, &controlplane::MergedSection> =
        merge.sections.iter().map(|m| (m.section.id.as_str(), m)).collect();
    for lost in &merge.lost {
        let s = lost.declared;
        let Some(winner) = winners.get(s.id.as_str()) else {
            continue;
        };
        let (label, order) = (&winner.section.label, winner.section.order);
        if (label, order) != (&s.label, s.order) {
            let by = winner.owner.unwrap_or("controlplane::SECTIONS");
            out.push(format!(
                "{}: section {:?} is declared as ({:?}, {}) but {by} declares it as ({label:?}, {order})",
                lost.module, s.id, s.label, s.order
            ));
        }
    }
}

/// The split process that dials every peer's control-plane face.
pub const PORTAL_PROCESS: &str = "admin-svc";

/// `characters-svc` → `characters`, the peer name admin-svc dials it by.
fn peer_of(process: &str) -> &str {
    process.strip_suffix("-svc").unwrap_or(process)
}

/// Every finding about where providers are hosted and dialled across the topologies.
pub fn peer_findings(monolith: &[Manifest], split: &[ProcessControlPlane]) -> Vec<String> {
    let mut out = Vec::new();
    match split.iter().find(|p| p.process == PORTAL_PROCESS) {
        Some(portal) => dialled_peers(portal, split, &mut out),
        None => out.push(format!(
            "no split process is named {PORTAL_PROCESS}, so no dial list is checked"
        )),
    }

    let mut hosts: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for p in split {
        for m in &p.manifests {
            hosts.entry(m.module.as_str()).or_default().insert(p.process);
        }
    }
    for (module, processes) in hosts.iter().filter(|(_, processes)| processes.len() > 1) {
        let processes: Vec<&str> = processes.iter().copied().collect();
        out.push(format!(
            "{module}: hosted by more than one split process: {}",
            processes.join(", ")
        ));
    }

    let in_monolith: BTreeSet<&str> = monolith.iter().map(|m| m.module.as_str()).collect();
    for module in in_monolith.iter().filter(|m| !hosts.contains_key(*m)) {
        out.push(format!(
            "{module}: the monolith hosts this provider but no split process does"
        ));
    }
    for module in hosts.keys().filter(|m| !in_monolith.contains(*m)) {
        out.push(format!(
            "{module}: a split process hosts this provider but the monolith does not"
        ));
    }
    out
}

/// Checks admin-svc's hand-written dial list against the split in both directions: every
/// split process hosting a provider must be dialled, and every dialled peer must be a
/// `<peer>-svc` process that hosts at least one provider.
fn dialled_peers(portal: &ProcessControlPlane, split: &[ProcessControlPlane], out: &mut Vec<String>) {
    let dialled: BTreeSet<&str> = portal.dialled.iter().map(String::as_str).collect();
    for p in split
        .iter()
        .filter(|p| p.process != PORTAL_PROCESS && !p.manifests.is_empty())
    {
        if !dialled.contains(peer_of(p.process)) {
            let mut modules: Vec<&str> = p.manifests.iter().map(|m| m.module.as_str()).collect();
            modules.sort_unstable();
            out.push(format!(
                "{}: hosts provider(s) {} but {PORTAL_PROCESS} does not dial peer {:?}",
                p.process,
                modules.join(", "),
                peer_of(p.process)
            ));
        }
    }
    for peer in dialled {
        match split.iter().find(|p| peer_of(p.process) == peer) {
            None => out.push(format!(
                "{PORTAL_PROCESS} dials peer {peer:?}, but no split process is {peer}-svc"
            )),
            Some(p) if p.manifests.is_empty() => out.push(format!(
                "{PORTAL_PROCESS} dials peer {peer:?}, but {} hosts no control-plane provider",
                p.process
            )),
            Some(_) => {}
        }
    }
}

#[cfg(test)]
#[path = "checks_tests.rs"]
mod tests;

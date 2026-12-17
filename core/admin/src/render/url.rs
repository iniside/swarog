use std::collections::BTreeMap;

use super::*;
use controlplane::{EntityRef, Link};

// ---------------------------------------------------------------------------
// URLs
// ---------------------------------------------------------------------------

/// Percent-encodes everything outside RFC 3986's unreserved set.
pub(crate) fn encode(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for b in raw.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

pub(crate) fn entity_url(entity: &EntityRef) -> String {
    format!("/admin/e/{}/{}", encode(&entity.kind), encode(&entity.id))
}

/// `entity`'s page on `tab`, with `params` after the tab; a `tab` key in `params` is dropped.
pub(crate) fn entity_tab_url(entity: &EntityRef, tab: &str, params: &BTreeMap<String, String>) -> String {
    let query: Vec<(String, String)> = std::iter::once((QUERY_TAB.to_string(), tab.to_string()))
        .chain(
            params
                .iter()
                .filter(|(k, _)| *k != QUERY_TAB)
                .map(|(k, v)| (k.clone(), v.clone())),
        )
        .collect();
    with_param(&entity_url(entity), &query, "", None)
}

pub(crate) fn link_url(link: &Link) -> String {
    seen::record(link);
    match link {
        Link::Entity(entity) => entity_url(entity),
        Link::EntityTab { entity, tab, params } => entity_tab_url(entity, tab, params),
        Link::Page { module, page, params } => {
            let mut url = format!("/admin/p/{}/{}", encode(module), encode(page));
            let query: Vec<String> = params
                .iter()
                .map(|(k, v)| format!("{}={}", encode(k), encode(v)))
                .collect();
            if !query.is_empty() {
                url.push('?');
                url.push_str(&query.join("&"));
            }
            url
        }
    }
}

pub(crate) fn page_url(module: &str, page: &str) -> String {
    format!("/admin/p/{}/{}", encode(module), encode(page))
}

pub(crate) fn entity_param(entity: &EntityRef) -> String {
    format!("{}:{}", entity.kind, entity.id)
}

/// Panel URL query keys of the typed `PanelQuery` fields.
pub(crate) const QUERY_SEARCH: &str = controlplane::PAGE_PARAM_SEARCH;
pub(crate) const QUERY_CURSOR: &str = "cursor";
pub(crate) const QUERY_BEFORE: &str = "before";
pub(crate) const QUERY_STATE: &str = controlplane::PAGE_PARAM_QUEUE_STATE;
/// An entity page's selected tab.
pub(crate) const QUERY_TAB: &str = "tab";
/// A modal URL's bound element.
pub(crate) const QUERY_ITEM: &str = "item";
/// A `multi` action's modal URL's selected elements, one key per element.
pub(crate) const QUERY_ITEMS: &str = "items";

/// `path` with `query` appended, `key` replaced by `value` (dropped when `value` is `None`).
pub(crate) fn with_param(path: &str, query: &[(String, String)], key: &str, value: Option<&str>) -> String {
    let mut parts: Vec<String> = query
        .iter()
        .filter(|(k, _)| k != key)
        .map(|(k, v)| format!("{}={}", encode(k), encode(v)))
        .collect();
    if let Some(v) = value {
        parts.push(format!("{}={}", encode(key), encode(v)));
    }
    if parts.is_empty() {
        path.to_string()
    } else {
        format!("{path}?{}", parts.join("&"))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use controlplane::{EntityRef, Link};

    fn repo() -> EntityRef {
        EntityRef {
            kind: "repository".to_string(),
            id: "ab 12".to_string(),
        }
    }

    /// The tab comes first, then each param encoded, and a `tab` param never overrides the tab.
    #[test]
    fn an_entity_tab_link_carries_its_tab_then_its_params() {
        let params = BTreeMap::from([
            ("branch".to_string(), "feat/x&y".to_string()),
            ("tab".to_string(), "locks".to_string()),
        ]);
        let link = Link::EntityTab {
            entity: repo(),
            tab: "branches".to_string(),
            params,
        };
        assert_eq!(
            super::link_url(&link),
            "/admin/e/repository/ab%2012?tab=branches&branch=feat%2Fx%26y"
        );
        let bare = Link::EntityTab {
            entity: repo(),
            tab: "branches".to_string(),
            params: BTreeMap::new(),
        };
        assert_eq!(super::link_url(&bare), "/admin/e/repository/ab%2012?tab=branches");
        assert_eq!(
            super::link_url(&Link::Entity(repo())),
            "/admin/e/repository/ab%2012",
            "an entity link has no query"
        );
    }
}

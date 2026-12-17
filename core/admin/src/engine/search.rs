//! Global search: every matching `SearchDecl` queried concurrently under its own deadline.

use std::time::Duration;

use controlplane::{Link, SearchDecl, SearchHit, SearchQuery, DEFAULT_SEARCH_DEADLINE_MS};

use super::manifests::Snapshot;

/// Hits requested from each search source.
pub(crate) const HITS_PER_SOURCE: u32 = 8;
/// Byte cap on the query string before it is sent to any provider.
pub(crate) const MAX_QUERY_BYTES: usize = 256;

#[derive(Clone, Debug, serde::Serialize)]
pub(crate) struct SearchGroup {
    pub(crate) module: String,
    pub(crate) kind: String,
    pub(crate) label: String,
    pub(crate) icon: String,
    pub(crate) hits: Vec<SearchHit>,
    pub(crate) error: Option<String>,
}

/// One hit a Ref field can pick: the entity id it submits, the hit's title and subtitle.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub(crate) struct Pick {
    pub(crate) id: String,
    pub(crate) label: String,
    pub(crate) detail: String,
}

/// The `pick=1` answer for one kind. `searchable` is false when no source declares the kind,
/// so the field stays a text box; `errors` names each source that failed or timed out.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub(crate) struct Picks {
    pub(crate) searchable: bool,
    pub(crate) hits: Vec<Pick>,
    pub(crate) errors: Vec<String>,
}

/// The hits of `groups` that open an entity of `kind`, first one per id; a hit linking to a
/// page or to another kind is not pickable.
pub(crate) fn picks(snapshot: &Snapshot, kind: &str, groups: Vec<SearchGroup>) -> Picks {
    let searchable = snapshot
        .modules
        .values()
        .any(|m| m.manifest.search.iter().any(|d| d.kind == kind));
    let mut hits: Vec<Pick> = Vec::new();
    let mut errors = Vec::new();
    for g in groups {
        if let Some(e) = g.error {
            errors.push(format!("{}: {e}", g.module));
        }
        for hit in g.hits {
            let entity = match hit.link {
                Link::Entity(e) | Link::EntityTab { entity: e, .. } => e,
                Link::Page { .. } => continue,
            };
            if entity.kind != kind || hits.iter().any(|p| p.id == entity.id) {
                continue;
            }
            hits.push(Pick {
                id: entity.id,
                label: hit.title,
                detail: hit.subtitle,
            });
        }
    }
    Picks {
        searchable,
        hits,
        errors,
    }
}

pub(crate) fn deadline(decl: &SearchDecl) -> Duration {
    let ms = if decl.deadline_ms == 0 {
        DEFAULT_SEARCH_DEADLINE_MS
    } else {
        decl.deadline_ms
    };
    Duration::from_millis(u64::from(ms))
}

/// Queries every declared search source, or only those of `kind` when it is non-empty.
/// An empty `q` makes no call.
pub(crate) async fn run(snapshot: &Snapshot, q: &str, kind: &str) -> Vec<SearchGroup> {
    if q.trim().is_empty() {
        return Vec::new();
    }
    let mut calls = Vec::new();
    for (module, routed) in &snapshot.modules {
        for decl in &routed.manifest.search {
            if !kind.is_empty() && decl.kind != kind {
                continue;
            }
            let face = snapshot.sources[routed.source].face.clone();
            let req = SearchQuery {
                module: module.clone(),
                kind: decl.kind.clone(),
                q: q.to_string(),
                limit: HITS_PER_SOURCE,
            };
            let module = module.clone();
            let decl = decl.clone();
            calls.push(async move {
                let bound = deadline(&decl);
                let (hits, error) = match tokio::time::timeout(bound, face.search(req)).await {
                    Ok(Ok(mut hits)) => {
                        hits.truncate(HITS_PER_SOURCE as usize);
                        (hits, None)
                    }
                    Ok(Err(e)) => (Vec::new(), Some(e.to_string())),
                    Err(_) => (Vec::new(), Some(format!("deadline of {}ms elapsed", bound.as_millis()))),
                };
                SearchGroup {
                    module,
                    kind: decl.kind,
                    label: decl.label,
                    icon: decl.icon,
                    hits,
                    error,
                }
            });
        }
    }
    futures::future::join_all(calls).await
}

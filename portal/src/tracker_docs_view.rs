use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::cursor_trail::{trail_of, trail_text};
use crate::gateway::tracker_types::{
    CommitSummary, Document, DocumentStep, DocumentSummary, Vocabulary, VocabularyValue, STATES,
};
use crate::lore::RepositoryId;
use crate::manage_pages::Banner;
use crate::pages::{ago, rfc3339_ms};
use crate::pages_history::{clock, date};
use crate::tracker_item_detail::item_project_key;
use crate::tracker_pages::{encode_key, state_tone, ProjectChrome};
use crate::views::User;

#[derive(Default, Deserialize)]
#[serde(default)]
pub(crate) struct DocsParams {
    #[serde(rename = "type", alias = "doc_type")]
    pub(crate) doc_type: Option<String>,
    pub(crate) q: Option<String>,
    pub(crate) cursor: Option<String>,
    pub(crate) trail: Option<String>,
}

#[derive(Clone, Default, Deserialize)]
#[serde(default)]
pub(crate) struct DocParams {
    pub(crate) revisions: Option<String>,
    pub(crate) revisions_cursor: Option<String>,
    pub(crate) revisions_trail: Option<String>,
    pub(crate) commits_all: Option<String>,
    pub(crate) commits_cursor: Option<String>,
    pub(crate) commits_trail: Option<String>,
    pub(crate) decisions_all: Option<String>,
    pub(crate) decisions_cursor: Option<String>,
    pub(crate) decisions_trail: Option<String>,
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub(crate) struct DocDecisionForm {
    #[serde(skip_serializing)]
    pub(crate) csrf: Option<String>,
    pub(crate) decided_by: String,
    pub(crate) what: String,
    pub(crate) quote: String,
    pub(crate) on_behalf_of: String,
    pub(crate) model: String,
}

/// The status control's form: `from_status` is the status the page showed, which the write compares against.
#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub(crate) struct DocStatusForm {
    #[serde(skip_serializing)]
    pub(crate) csrf: Option<String>,
    pub(crate) from_status: String,
    pub(crate) status: String,
}

#[derive(Serialize)]
pub(crate) struct StatusOption {
    pub(crate) name: &'static str,
    pub(crate) selected: bool,
}

/// The document's newest status change, as the Provenance panel shows it.
#[derive(Serialize)]
pub(crate) struct DocStatusChangeView {
    pub(crate) changed_by: String,
    pub(crate) on_behalf_of: String,
    pub(crate) model: String,
    pub(crate) at: String,
}

#[derive(Serialize)]
pub(crate) struct DocsPage {
    pub(crate) title: String,
    pub(crate) user: Option<User>,
    pub(crate) nav: &'static str,
    pub(crate) tab: &'static str,
    pub(crate) project: ProjectChrome,
    pub(crate) base_href: String,
    pub(crate) query: String,
    pub(crate) doc_type: String,
    pub(crate) all_types_href: String,
    pub(crate) type_chips: Vec<DocTypeChip>,
    pub(crate) banner: Option<Banner>,
    pub(crate) rows: Vec<DocRow>,
    pub(crate) prev: Option<String>,
    pub(crate) next: Option<String>,
}

#[derive(Serialize)]
pub(crate) struct DocTypeChip {
    pub(crate) label: String,
    pub(crate) href: String,
    pub(crate) active: bool,
}

#[derive(Serialize)]
pub(crate) struct DocRow {
    pub(crate) slug: String,
    pub(crate) href: String,
    pub(crate) title: String,
    pub(crate) doc_type: String,
    pub(crate) status: String,
    pub(crate) status_tone: &'static str,
    pub(crate) steps_total: i64,
    pub(crate) steps_done: i64,
    pub(crate) version: i64,
    pub(crate) updated: String,
}

#[derive(Serialize)]
pub(crate) struct DocDetailPage {
    pub(crate) title: String,
    pub(crate) user: Option<User>,
    pub(crate) nav: &'static str,
    pub(crate) tab: &'static str,
    pub(crate) project: ProjectChrome,
    pub(crate) doc: DocView,
    pub(crate) steps_total: usize,
    pub(crate) steps_done: usize,
    pub(crate) step_state_counts: Vec<StepStateCount>,
    pub(crate) steps: Vec<DocStepRow>,
    /// The Edit plan panel: only for a structured plan and a signed-in caller who can write the project.
    pub(crate) plan_edit: Option<PlanEditPanel>,
    pub(crate) addresses: Vec<DocAddressRow>,
    pub(crate) decisions: Vec<DocDecisionView>,
    pub(crate) decisions_all_href: Option<String>,
    pub(crate) decisions_pager: PagerLinks,
    pub(crate) commits: Vec<DocCommitRow>,
    pub(crate) commits_all_href: Option<String>,
    pub(crate) commits_pager: PagerLinks,
    pub(crate) revisions_shown: bool,
    pub(crate) revisions_show_href: String,
    pub(crate) revisions: Vec<DocRevisionRow>,
    pub(crate) revisions_pager: PagerLinks,
    pub(crate) banner: Option<Banner>,
    pub(crate) decision_form: DocDecisionForm,
    pub(crate) status_options: Vec<StatusOption>,
    /// Whether the caller may move this document's status at all (`false` for a writer on an `in progress` or `done` one).
    pub(crate) status_form: bool,
}

#[derive(Serialize)]
pub(crate) struct DocView {
    pub(crate) slug: String,
    pub(crate) href: String,
    pub(crate) title: String,
    pub(crate) doc_type: String,
    pub(crate) status: String,
    pub(crate) status_tone: &'static str,
    pub(crate) version: i64,
    pub(crate) body_html: String,
    pub(crate) created_by: String,
    pub(crate) updated_by: String,
    pub(crate) on_behalf_of: String,
    pub(crate) model: String,
    pub(crate) created_at: String,
    pub(crate) updated_at: String,
    pub(crate) updated_ago: String,
    pub(crate) status_change: Option<DocStatusChangeView>,
}

#[derive(Serialize)]
pub(crate) struct StepStateCount {
    pub(crate) state: String,
    pub(crate) count: usize,
    pub(crate) tone: &'static str,
}

#[derive(Serialize)]
pub(crate) struct DocStepRow {
    pub(crate) id: String,
    pub(crate) key: String,
    pub(crate) href: Option<String>,
    pub(crate) title: String,
    pub(crate) state: String,
    pub(crate) state_tone: &'static str,
    pub(crate) claimed_for: String,
    /// The 1-based place in a structured plan; none for a removed step and for a plan not stored with its structure.
    pub(crate) position: Option<i64>,
    pub(crate) tags: Vec<String>,
    pub(crate) edited_after_approval: bool,
    /// A step the plan no longer has (a structured plan's step without a position); its task is kept.
    pub(crate) removed: bool,
}

/// The Edit plan panel's data: the version every form carries and the choices its selects offer.
#[derive(Serialize)]
pub(crate) struct PlanEditPanel {
    pub(crate) action: String,
    pub(crate) version: i64,
    /// The plan's sections other than the Steps section, which cannot be removed.
    pub(crate) sections: Vec<String>,
    /// The ids of the steps the plan has, in order.
    pub(crate) step_ids: Vec<String>,
}

#[derive(Serialize)]
pub(crate) struct DocAddressRow {
    pub(crate) key: String,
    pub(crate) href: Option<String>,
    pub(crate) title: String,
    pub(crate) state: String,
    pub(crate) state_tone: &'static str,
}

#[derive(Serialize)]
pub(crate) struct DocDecisionView {
    pub(crate) what: String,
    pub(crate) quote: String,
    pub(crate) decided_by: String,
    pub(crate) recorded_by: String,
    pub(crate) on_behalf_of: String,
    pub(crate) model: String,
    pub(crate) decided_ago: String,
}

#[derive(Serialize)]
pub(crate) struct DocCommitRow {
    pub(crate) rev_label: String,
    pub(crate) href: Option<String>,
    pub(crate) subject: String,
    pub(crate) task_key: String,
    pub(crate) task_href: Option<String>,
    pub(crate) step: String,
    pub(crate) pushed_by: String,
    pub(crate) model: String,
    pub(crate) when: String,
}

#[derive(Serialize)]
pub(crate) struct DocRevisionRow {
    pub(crate) version: i64,
    pub(crate) title: String,
    pub(crate) author: String,
    pub(crate) on_behalf_of: String,
    pub(crate) model: String,
    pub(crate) at: String,
}

#[derive(Serialize)]
pub(crate) struct PagerLinks {
    pub(crate) prev: Option<String>,
    pub(crate) next: Option<String>,
    pub(crate) latest: Option<String>,
}

#[derive(Clone, Default)]
pub(crate) struct DocQueryState {
    pub(crate) revisions_show: bool,
    pub(crate) revisions_cursor: String,
    pub(crate) revisions_trail: Vec<String>,
    pub(crate) commits_all: bool,
    pub(crate) commits_cursor: String,
    pub(crate) commits_trail: Vec<String>,
    pub(crate) decisions_all: bool,
    pub(crate) decisions_cursor: String,
    pub(crate) decisions_trail: Vec<String>,
}

impl DocQueryState {
    pub(crate) fn from_params(p: &DocParams) -> Self {
        let revisions_cursor = p.revisions_cursor.clone().unwrap_or_default();
        let revisions_show = p.revisions.as_deref() == Some("1") || !revisions_cursor.is_empty();
        let commits_cursor = p.commits_cursor.clone().unwrap_or_default();
        let commits_all = p.commits_all.as_deref() == Some("1") || !commits_cursor.is_empty();
        let decisions_cursor = p.decisions_cursor.clone().unwrap_or_default();
        let decisions_all = p.decisions_all.as_deref() == Some("1") || !decisions_cursor.is_empty();
        Self {
            revisions_show,
            revisions_cursor,
            revisions_trail: trail_of(p.revisions_trail.as_deref().unwrap_or_default()),
            commits_all,
            commits_cursor,
            commits_trail: trail_of(p.commits_trail.as_deref().unwrap_or_default()),
            decisions_all,
            decisions_cursor,
            decisions_trail: trail_of(p.decisions_trail.as_deref().unwrap_or_default()),
        }
    }

    pub(crate) fn href(&self, base: &str) -> String {
        let mut ser = url::form_urlencoded::Serializer::new(String::new());
        let mut any = false;
        let mut push = |k: &str, v: &str| {
            if !v.is_empty() {
                ser.append_pair(k, v);
                any = true;
            }
        };
        if self.revisions_show {
            push("revisions", "1");
        }
        push("revisions_cursor", &self.revisions_cursor);
        if !self.revisions_trail.is_empty() {
            push("revisions_trail", &trail_text(&self.revisions_trail));
        }
        if self.commits_all {
            push("commits_all", "1");
        }
        push("commits_cursor", &self.commits_cursor);
        if !self.commits_trail.is_empty() {
            push("commits_trail", &trail_text(&self.commits_trail));
        }
        if self.decisions_all {
            push("decisions_all", "1");
        }
        push("decisions_cursor", &self.decisions_cursor);
        if !self.decisions_trail.is_empty() {
            push("decisions_trail", &trail_text(&self.decisions_trail));
        }
        if any {
            format!("{base}?{}", ser.finish())
        } else {
            base.to_string()
        }
    }
}

pub(crate) fn section_pager(
    base: &str,
    state: &DocQueryState,
    cursor: &str,
    trail: &[String],
    next_cursor: &str,
    set: impl Fn(&mut DocQueryState, String, Vec<String>),
) -> PagerLinks {
    let prev = (!cursor.is_empty()).then(|| {
        let mut copy = state.clone();
        match trail.split_last() {
            Some((last, before)) => set(&mut copy, last.clone(), before.to_vec()),
            None => set(&mut copy, String::new(), Vec::new()),
        }
        copy.href(base)
    });
    let next = (!next_cursor.is_empty()).then(|| {
        let mut copy = state.clone();
        let mut after = trail.to_vec();
        if !cursor.is_empty() {
            after.push(cursor.to_string());
        }
        set(&mut copy, next_cursor.to_string(), after);
        copy.href(base)
    });
    let latest = (!cursor.is_empty()).then(|| {
        let mut copy = state.clone();
        set(&mut copy, String::new(), Vec::new());
        copy.href(base)
    });
    PagerLinks { prev, next, latest }
}

pub(crate) fn valid_slug(slug: &str) -> bool {
    !slug.is_empty()
        && slug != "."
        && slug != ".."
        && slug
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.')
}

/// The link to document `slug` under the project's docs list `docs_base` ([`ProjectChrome::docs_href`]: `/t/{key}/docs`,
/// or `/r/{id}/docs` under its repository). Documents link only within their own project.
pub(crate) fn doc_href(docs_base: &str, slug: &str) -> String {
    format!("{docs_base}/{}", encode_key(slug))
}

/// The link to item `key` from a docs page drawn with `chrome`, none for a key that names no project's item
/// (decision 5: another project's item stays `/t/{other}`).
pub(crate) fn item_href(chrome: &ProjectChrome, key: &str) -> Option<String> {
    item_project_key(key).map(|_| chrome.item_href(key))
}

pub(crate) fn doc_status_tone(status: &str) -> &'static str {
    match status {
        "in progress" | "in-progress" | "active" => "accent",
        "waiting for approval" | "needs-decision" | "needs-check" => "warn",
        "done" => "ok",
        "draft" => "info",
        _ => "plain",
    }
}

pub(crate) fn format_utc(raw: &str) -> String {
    match rfc3339_ms(raw) {
        Some(ms) => format!("{} {} UTC", date(ms), clock(ms)),
        None => raw.to_string(),
    }
}

pub(crate) fn format_ago(raw: &str, now: u64) -> String {
    rfc3339_ms(raw).map_or_else(|| "—".to_string(), |ms| ago(ms, now))
}

fn live_vocab_names(values: &[VocabularyValue]) -> Vec<String> {
    let mut live: Vec<&VocabularyValue> = values.iter().filter(|v| !v.archived).collect();
    live.sort_by(|a, b| a.position.cmp(&b.position).then_with(|| a.name.cmp(&b.name)));
    live.into_iter().map(|v| v.name.clone()).collect()
}

pub(crate) fn docs_href(base: &str, doc_type: &str, q: &str, cursor: &str, trail: &[String]) -> String {
    let doc_type = doc_type.trim();
    let q = q.trim();
    if doc_type.is_empty() && q.is_empty() && cursor.is_empty() && trail.is_empty() {
        return base.to_string();
    }
    let mut ser = url::form_urlencoded::Serializer::new(String::new());
    if !doc_type.is_empty() {
        ser.append_pair("type", doc_type);
    }
    if !q.is_empty() {
        ser.append_pair("q", q);
    }
    if !cursor.is_empty() {
        ser.append_pair("cursor", cursor);
    }
    if !trail.is_empty() {
        ser.append_pair("trail", &trail_text(trail));
    }
    format!("{base}?{}", ser.finish())
}

pub(crate) fn docs_pager(
    base: &str,
    doc_type: &str,
    q: &str,
    cursor: &str,
    trail: &[String],
    next_cursor: &str,
) -> (Option<String>, Option<String>) {
    let prev = (!cursor.is_empty()).then(|| match trail.split_last() {
        Some((last, before)) => docs_href(base, doc_type, q, last, before),
        None => docs_href(base, doc_type, q, "", &[]),
    });
    let next = (!next_cursor.is_empty()).then(|| {
        let mut after = trail.to_vec();
        if !cursor.is_empty() {
            after.push(cursor.to_string());
        }
        docs_href(base, doc_type, q, next_cursor, &after)
    });
    (prev, next)
}

pub(crate) fn build_type_chips(
    base: &str,
    active_type: &str,
    query: &str,
    vocabulary: &Vocabulary,
) -> Vec<DocTypeChip> {
    let mut names = live_vocab_names(&vocabulary.doc_types);
    if !active_type.is_empty() && !names.iter().any(|n| n == active_type) {
        names.push(active_type.to_string());
    }
    names
        .into_iter()
        .map(|label| {
            let active = label == active_type;
            let href = if active {
                docs_href(base, "", query, "", &[])
            } else {
                docs_href(base, &label, query, "", &[])
            };
            DocTypeChip { label, href, active }
        })
        .collect()
}

pub(crate) fn doc_row(docs_base: &str, doc: DocumentSummary, now: u64) -> DocRow {
    DocRow {
        href: doc_href(docs_base, &doc.slug),
        slug: doc.slug,
        title: doc.title,
        doc_type: doc.doc_type,
        status_tone: doc_status_tone(&doc.status),
        status: doc.status,
        steps_total: doc.steps_total,
        steps_done: doc.steps_done,
        version: doc.version,
        updated: format_ago(&doc.updated_at, now),
    }
}

/// The rows of the Steps table: the plan's own steps in its order, then the removed ones.
pub(crate) fn step_rows(chrome: &ProjectChrome, structured: bool, steps: Vec<DocumentStep>) -> Vec<DocStepRow> {
    let mut rows: Vec<DocStepRow> = steps
        .into_iter()
        .map(|s| DocStepRow {
            href: item_href(chrome, &s.key),
            removed: structured && s.position.is_none(),
            position: s.position,
            tags: s.tags,
            edited_after_approval: s.edited_after_approval,
            id: s.id,
            key: s.key,
            title: s.title,
            state_tone: state_tone(&s.state),
            state: s.state,
            claimed_for: s.claimed_for.unwrap_or_default(),
        })
        .collect();
    rows.sort_by_key(|r| r.removed);
    rows
}

/// The Edit plan panel of document `doc` at `href`, none unless the plan is structured and the caller can write.
pub(crate) fn plan_edit_panel(
    structured: bool,
    can_write: bool,
    href: &str,
    doc: &Document,
    rows: &[DocStepRow],
) -> Option<PlanEditPanel> {
    if !structured || !can_write {
        return None;
    }
    let sections = planmarkdown::parse(&doc.body, None)
        .map(|parsed| {
            parsed
                .plan
                .sections
                .into_iter()
                .map(|s| s.title)
                .filter(|t| t.as_str() != planmarkdown::STEPS_SECTION)
                .collect()
        })
        .unwrap_or_default();
    let step_ids = rows.iter().filter(|r| !r.removed).map(|r| r.id.clone()).collect();
    Some(PlanEditPanel {
        action: format!("{href}/plan"),
        version: doc.version,
        sections,
        step_ids,
    })
}

pub(crate) fn step_state_counts(steps: &[DocumentStep]) -> Vec<StepStateCount> {
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for s in steps {
        *counts.entry(s.state.as_str()).or_insert(0) += 1;
    }
    let mut out = Vec::new();
    for state in STATES {
        if let Some(count) = counts.remove(state) {
            out.push(StepStateCount {
                state: state.to_string(),
                count,
                tone: state_tone(state),
            });
        }
    }
    let mut extra: Vec<(&str, usize)> = counts.into_iter().collect();
    extra.sort_by_key(|(state, _)| *state);
    for (state, count) in extra {
        out.push(StepStateCount {
            state: state.to_string(),
            count,
            tone: state_tone(state),
        });
    }
    out
}

fn revision_href(repo: &str, sig: &str) -> Option<String> {
    if RepositoryId::parse(repo).is_none()
        || sig.is_empty()
        || sig.len() > 128
        || !sig.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return None;
    }
    Some(format!("/r/{repo}/rev/{sig}"))
}

pub(crate) fn commit_row(chrome: &ProjectChrome, commit: CommitSummary, now: u64) -> DocCommitRow {
    let href = revision_href(&commit.repository, &commit.signature);
    let short_sig = commit
        .signature
        .get(..commit.signature.len().min(7))
        .unwrap_or(&commit.signature);
    let rev_label = if short_sig.is_empty() {
        "—".to_string()
    } else {
        format!("rev:{short_sig}")
    };
    let task_key = commit.task_key.unwrap_or_default();
    let task_href = item_href(chrome, &task_key);
    let pushed_by = if !commit.pushed_by_handle.is_empty() {
        commit.pushed_by_handle
    } else {
        commit.committed_by.or(commit.created_by).unwrap_or_default()
    };
    let when_raw = commit
        .committed_at
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or(&commit.seen_at);
    DocCommitRow {
        rev_label,
        href,
        subject: commit.subject.unwrap_or_default(),
        task_key,
        task_href,
        step: commit.step.unwrap_or_default(),
        pushed_by,
        model: commit.model.unwrap_or_default(),
        when: format_ago(when_raw, now),
    }
}

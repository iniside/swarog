//! The document sync (`trackerapi::Items::sync_document`): every input is checked before any I/O, the project
//! is read by its id or key, and one statement (`tracker.sync_document`, `document_store.rs`) writes.

use std::collections::HashSet;

use authzapi::Principal;
use opsapi::Error;
use planmarkdown::{normalised, parse, render, trim_blank, Plan, Section, Step};
use trackerapi::{
    DocSection, DocStep, DocumentSynced, MAX_AREA_NAME_BYTES, MAX_BODY_BYTES, MAX_DOC_BODY_BYTES, MAX_DOC_MENTIONS,
    MAX_DOC_SECTIONS, MAX_DOC_STEPS, MAX_SLUG_BYTES, MAX_STEP_TAGS, MAX_TAG_BYTES, MAX_TITLE_BYTES, WRITE,
};

use crate::document_store::{self, SyncWrite, Synced};
use crate::item_store::Refusal;
use crate::items::{check_handles, check_model, id_of, parse_key, purged, refused, MAY_NOT_WRITE};
use crate::service::{holds, internal, Projects, REGISTRATION_PENDING, UNKNOWN_PROJECT};

pub(crate) const MALFORMED_SLUG: &str =
    "slug: a lowercase letter or digit, then at most 255 lowercase letters, digits or dashes";
pub(crate) const MALFORMED_STEP_ID: &str =
    "steps: a step id is digits without a leading zero and at most one lowercase letter";
pub(crate) const TASK_TYPE_ARCHIVED: &str =
    "steps: the item type task is archived; a step without a key needs it for its new task";
pub(crate) const NEGATIVE_VERSION: &str =
    "expected_version: 0 for a new document, else the version the file was synced at";
pub(crate) const SECTIONS_MISSING: &str = "sections: a plan is synced with its sections; update the tracker CLI";
pub(crate) const PLAN_UNREADABLE: &str =
    "sections, steps: the plan does not read back as sent (a `## ` or `### ` line in a \
     section or step text, or a title or header value over one line)";
pub(crate) const PLAN_FORMAT_DIFFERS: &str =
    "body: client and server plan format differ; the body is not the render of its sections and steps";
pub(crate) use planmarkdown::PLAN_APPROVED;

/// The document type whose sync stores the plan's structure.
pub(crate) const PLAN: &str = "plan";

/// The arguments of [`trackerapi::Items::sync_document`] after the identity, but the `status` it ignores.
#[derive(Clone)]
pub(crate) struct SyncDocument {
    pub(crate) project: String,
    pub(crate) slug: String,
    pub(crate) doc_type: String,
    pub(crate) title: String,
    pub(crate) body: String,
    pub(crate) steps: Vec<DocStep>,
    pub(crate) expected_version: i64,
    pub(crate) on_behalf_of: String,
    pub(crate) model: String,
    /// The priority and the area name the step tasks this sync creates get; empty for none.
    pub(crate) priority: String,
    pub(crate) area: String,
    /// A plan's `##` sections in file order; ignored, but for their caps, for other types.
    pub(crate) sections: Vec<DocSection>,
}

pub(crate) fn is_slug(slug: &str) -> bool {
    let bytes = slug.as_bytes();
    let allowed = |b: &u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    bytes.len() <= MAX_SLUG_BYTES
        && bytes.first().is_some_and(allowed)
        && bytes.iter().all(|b| allowed(b) || *b == b'-')
}

/// Digits without a leading zero whose number fits a u32, then at most one lowercase letter: one id has one
/// spelling and is at most 11 bytes.
pub(crate) fn is_step_id(id: &str) -> bool {
    let digits = id.strip_suffix(|c: char| c.is_ascii_lowercase()).unwrap_or(id);
    !digits.is_empty()
        && !(digits.len() > 1 && digits.starts_with('0'))
        && digits.parse::<u32>().is_ok()
        && digits.bytes().all(|b| b.is_ascii_digit())
}

pub(crate) fn check_tags(id: &str, tags: &[String]) -> Result<(), Error> {
    if tags.len() > MAX_STEP_TAGS {
        return Err(Error::invalid(format!(
            "steps: step {id} has more than {MAX_STEP_TAGS} tags"
        )));
    }
    let token = |tag: &String| {
        tag.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'_' || b == b'-')
    };
    if tags
        .iter()
        .any(|tag| tag.is_empty() || tag.len() > MAX_TAG_BYTES || !token(tag))
    {
        return Err(Error::invalid(format!(
            "steps: a tag of step {id} is 1 to {MAX_TAG_BYTES} ASCII letters, digits, '.', '_' or '-'"
        )));
    }
    Ok(())
}

fn check_sections(sections: &[DocSection]) -> Result<(), Error> {
    if sections.len() > MAX_DOC_SECTIONS {
        return Err(Error::invalid(format!("sections: at most {MAX_DOC_SECTIONS}")));
    }
    let mut titles = HashSet::with_capacity(sections.len());
    for section in sections {
        if section.title.is_empty() || section.title.len() > MAX_TITLE_BYTES {
            return Err(Error::invalid(format!(
                "sections: a title is 1 to {MAX_TITLE_BYTES} bytes"
            )));
        }
        if !titles.insert(section.title.as_str()) {
            return Err(Error::invalid("sections: section titles are unique"));
        }
    }
    if sections.iter().map(|s| s.body.len()).sum::<usize>() > MAX_DOC_BODY_BYTES {
        return Err(Error::invalid(format!(
            "sections: at most {MAX_DOC_BODY_BYTES} bytes of bodies together"
        )));
    }
    Ok(())
}

/// The byte range `step` gives, when it is one of `body` on character boundaries.
fn step_range(body: &str, step: &DocStep) -> Option<(usize, usize)> {
    let start = usize::try_from(step.start).ok()?;
    let end = usize::try_from(step.end).ok()?;
    (start <= end && end <= body.len() && body.is_char_boundary(start) && body.is_char_boundary(end))
        .then_some((start, end))
}

fn check_steps(body: &str, steps: &[DocStep]) -> Result<(), Error> {
    if steps.len() > MAX_DOC_STEPS {
        return Err(Error::invalid(format!("steps: at most {MAX_DOC_STEPS}")));
    }
    let mut ids = HashSet::with_capacity(steps.len());
    let mut ranges = Vec::with_capacity(steps.len());
    for step in steps {
        let id = step.id.as_str();
        if !is_step_id(id) {
            return Err(Error::invalid(MALFORMED_STEP_ID));
        }
        if !ids.insert(id) {
            return Err(Error::invalid(format!(
                "steps: step {id} appears twice; step ids are unique"
            )));
        }
        check_tags(id, &step.tags)?;
        if !step.key.is_empty() && parse_key(&step.key).is_none() {
            return Err(Error::invalid(format!(
                "steps: the key of step {id} is not an item key"
            )));
        }
        // The task's title is "<id>: <title>".
        let title_cap = MAX_TITLE_BYTES.saturating_sub(id.len() + 2);
        if step.title.is_empty() || step.title.len() > title_cap {
            return Err(Error::invalid(format!(
                "steps: the title of step {id} is 1 to {title_cap} bytes"
            )));
        }
        let Some((start, end)) = step_range(body, step) else {
            return Err(Error::invalid(format!(
                "steps: the text of step {id} is not a range of the body on character boundaries"
            )));
        };
        if end - start > MAX_BODY_BYTES {
            return Err(Error::invalid(format!(
                "steps: the text of step {id} is over {MAX_BODY_BYTES} bytes"
            )));
        }
        ranges.push((start, end, id));
    }
    ranges.sort();
    for pair in ranges.windows(2) {
        let ((_, end, a), (start, _, b)) = (pair[0], pair[1]);
        if start < end {
            return Err(Error::invalid(format!(
                "steps: the texts of step {a} and step {b} overlap"
            )));
        }
    }
    Ok(())
}

/// Every input of a sync but `doc_type` (a live row) and the project, checked before its first pool, authz or
/// directory call.
fn check_sync(sync: &SyncDocument) -> Result<(), Error> {
    if !is_slug(&sync.slug) {
        return Err(Error::invalid(MALFORMED_SLUG));
    }
    if sync.title.is_empty() || sync.title.len() > MAX_TITLE_BYTES {
        return Err(Error::invalid(format!("title: 1 to {MAX_TITLE_BYTES} bytes")));
    }
    if sync.body.len() > MAX_DOC_BODY_BYTES {
        return Err(Error::invalid(format!("body: at most {MAX_DOC_BODY_BYTES} bytes")));
    }
    if sync.expected_version < 0 {
        return Err(Error::invalid(NEGATIVE_VERSION));
    }
    check_model(&sync.model)?;
    check_handles(&[("on_behalf_of", &sync.on_behalf_of)])?;
    // Longer than any priority or area name; a shorter unknown one is refused by the statement.
    for (field, value, cap) in [
        ("priority", &sync.priority, MAX_TITLE_BYTES),
        ("area", &sync.area, MAX_AREA_NAME_BYTES),
    ] {
        if value.len() > cap {
            return Err(Error::invalid(format!("{field}: at most {cap} bytes")));
        }
    }
    check_sections(&sync.sections)?;
    check_steps(&sync.body, &sync.steps)
}

/// A plan as a sync stores it: the render at the next version, the render at `expected_version` (the stored body
/// when nothing changed), the sections, and per step the offset in `body` where a keyless step's heading takes the
/// key `tracker.sync_document` gives its new task.
pub(crate) struct Rendered {
    pub(crate) body: String,
    pub(crate) same: String,
    pub(crate) sections: String,
    pub(crate) key_at: Vec<Option<i32>>,
}

/// The plan `sync` stores, rendered from its header, sections and steps (each step's text its range of `body`); the
/// checks of a plan sync that need the render, all before any I/O.
fn render_plan(sync: &SyncDocument) -> Result<Rendered, Error> {
    if sync.sections.is_empty() {
        return Err(Error::invalid(SECTIONS_MISSING));
    }
    let mut steps = Vec::with_capacity(sync.steps.len());
    for step in &sync.steps {
        if step.tags.is_empty() {
            return Err(Error::invalid(format!("steps: step {} has no tags", step.id)));
        }
        let Some((start, end)) = step_range(&sync.body, step) else {
            return Err(Error::invalid(format!(
                "steps: the text of step {} is not a range of the body",
                step.id
            )));
        };
        steps.push(Step {
            id: step.id.clone(),
            key: (!step.key.is_empty()).then(|| step.key.clone()),
            title: step.title.clone(),
            tags: step.tags.clone(),
            body: trim_blank(&sync.body[start..end]).to_string(),
        });
    }
    let sections = sync.sections.iter().map(|s| Section {
        title: s.title.clone(),
        body: trim_blank(&s.body).to_string(),
    });
    let mut plan = Plan {
        title: sync.title.clone(),
        priority: sync.priority.clone(),
        area: sync.area.clone(),
        version: sync.expected_version,
        sections: sections.collect(),
        steps,
    };
    let same = render(&plan);
    if !parse(&same, None).is_ok_and(|parsed| parsed.plan == plan) {
        return Err(Error::invalid(PLAN_UNREADABLE));
    }
    if normalised(&sync.body) != normalised(&same) {
        return Err(Error::invalid(PLAN_FORMAT_DIFFERS));
    }
    plan.version = sync.expected_version.saturating_add(1);
    let body = render(&plan);
    if body.len() > MAX_DOC_BODY_BYTES {
        return Err(Error::invalid(format!(
            "body: the plan renders over {MAX_DOC_BODY_BYTES} bytes"
        )));
    }
    let parsed = parse(&body, None).map_err(|_| Error::internal("tracker: a plan render does not parse"))?;
    let line_starts: Vec<usize> = std::iter::once(0)
        .chain(body.match_indices('\n').map(|(at, _)| at + 1))
        .collect();
    // A key goes right after `### Step <id>`, where the render puts ` (<key>)`.
    let key_at = parsed
        .steps()
        .map(|(step, span)| match step.key {
            Some(_) => Ok(None),
            None => i32::try_from(line_starts[span.line - 1] + "### Step ".len() + step.id.len())
                .map(Some)
                .map_err(|_| Error::internal("tracker: a plan render over i32 bytes")),
        })
        .collect::<Result<_, _>>()?;
    let sections: Vec<DocSection> = plan
        .sections
        .into_iter()
        .map(|Section { title, body }| DocSection { title, body })
        .collect();
    let sections =
        serde_json::to_string(&sections).map_err(|e| Error::internal(format!("tracker: sections as json: {e}")))?;
    Ok(Rendered {
        body,
        same,
        sections,
        key_at,
    })
}

/// The body without its step heading lines, whose keys name the steps' own tasks.
pub(crate) fn mention_text(body: &str) -> String {
    body.lines()
        .filter(|line| !line.starts_with("### Step "))
        .collect::<Vec<_>>()
        .join("\n")
}

impl Projects {
    pub(crate) async fn document_sync(&self, caller: Principal, sync: SyncDocument) -> Result<DocumentSynced, Error> {
        check_sync(&sync)?;
        let rendered = if sync.doc_type == PLAN {
            Some(render_plan(&sync)?)
        } else {
            None
        };
        let stored = rendered.as_ref().map_or(sync.body.as_str(), |r| r.body.as_str());
        let (row, held) = self.visible(&caller, &sync.project).await?;
        if !row.granted {
            return Err(Error::unavailable(REGISTRATION_PENDING));
        }
        if !holds(&held, WRITE) {
            return Err(Error::forbidden(MAY_NOT_WRITE));
        }
        let on_behalf_of = self
            .effective_member("on_behalf_of", &row.id, &caller, sync.on_behalf_of)
            .await?;
        let on_behalf_of = id_of(&on_behalf_of);
        let mentions = self
            .mentions(&caller, &held, &row.id, &mention_text(stored), MAX_DOC_MENTIONS)
            .await?;
        let steps =
            serde_json::to_string(&sync.steps).map_err(|e| Error::internal(format!("tracker: steps as json: {e}")))?;
        let write = SyncWrite {
            project: &row.id,
            slug: &sync.slug,
            doc_type: &sync.doc_type,
            title: &sync.title,
            body: &sync.body,
            render: stored,
            same: rendered.as_ref().map_or(sync.body.as_str(), |r| r.same.as_str()),
            sections: rendered.as_ref().map(|r| r.sections.as_str()),
            key_at: rendered.as_ref().map(|r| r.key_at.clone()),
            steps,
            expected: sync.expected_version,
            actor: &caller.id,
            on_behalf_of: &on_behalf_of,
            model: &sync.model,
            priority: &sync.priority,
            area: &sync.area,
            mentions: &mentions,
        };
        let synced = match document_store::sync(&self.pipe, &write).await.map_err(internal)? {
            Synced::Ok(synced) => synced,
            Synced::Purged(user) => return Err(purged(&user, &caller, &[("on_behalf_of", &on_behalf_of)])),
            Synced::Gone => return Err(Error::not_found(UNKNOWN_PROJECT)),
            Synced::Pending => return Err(Error::unavailable(REGISTRATION_PENDING)),
            Synced::Approved => return Err(Error::conflict(PLAN_APPROVED)),
            Synced::TooBig => {
                return Err(Error::invalid(format!(
                    "body: the plan with its new step keys is over {MAX_DOC_BODY_BYTES} bytes"
                )))
            }
            Synced::Stale(stored) => {
                return Err(Error::conflict(format!(
                    "expected_version: the document is at version {stored}"
                )))
            }
            Synced::Behind(id) => {
                return Err(Error::conflict(format!(
                    "steps: the file is behind; step {id} has a task its heading does not name"
                )))
            }
            Synced::DocType(live) => {
                let live = if live.is_empty() { "none".to_string() } else { live };
                return Err(Error::invalid(format!("doc_type: not one of {live}")));
            }
            // Only a sync creating a step task checks the vocabulary: the type task, the priority and the area.
            Synced::Refused {
                what: Refusal::Type, ..
            } => return Err(Error::invalid(TASK_TYPE_ARCHIVED)),
            Synced::Refused { what, live } => return Err(refused(what, &live)),
            Synced::Range(id) => {
                return Err(Error::invalid(format!(
                    "steps: the text of step {id} is not a range of the body on character boundaries"
                )))
            }
            Synced::Obsolete(id) => {
                return Err(Error::invalid(format!(
                    "steps: step {id} was removed and its task is obsolete; give the step a new id"
                )))
            }
            Synced::Key(message) => return Err(Error::invalid(format!("steps: {message}"))),
            Synced::Unexpected(status) => {
                tracing::error!(status = %status, "tracker: sync_document answered an unknown status");
                return Err(Error::internal(format!("tracker: sync_document answered {status}")));
            }
        };
        tracing::info!(project = %row.id, by = %caller.id, slug = %sync.slug, version = synced.version, "tracker: document synced");
        Ok(synced)
    }
}

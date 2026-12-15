//! The document sync (`trackerapi::Items::sync_document`): every input is checked before any I/O, the project
//! is read by its id or key, and one statement (`tracker.sync_document`, `document_store.rs`) writes.

use authzapi::Principal;
use opsapi::Error;
use trackerapi::{
    DocStep, DocumentSynced, DOC_STATUSES, MAX_AREA_NAME_BYTES, MAX_BODY_BYTES, MAX_DOC_BODY_BYTES, MAX_DOC_MENTIONS, MAX_DOC_STEPS, MAX_SLUG_BYTES,
    MAX_TITLE_BYTES, WRITE,
};

use crate::document_store::{self, Synced, SyncWrite};
use crate::item_store::Refusal;
use crate::items::{check_handles, check_model, id_of, parse_key, purged, refused, MAY_NOT_WRITE};
use crate::service::{holds, internal, Projects, REGISTRATION_PENDING, UNKNOWN_PROJECT};

pub(crate) const MALFORMED_SLUG: &str =
    "slug: a lowercase letter or digit, then at most 255 lowercase letters, digits or dashes";
pub(crate) const MALFORMED_STEP_ID: &str = "steps: a step id is digits without a leading zero and at most one lowercase letter";
pub(crate) const TASK_TYPE_ARCHIVED: &str = "steps: the item type task is archived; a step without a key needs it for its new task";
pub(crate) const NEGATIVE_VERSION: &str = "expected_version: 0 for a new document, else the version the file was synced at";

/// The arguments of [`trackerapi::Items::sync_document`] after the identity.
pub(crate) struct SyncDocument {
    pub(crate) project: String,
    pub(crate) slug: String,
    pub(crate) doc_type: String,
    pub(crate) status: String,
    pub(crate) title: String,
    pub(crate) body: String,
    pub(crate) steps: Vec<DocStep>,
    pub(crate) expected_version: i64,
    pub(crate) on_behalf_of: String,
    pub(crate) model: String,
    /// The priority and the area name the step tasks this sync creates get; empty for none.
    pub(crate) priority: String,
    pub(crate) area: String,
}

pub(crate) fn is_slug(slug: &str) -> bool {
    let bytes = slug.as_bytes();
    let allowed = |b: &u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    bytes.len() <= MAX_SLUG_BYTES
        && bytes.first().is_some_and(allowed)
        && bytes.iter().all(|b| allowed(b) || *b == b'-')
}

/// A step id as its order: the number and the letter (0 for none); `None` for no step id. A leading zero is no step
/// id, so one order has one spelling and a valid id is at most 11 bytes.
fn step_order(id: &str) -> Option<(u32, u8)> {
    let (digits, letter) = match id.as_bytes().last() {
        Some(b) if b.is_ascii_lowercase() => (&id[..id.len() - 1], *b),
        _ => (id, 0),
    };
    if digits.is_empty() || (digits.len() > 1 && digits.starts_with('0')) || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok().map(|n| (n, letter))
}

/// The byte range `step` gives, when it is one of `body` on character boundaries.
fn step_range(body: &str, step: &DocStep) -> Option<(usize, usize)> {
    let start = usize::try_from(step.start).ok()?;
    let end = usize::try_from(step.end).ok()?;
    (start <= end && end <= body.len() && body.is_char_boundary(start) && body.is_char_boundary(end)).then_some((start, end))
}

fn check_steps(body: &str, steps: &[DocStep]) -> Result<(), Error> {
    if steps.len() > MAX_DOC_STEPS {
        return Err(Error::invalid(format!("steps: at most {MAX_DOC_STEPS}")));
    }
    let mut previous: Option<(&str, (u32, u8))> = None;
    let mut ranges = Vec::with_capacity(steps.len());
    for step in steps {
        let id = step.id.as_str();
        let order = step_order(id).ok_or_else(|| Error::invalid(MALFORMED_STEP_ID))?;
        if let Some((before, before_order)) = previous {
            if order <= before_order {
                return Err(Error::invalid(format!("steps: step {id} follows step {before}; step ids are unique and ascending")));
            }
        }
        previous = Some((id, order));
        if !step.key.is_empty() && parse_key(&step.key).is_none() {
            return Err(Error::invalid(format!("steps: the key of step {id} is not an item key")));
        }
        // The task's title is "<id>: <title>".
        let title_cap = MAX_TITLE_BYTES.saturating_sub(id.len() + 2);
        if step.title.is_empty() || step.title.len() > title_cap {
            return Err(Error::invalid(format!("steps: the title of step {id} is 1 to {title_cap} bytes")));
        }
        let Some((start, end)) = step_range(body, step) else {
            return Err(Error::invalid(format!("steps: the text of step {id} is not a range of the body on character boundaries")));
        };
        if end - start > MAX_BODY_BYTES {
            return Err(Error::invalid(format!("steps: the text of step {id} is over {MAX_BODY_BYTES} bytes")));
        }
        ranges.push((start, end, id));
    }
    ranges.sort();
    for pair in ranges.windows(2) {
        let ((_, end, a), (start, _, b)) = (pair[0], pair[1]);
        if start < end {
            return Err(Error::invalid(format!("steps: the texts of step {a} and step {b} overlap")));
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
    if !DOC_STATUSES.contains(&sync.status.as_str()) {
        return Err(Error::invalid(format!("status: not one of {}", DOC_STATUSES.join(", "))));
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
    for (field, value, cap) in [("priority", &sync.priority, MAX_TITLE_BYTES), ("area", &sync.area, MAX_AREA_NAME_BYTES)] {
        if value.len() > cap {
            return Err(Error::invalid(format!("{field}: at most {cap} bytes")));
        }
    }
    check_steps(&sync.body, &sync.steps)
}

/// The body without its step heading lines, whose keys name the steps' own tasks.
fn mention_text(body: &str) -> String {
    body.lines().filter(|line| !line.starts_with("### Step ")).collect::<Vec<_>>().join("\n")
}

impl Projects {
    pub(crate) async fn document_sync(&self, caller: Principal, sync: SyncDocument) -> Result<DocumentSynced, Error> {
        check_sync(&sync)?;
        let (row, held) = self.visible(&caller, &sync.project).await?;
        if !row.granted {
            return Err(Error::unavailable(REGISTRATION_PENDING));
        }
        if !holds(&held, WRITE) {
            return Err(Error::forbidden(MAY_NOT_WRITE));
        }
        let on_behalf_of = self.effective_member("on_behalf_of", &row.id, &caller, sync.on_behalf_of).await?;
        let on_behalf_of = id_of(&on_behalf_of);
        let mentions = self.mentions(&caller, &held, &row.id, &mention_text(&sync.body), MAX_DOC_MENTIONS).await?;
        let steps = serde_json::to_string(&sync.steps).map_err(|e| Error::internal(format!("tracker: steps as json: {e}")))?;
        let write = SyncWrite {
            project: &row.id,
            slug: &sync.slug,
            doc_type: &sync.doc_type,
            status: &sync.status,
            title: &sync.title,
            body: &sync.body,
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
            Synced::Stale(stored) => {
                return Err(Error::conflict(format!("expected_version: the document is at version {stored}")))
            }
            Synced::Behind(id) => {
                return Err(Error::conflict(format!("steps: the file is behind; step {id} has a task its heading does not name")))
            }
            Synced::DocType(live) => {
                let live = if live.is_empty() { "none".to_string() } else { live };
                return Err(Error::invalid(format!("doc_type: not one of {live}")));
            }
            // Only a sync creating a step task checks the vocabulary: the type task, the priority and the area.
            Synced::Refused { what: Refusal::Type, .. } => return Err(Error::invalid(TASK_TYPE_ARCHIVED)),
            Synced::Refused { what, live } => return Err(refused(what, &live)),
            Synced::Range(id) => {
                return Err(Error::invalid(format!("steps: the text of step {id} is not a range of the body on character boundaries")))
            }
            Synced::Obsolete(id) => {
                return Err(Error::invalid(format!("steps: step {id} was removed and its task is obsolete; give the step a new id")))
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

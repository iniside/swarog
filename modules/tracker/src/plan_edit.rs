//! The plan edit (`trackerapi::User::edit_plan`, structured-plans decision 5): the inputs are checked before any I/O,
//! then one transaction locks the plan as `tracker.sync_document` does (`tracker.lock_plan`), composes it from its
//! stored structure and step tasks, applies the edit, renders it at the next version, checks that the render reads
//! back as the edited plan, and writes it with `tracker.edit_plan` (`plan_edit_schema.rs`), so no step text written
//! between the read and the write is lost from the revision. An added step's task is made and a removed step's task
//! retired by the plpgsql helpers sync uses (`tracker.add_step_task`, `tracker.retire_step_tasks`, `document_store.rs`).

use authzapi::Principal;
use opsapi::Error;
use pgpipe::tokio_postgres::types::Type;
use planmarkdown::{parse, render, trim_blank, Plan, Section, Step, STEPS_SECTION};
use serde_json::json;
use trackerapi::{
    DocSection, PlanEdit, PlanEditOp, PlanEdited, CLOSED_STATES, MAX_DOC_BODY_BYTES, MAX_DOC_MENTIONS,
    MAX_DOC_SECTIONS, MAX_DOC_STEPS, MAX_TITLE_BYTES, WRITE,
};

use crate::document_reads::{composed, UNKNOWN_DOCUMENT};
use crate::documents::{
    check_tags, is_slug, is_step_id, mention_text, MALFORMED_SLUG, MALFORMED_STEP_ID, NEGATIVE_VERSION,
    TASK_TYPE_ARCHIVED,
};
use crate::item_store::{refusal, Refusal};
use crate::items::{check_handles, check_model, id_of, purged, refused, MAY_NOT_WRITE};
use crate::link_store::Mentions;
use crate::links::mentioned;
use crate::service::{holds, internal, Projects, REGISTRATION_PENDING, UNKNOWN_PROJECT};

pub(crate) const NOT_STRUCTURED: &str =
    "slug: the document is not a plan stored with its structure; sync it with the tracker CLI";
pub(crate) const OP_REQUIRED: &str = "op: the edit needs one";
pub(crate) const STEPS_SECTION_STAYS: &str = "edit: the Steps section holds the steps and cannot be removed";
pub(crate) const EDIT_UNREADABLE: &str =
    "edit: the plan would not read back as edited (a `## ` or `### ` line outside a code fence, or an open fence)";

/// The arguments of [`trackerapi::User::edit_plan`] after the identity.
pub(crate) struct EditPlan {
    pub(crate) project: String,
    pub(crate) slug: String,
    pub(crate) expected_version: i64,
    pub(crate) edit: PlanEdit,
    pub(crate) on_behalf_of: String,
    pub(crate) model: String,
}

fn check_title(title: &str) -> Result<(), Error> {
    if title.is_empty() || title.len() > MAX_TITLE_BYTES || title.contains(['\n', '\r']) {
        return Err(Error::invalid(format!(
            "edit: a section title is 1 to {MAX_TITLE_BYTES} bytes on one line"
        )));
    }
    Ok(())
}

/// What an edit asks once its fields are checked; `after` is the step a step goes after, none for the first place.
enum Op {
    SetSection {
        title: String,
        body: String,
    },
    RemoveSection {
        title: String,
    },
    SetTags {
        id: String,
        tags: Vec<String>,
    },
    AddStep {
        id: String,
        title: String,
        body: String,
        tags: Vec<String>,
        after: Option<String>,
    },
    RemoveStep {
        id: String,
    },
    MoveStep {
        id: String,
        after: Option<String>,
    },
}

/// A step id field of an edit: well formed, and never the step's own id when it names the step to go after.
fn check_step_ids(id: &str, after: Option<&String>) -> Result<(), Error> {
    if !is_step_id(id) {
        return Err(Error::invalid(MALFORMED_STEP_ID));
    }
    match after {
        Some(after) if !is_step_id(after) => Err(Error::invalid(format!("after: {MALFORMED_STEP_ID}"))),
        Some(after) if after == id => Err(Error::invalid(format!("after: step {id} cannot go after itself"))),
        _ => Ok(()),
    }
}

fn check_tag_list(id: &str, tags: &[String]) -> Result<(), Error> {
    if tags.is_empty() {
        return Err(Error::invalid(format!("tags: step {id} has no tags")));
    }
    check_tags(id, tags)
}

/// The fields `edit` carries, in the order the wire names them.
fn present(edit: &PlanEdit) -> [(&'static str, bool); 5] {
    [
        ("title", edit.title.is_some()),
        ("body", edit.body.is_some()),
        ("id", edit.id.is_some()),
        ("tags", edit.tags.is_some()),
        ("after", edit.after.is_some()),
    ]
}

/// Refuses a field of `edit` that `op` does not use, and one of `needs` it lacks, naming the field.
fn check_fields(edit: &PlanEdit, op: &str, needs: &[&str], optional: &[&str]) -> Result<(), Error> {
    for (field, set) in present(edit) {
        if needs.contains(&field) && !set {
            return Err(Error::invalid(format!("{field}: the {op} edit needs it")));
        }
        if set && !needs.contains(&field) && !optional.contains(&field) {
            return Err(Error::invalid(format!("{field}: the {op} edit does not use it")));
        }
    }
    Ok(())
}

/// Every input but the project, checked before any I/O.
fn check_edit(edit: &EditPlan) -> Result<Op, Error> {
    if !is_slug(&edit.slug) {
        return Err(Error::invalid(MALFORMED_SLUG));
    }
    if edit.expected_version < 0 {
        return Err(Error::invalid(NEGATIVE_VERSION));
    }
    check_model(&edit.model)?;
    check_handles(&[("on_behalf_of", &edit.on_behalf_of)])?;
    let e = &edit.edit;
    let field = |v: &Option<String>| v.clone().unwrap_or_default();
    match e.op {
        PlanEditOp::Missing => Err(Error::invalid(OP_REQUIRED)),
        PlanEditOp::Section => {
            check_fields(e, "section", &["title", "body"], &[])?;
            let (title, body) = (field(&e.title), field(&e.body));
            check_title(&title)?;
            if body.len() > MAX_DOC_BODY_BYTES {
                return Err(Error::invalid(format!(
                    "body: a section body is at most {MAX_DOC_BODY_BYTES} bytes"
                )));
            }
            Ok(Op::SetSection { title, body })
        }
        PlanEditOp::RemoveSection => {
            check_fields(e, "remove_section", &["title"], &[])?;
            let title = field(&e.title);
            check_title(&title)?;
            if title == STEPS_SECTION {
                return Err(Error::invalid(STEPS_SECTION_STAYS));
            }
            Ok(Op::RemoveSection { title })
        }
        PlanEditOp::Tags => {
            check_fields(e, "tags", &["id", "tags"], &[])?;
            let (id, tags) = (field(&e.id), e.tags.clone().unwrap_or_default());
            check_step_ids(&id, None)?;
            check_tag_list(&id, &tags)?;
            Ok(Op::SetTags { id, tags })
        }
        PlanEditOp::AddStep => {
            check_fields(e, "add_step", &["id", "title", "body", "tags"], &["after"])?;
            let (id, title, body, tags) = (
                field(&e.id),
                field(&e.title),
                field(&e.body),
                e.tags.clone().unwrap_or_default(),
            );
            check_step_ids(&id, e.after.as_ref())?;
            // The task is titled `<id>: <title>`, as sync titles it.
            if title.is_empty() || id.len() + 2 + title.len() > MAX_TITLE_BYTES || title.contains(['\n', '\r']) {
                return Err(Error::invalid(format!(
                    "title: a step title is one line, with `{id}: ` at most {MAX_TITLE_BYTES} bytes"
                )));
            }
            if body.len() > MAX_DOC_BODY_BYTES {
                return Err(Error::invalid(format!(
                    "body: a step body is at most {MAX_DOC_BODY_BYTES} bytes"
                )));
            }
            check_tag_list(&id, &tags)?;
            Ok(Op::AddStep {
                id,
                title,
                body,
                tags,
                after: e.after.clone(),
            })
        }
        PlanEditOp::RemoveStep => {
            check_fields(e, "remove_step", &["id"], &[])?;
            let id = field(&e.id);
            check_step_ids(&id, None)?;
            Ok(Op::RemoveStep { id })
        }
        PlanEditOp::MoveStep => {
            check_fields(e, "move_step", &["id"], &["after"])?;
            let id = field(&e.id);
            check_step_ids(&id, e.after.as_ref())?;
            Ok(Op::MoveStep {
                id,
                after: e.after.clone(),
            })
        }
    }
}

/// What an added step needs from the store, read under the plan's locks: every step id the plan ever had (a removed
/// step keeps its `document_steps` row, so its id is never reused) and the key its task gets.
struct NewStep {
    used: Vec<String>,
    key: String,
    n: i64,
}

/// The index a step placed after the step `after` takes, 0 for none; a step the plan lacks is Invalid.
fn place(plan: &Plan, after: Option<&String>) -> Result<usize, Error> {
    let Some(after) = after else { return Ok(0) };
    match plan.steps.iter().position(|s| s.id == *after) {
        Some(at) => Ok(at + 1),
        None => Err(Error::invalid(format!("edit: the plan has no step {after}"))),
    }
}

/// `plan` with `op` applied; a section or step it names that the plan lacks is Invalid. `new` is the store's part of
/// an added step, read for `Op::AddStep` only.
fn apply(plan: &mut Plan, op: &Op, new: Option<&NewStep>) -> Result<(), Error> {
    let at = |plan: &Plan, id: &str| match plan.steps.iter().position(|s| s.id == id) {
        Some(at) => Ok(at),
        None => Err(Error::invalid(format!("edit: the plan has no step {id}"))),
    };
    match op {
        Op::SetSection { title, body } => {
            let body = trim_blank(&body.replace("\r\n", "\n")).to_string();
            match plan.sections.iter().position(|s| s.title == *title) {
                Some(at) => plan.sections[at].body = body,
                None if plan.sections.len() >= MAX_DOC_SECTIONS => {
                    return Err(Error::invalid(format!(
                        "edit: a plan has at most {MAX_DOC_SECTIONS} sections"
                    )));
                }
                None => plan.sections.push(Section {
                    title: title.clone(),
                    body,
                }),
            }
        }
        Op::RemoveSection { title } => {
            let Some(at) = plan.sections.iter().position(|s| s.title == *title) else {
                return Err(Error::invalid(format!("edit: the plan has no section {title}")));
            };
            plan.sections.remove(at);
        }
        Op::SetTags { id, tags } => {
            let step = at(plan, id)?;
            plan.steps[step].tags = tags.clone();
        }
        Op::AddStep {
            id,
            title,
            body,
            tags,
            after,
        } => {
            let Some(new) = new else {
                return Err(Error::internal("tracker: an added step without its key"));
            };
            if new.used.contains(id) {
                return Err(Error::invalid(format!(
                    "id: step {id} is or was a step of this plan; a step id is never reused"
                )));
            }
            if plan.steps.len() >= MAX_DOC_STEPS {
                return Err(Error::invalid(format!(
                    "edit: a plan has at most {MAX_DOC_STEPS} steps"
                )));
            }
            let to = place(plan, after.as_ref())?;
            let body = trim_blank(&body.replace("\r\n", "\n")).to_string();
            plan.steps.insert(
                to,
                Step {
                    id: id.clone(),
                    key: Some(new.key.clone()),
                    title: title.clone(),
                    tags: tags.clone(),
                    body,
                },
            );
        }
        Op::RemoveStep { id } => {
            let step = at(plan, id)?;
            plan.steps.remove(step);
        }
        Op::MoveStep { id, after } => {
            let step = plan.steps.remove(at(plan, id)?);
            let to = place(plan, after.as_ref())?;
            plan.steps.insert(to, step);
        }
    }
    Ok(())
}

/// The render of `plan`, refused over the cap or when it does not read back with the same sections and the same
/// steps (ids and tags) in the same order, and the step `added` (when set) whole: its title and text as the plan holds
/// them, as `set_fields` refuses a step text that would not read back. With the raw text of each step as the file
/// holds it, which is what `tracker.sync_document` snapshots and stores as a new step's task text.
fn rendered(plan: &Plan, added: Option<&str>) -> Result<(String, Vec<String>), Error> {
    let body = render(plan);
    if body.len() > MAX_DOC_BODY_BYTES {
        return Err(Error::invalid(format!(
            "body: the plan would render over {MAX_DOC_BODY_BYTES} bytes"
        )));
    }
    let steps = |p: &Plan| {
        p.steps
            .iter()
            .map(|s| (s.id.clone(), s.tags.clone()))
            .collect::<Vec<_>>()
    };
    let parsed = parse(&body, None).map_err(|_| Error::invalid(EDIT_UNREADABLE))?;
    if parsed.plan.sections != plan.sections || steps(&parsed.plan) != steps(plan) {
        return Err(Error::invalid(EDIT_UNREADABLE));
    }
    let whole = |p: &Plan| added.and_then(|id| p.steps.iter().find(|s| s.id == id)).cloned();
    if whole(&parsed.plan) != whole(plan) {
        return Err(Error::invalid(EDIT_UNREADABLE));
    }
    let raw = parsed
        .spans
        .steps
        .iter()
        .map(|s| parsed.text[s.start..s.end].to_string())
        .collect();
    Ok((body, raw))
}

/// The `plan_revisions` snapshot of `plan`, in the shape `tracker.sync_document` writes.
fn snapshot(plan: &Plan, raw: &[String]) -> serde_json::Value {
    let sections: Vec<_> = plan
        .sections
        .iter()
        .map(|s| json!({"title": s.title, "body": s.body}))
        .collect();
    let steps: Vec<_> = plan
        .steps
        .iter()
        .zip(raw)
        .map(|(s, text)| json!({"id": s.id, "key": s.key, "title": s.title, "tags": s.tags, "text": text}))
        .collect();
    json!({"title": plan.title, "priority": plan.priority, "area": plan.area, "sections": sections, "steps": steps})
}

impl Projects {
    pub(crate) async fn plan_edit(&self, caller: Principal, edit: EditPlan) -> Result<PlanEdited, Error> {
        let op = check_edit(&edit)?;
        let (row, held) = self.visible(&caller, &edit.project).await?;
        if !row.granted {
            return Err(Error::unavailable(REGISTRATION_PENDING));
        }
        if !holds(&held, WRITE) {
            return Err(Error::forbidden(MAY_NOT_WRITE));
        }
        let on_behalf_of = self
            .effective_member("on_behalf_of", &row.id, &caller, edit.on_behalf_of.clone())
            .await?;
        let on_behalf_of = id_of(&on_behalf_of);
        // Asked before the locks are taken; the render's keys are known only under them.
        let scope = self.read_scope(&caller, &held, &row.id).await?;

        let db = |e: pgpipe::tokio_postgres::Error| internal(pgpipe::Error::Db(e));
        let mut conn = self.pipe.transaction().await.map_err(internal)?;
        let tx = conn.transaction().await.map_err(db)?;
        let users: Vec<&String> = [&caller.id, &on_behalf_of]
            .into_iter()
            .filter(|u| !u.is_empty())
            .collect();
        let lock = tx
            .prepare_typed(
                "SELECT out_status, out_detail FROM tracker.lock_plan($1::uuid, $2, $3::text[]::uuid[])",
                &[Type::TEXT, Type::TEXT, Type::TEXT_ARRAY],
            )
            .await
            .map_err(db)?;
        let locked = tx.query_one(&lock, &[&row.id, &edit.slug, &users]).await.map_err(db)?;
        let (status, detail): (String, Option<String>) = (locked.get(0), locked.get(1));
        let document = match (status.as_str(), detail) {
            ("ok", Some(document)) => document,
            ("purged", Some(user)) => return Err(purged(&user, &caller, &[("on_behalf_of", &on_behalf_of)])),
            ("gone", _) => return Err(Error::not_found(UNKNOWN_PROJECT)),
            ("pending", _) => return Err(Error::unavailable(REGISTRATION_PENDING)),
            ("unknown", _) => return Err(Error::not_found(UNKNOWN_DOCUMENT)),
            ("legacy", _) => return Err(Error::conflict(NOT_STRUCTURED)),
            (other, _) => return Err(Error::internal(format!("tracker: lock_plan answered {other}"))),
        };
        let Some(mut plan) = composed(&tx, &document).await? else {
            return Err(Error::internal("tracker: a locked structured plan has no structure"));
        };
        let stored = plan.clone();
        // Stale is decided before the edit is read against the plan: a section the client saw may be gone.
        if edit.expected_version != stored.version {
            return Err(Error::conflict(format!(
                "expected_version: the document is at version {}",
                stored.version
            )));
        }
        let new = match &op {
            // The project is locked FOR NO KEY UPDATE, so no item takes the next number before the write.
            Op::AddStep { .. } => {
                let read = tx
                    .prepare_typed(
                        "SELECT p.key, p.next_n::bigint + 1, \
                         ARRAY(SELECT ds.step_id FROM tracker.document_steps ds WHERE ds.document_id = $2::uuid) \
                         FROM tracker.projects p WHERE p.id = $1::uuid",
                        &[Type::TEXT, Type::TEXT],
                    )
                    .await
                    .map_err(db)?;
                let r = tx.query_one(&read, &[&row.id, &document]).await.map_err(db)?;
                let n: i64 = r.get(1);
                Some(NewStep {
                    used: r.get(2),
                    key: format!("{}-{n}", r.get::<_, String>(0)),
                    n,
                })
            }
            _ => None,
        };
        apply(&mut plan, &op, new.as_ref())?;
        let changed = plan != stored;
        plan.version = stored.version.saturating_add(1);
        let added = match &op {
            Op::AddStep { id, .. } => Some(id.as_str()),
            _ => None,
        };
        let (body, raw) = if changed {
            let (body, raw) = rendered(&plan, added)?;
            (Some(body), raw)
        } else {
            (None, Vec::new())
        };
        let add = match (&op, &new) {
            (Op::AddStep { id, title, .. }, Some(new)) => {
                let Some(text) = plan.steps.iter().position(|s| s.id == *id).and_then(|at| raw.get(at)) else {
                    return Err(Error::internal("tracker: an added step is not in its render"));
                };
                Some(json!({"id": id, "title": format!("{id}: {title}"), "text": text, "n": new.n}).to_string())
            }
            _ => None,
        };
        let retire = matches!(op, Op::RemoveStep { .. });
        let closed = CLOSED_STATES.to_vec();
        let (keys, ns) = body
            .as_deref()
            .map(|b| mentioned(&mention_text(b), MAX_DOC_MENTIONS))
            .unwrap_or_default();
        let mentions = Mentions { keys, ns, scope };
        let sections: Vec<DocSection> = plan
            .sections
            .iter()
            .map(|s| DocSection {
                title: s.title.clone(),
                body: s.body.clone(),
            })
            .collect();
        let sections =
            serde_json::to_string(&sections).map_err(|e| Error::internal(format!("tracker: sections as json: {e}")))?;
        let steps: Vec<_> = plan.steps.iter().map(|s| json!({"id": s.id, "tags": s.tags})).collect();
        let steps = serde_json::Value::from(steps).to_string();
        let snapshot = snapshot(&plan, &raw).to_string();
        let write = tx
            .prepare_typed(
                "SELECT out_status, out_detail, out_version FROM tracker.edit_plan($1::uuid, $2, $3, $4::jsonb, $5::jsonb, \
                 $6::jsonb, $7::jsonb, $8, $9::text[], $10::uuid, NULLIF($11, '')::uuid, $12, $13::text[], $14::bigint[], $15, \
                 $16::text[]::uuid[])",
                &[
                    Type::TEXT,
                    Type::INT8,
                    Type::TEXT,
                    Type::TEXT,
                    Type::TEXT,
                    Type::TEXT,
                    Type::TEXT,
                    Type::BOOL,
                    Type::TEXT_ARRAY,
                    Type::TEXT,
                    Type::TEXT,
                    Type::TEXT,
                    Type::TEXT_ARRAY,
                    Type::INT8_ARRAY,
                    Type::BOOL,
                    Type::TEXT_ARRAY,
                ],
            )
            .await
            .map_err(db)?;
        let written = tx
            .query_one(
                &write,
                &[
                    &document,
                    &edit.expected_version,
                    &body,
                    &sections,
                    &steps,
                    &snapshot,
                    &add,
                    &retire,
                    &closed,
                    &caller.id,
                    &on_behalf_of,
                    &edit.model,
                    &mentions.keys,
                    &mentions.ns,
                    &mentions.scope.all,
                    &mentions.scope.readable,
                ],
            )
            .await
            .map_err(db)?;
        let (status, detail, version): (String, Option<String>, i64) = (written.get(0), written.get(1), written.get(2));
        match status.as_str() {
            "ok" => {}
            "stale" => {
                return Err(Error::conflict(format!(
                    "expected_version: the document is at version {version}"
                )))
            }
            // Only an added step checks the vocabulary: the type task and the plan's priority and area.
            other => match refusal(other) {
                Some(Refusal::Type) => return Err(Error::invalid(TASK_TYPE_ARCHIVED)),
                Some(what) => return Err(refused(what, &detail.unwrap_or_default())),
                None => return Err(Error::internal(format!("tracker: edit_plan answered {other}"))),
            },
        }
        tx.commit().await.map_err(db)?;
        tracing::info!(project = %row.id, by = %caller.id, slug = %edit.slug, version, changed, "tracker: plan edited");
        Ok(PlanEdited { version })
    }
}

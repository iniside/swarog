//! Conformance probes for tracker read, document, decision, and commit ops (split from `conformance.rs`).

use trackerapi::{Items as _, User as _};

use crate::decisions::{DocumentDecision, RecordDecision};
use crate::document_status::SetDocumentStatus;
use crate::documents::SyncDocument;
use crate::item_writes::SetState;

use super::{filler, invalid, set_state_rejected, NO_ITEM, NO_PROJECT};

/// `Items::commits` of `NO_PROJECT` with the `model`, `agent_type`, `kind` and `cursor` given; every
/// other filter is empty. Past its guards the op answers NotFound for the project.
fn commits_rejected(model: String, agent_type: String, kind: String, cursor: String) -> bool {
    commits_plan_rejected(model, agent_type, kind, String::new(), cursor)
}

fn commits_plan_rejected(model: String, agent_type: String, kind: String, plan: String, cursor: String) -> bool {
    invalid(|svc, id| async move {
        svc.commits(
            id,
            NO_PROJECT.into(),
            String::new(),
            model,
            agent_type,
            kind,
            String::new(),
            String::new(),
            String::new(),
            plan,
            cursor,
            0,
        )
        .await
    })
}

/// `trackerapi::MAX_SLUG_BYTES` on `plan`, through `Items::commits`.
#[doc(hidden)]
pub fn conformance_commits_plan_rejected(len: usize) -> bool {
    commits_plan_rejected(String::new(), String::new(), String::new(), filler(len), String::new())
}

/// `trackerapi::MAX_SLUG_BYTES`, through `Items::get_document`.
#[doc(hidden)]
pub fn conformance_get_document_slug_rejected(len: usize) -> bool {
    invalid(|svc, id| async move { svc.get_document(id, NO_PROJECT.into(), filler(len)).await })
}

/// `Items::list_documents` of `NO_PROJECT` with the `doc_type`, `query` and `cursor` given.
fn list_documents_rejected(doc_type: String, query: String, cursor: String) -> bool {
    invalid(|svc, id| async move {
        svc.list_documents(id, NO_PROJECT.into(), doc_type, query, cursor, 0)
            .await
    })
}

/// `trackerapi::MAX_DOC_TYPE_BYTES`, through `Items::list_documents`.
#[doc(hidden)]
pub fn conformance_list_documents_doc_type_rejected(len: usize) -> bool {
    list_documents_rejected(filler(len), String::new(), String::new())
}

/// `trackerapi::MAX_QUERY_BYTES`, through `Items::list_documents` (one word).
#[doc(hidden)]
pub fn conformance_list_documents_query_rejected(len: usize) -> bool {
    list_documents_rejected(String::new(), filler(len), String::new())
}

/// `trackerapi::MAX_CURSOR_BYTES`, through `Items::list_documents`: only the cap is checked before the
/// project is read.
#[doc(hidden)]
pub fn conformance_list_documents_cursor_rejected(len: usize) -> bool {
    list_documents_rejected(String::new(), String::new(), filler(len))
}

/// `Items::document_revisions` of `NO_PROJECT` with the `slug` and `cursor` given.
fn document_revisions_rejected(slug: String, cursor: String) -> bool {
    invalid(|svc, id| async move { svc.document_revisions(id, NO_PROJECT.into(), slug, cursor, 0).await })
}

/// `trackerapi::MAX_SLUG_BYTES`, through `Items::document_revisions`.
#[doc(hidden)]
pub fn conformance_document_revisions_slug_rejected(len: usize) -> bool {
    document_revisions_rejected(filler(len), String::new())
}

/// `trackerapi::MAX_CURSOR_BYTES`, through `Items::document_revisions`: only the cap is checked before the
/// project is read.
#[doc(hidden)]
pub fn conformance_document_revisions_cursor_rejected(len: usize) -> bool {
    document_revisions_rejected("a-plan".into(), filler(len))
}

/// `trackerapi::MAX_MODEL_BYTES`, through `Items::commits`.
#[doc(hidden)]
pub fn conformance_commits_model_rejected(len: usize) -> bool {
    commits_rejected(filler(len), String::new(), String::new(), String::new())
}

/// `trackerapi::MAX_TRAILER_VALUE_BYTES` on `agent_type`, through `Items::commits`.
#[doc(hidden)]
pub fn conformance_commits_agent_type_rejected(len: usize) -> bool {
    commits_rejected(String::new(), filler(len), String::new(), String::new())
}

/// `trackerapi::MAX_TRAILER_VALUE_BYTES` on `kind`, through `Items::commits`.
#[doc(hidden)]
pub fn conformance_commits_kind_rejected(len: usize) -> bool {
    commits_rejected(String::new(), String::new(), filler(len), String::new())
}

/// `trackerapi::MAX_CURSOR_BYTES`, through `Items::commits`: only the cap is checked before the
/// project is read, so an at-cap filler reaches the project read and answers NotFound.
#[doc(hidden)]
pub fn conformance_commits_cursor_rejected(len: usize) -> bool {
    commits_rejected(String::new(), String::new(), String::new(), filler(len))
}

/// `Items::sync_document` in `NO_PROJECT` with one field set by `set`; every other field passes its check. The type is
/// `research`, which is no plan, so no render is compared and a cap is the only check a field meets before any I/O.
fn sync_document_rejected(set: impl FnOnce(&mut SyncDocument)) -> bool {
    let mut d = SyncDocument {
        project: NO_PROJECT.into(),
        slug: "a-plan".into(),
        doc_type: "research".into(),
        title: "title".into(),
        body: String::new(),
        steps: Vec::new(),
        expected_version: 0,
        on_behalf_of: String::new(),
        model: String::new(),
        priority: String::new(),
        area: String::new(),
        sections: Vec::new(),
    };
    set(&mut d);
    invalid(|svc, id| async move {
        let SyncDocument {
            project,
            slug,
            doc_type,
            title,
            body,
            steps,
            expected_version,
            on_behalf_of,
            model,
            priority,
            area,
            sections,
        } = d;
        svc.sync_document(
            id,
            project,
            slug,
            doc_type,
            String::new(),
            title,
            body,
            steps,
            expected_version,
            on_behalf_of,
            model,
            priority,
            area,
            sections,
        )
        .await
    })
}

/// `trackerapi::MAX_SLUG_BYTES`, through `Items::sync_document`.
#[doc(hidden)]
pub fn conformance_sync_document_slug_rejected(len: usize) -> bool {
    sync_document_rejected(|d| d.slug = filler(len))
}

/// `trackerapi::MAX_TITLE_BYTES`, through `Items::sync_document`.
#[doc(hidden)]
pub fn conformance_sync_document_title_rejected(len: usize) -> bool {
    sync_document_rejected(|d| d.title = filler(len))
}

/// `trackerapi::MAX_DOC_BODY_BYTES`, through `Items::sync_document` with no steps.
#[doc(hidden)]
pub fn conformance_sync_document_body_rejected(len: usize) -> bool {
    sync_document_rejected(|d| d.body = filler(len))
}

/// `trackerapi::MAX_MODEL_BYTES`, through `Items::sync_document`.
#[doc(hidden)]
pub fn conformance_sync_document_model_rejected(len: usize) -> bool {
    sync_document_rejected(|d| d.model = filler(len))
}

/// `trackerapi::MAX_HANDLE_BYTES`, through `Items::sync_document`'s `on_behalf_of`.
#[doc(hidden)]
pub fn conformance_sync_document_on_behalf_of_rejected(len: usize) -> bool {
    sync_document_rejected(|d| d.on_behalf_of = filler(len))
}

/// `trackerapi::MAX_TITLE_BYTES` less the `1: ` prefix, through `Items::sync_document` with one step `1`, an
/// empty text at the start of the body.
#[doc(hidden)]
pub fn conformance_sync_document_step_title_rejected(len: usize) -> bool {
    sync_document_rejected(|d| {
        d.steps = vec![trackerapi::DocStep {
            id: "1".into(),
            title: filler(len),
            ..Default::default()
        }]
    })
}

/// `trackerapi::MAX_TAG_BYTES`, through `Items::sync_document` with one step `1` tagged once.
#[doc(hidden)]
pub fn conformance_sync_document_step_tag_rejected(len: usize) -> bool {
    sync_document_rejected(|d| {
        d.steps = vec![trackerapi::DocStep {
            id: "1".into(),
            title: "t".into(),
            tags: vec![filler(len)],
            ..Default::default()
        }]
    })
}

/// `trackerapi::MAX_TITLE_BYTES`, through `Items::sync_document`'s one section title.
#[doc(hidden)]
pub fn conformance_sync_document_section_title_rejected(len: usize) -> bool {
    sync_document_rejected(|d| {
        d.sections = vec![trackerapi::DocSection {
            title: filler(len),
            body: String::new(),
        }]
    })
}

/// `trackerapi::MAX_DOC_BODY_BYTES`, through `Items::sync_document`'s one section body.
#[doc(hidden)]
pub fn conformance_sync_document_section_body_rejected(len: usize) -> bool {
    sync_document_rejected(|d| {
        d.sections = vec![trackerapi::DocSection {
            title: "Context".into(),
            body: filler(len),
        }]
    })
}

/// `trackerapi::MAX_DOC_STEPS`, through `Items::sync_document` with `len` steps `1`, `2`…, each an empty text at the
/// start of the body.
#[doc(hidden)]
pub fn conformance_sync_document_steps_rejected(len: usize) -> bool {
    sync_document_rejected(|d| {
        d.steps = (1..=len)
            .map(|n| trackerapi::DocStep {
                id: n.to_string(),
                title: "t".into(),
                ..Default::default()
            })
            .collect()
    })
}

/// The arguments of `User::edit_plan` that a probe sets one of; the rest pass their checks.
struct PlanEditProbe {
    slug: String,
    edit: trackerapi::PlanEdit,
    on_behalf_of: String,
    model: String,
}

/// `User::edit_plan` in `NO_PROJECT` with one field set by `set`: a `Section` edit of the section `Context` unless
/// `set` changes it. A cap is the only check a field meets before any I/O.
fn edit_plan_rejected(set: impl FnOnce(&mut PlanEditProbe)) -> bool {
    let mut p = PlanEditProbe {
        slug: "a-plan".into(),
        edit: trackerapi::PlanEdit {
            op: trackerapi::PlanEditOp::Section,
            title: Some("Context".into()),
            body: Some(String::new()),
            ..Default::default()
        },
        on_behalf_of: String::new(),
        model: String::new(),
    };
    set(&mut p);
    invalid(|svc, id| async move {
        let PlanEditProbe {
            slug,
            edit,
            on_behalf_of,
            model,
        } = p;
        svc.edit_plan(id, NO_PROJECT.into(), slug, 0, edit, on_behalf_of, model)
            .await
    })
}

/// `trackerapi::MAX_SLUG_BYTES`, through `User::edit_plan`.
#[doc(hidden)]
pub fn conformance_edit_plan_slug_rejected(len: usize) -> bool {
    edit_plan_rejected(|p| p.slug = filler(len))
}

/// `trackerapi::MAX_MODEL_BYTES`, through `User::edit_plan`.
#[doc(hidden)]
pub fn conformance_edit_plan_model_rejected(len: usize) -> bool {
    edit_plan_rejected(|p| p.model = filler(len))
}

/// `trackerapi::MAX_HANDLE_BYTES`, through `User::edit_plan`'s `on_behalf_of`.
#[doc(hidden)]
pub fn conformance_edit_plan_on_behalf_of_rejected(len: usize) -> bool {
    edit_plan_rejected(|p| p.on_behalf_of = filler(len))
}

/// `trackerapi::MAX_TITLE_BYTES`, through `User::edit_plan`'s section title.
#[doc(hidden)]
pub fn conformance_edit_plan_section_title_rejected(len: usize) -> bool {
    edit_plan_rejected(|p| p.edit.title = Some(filler(len)))
}

/// `trackerapi::MAX_DOC_BODY_BYTES`, through `User::edit_plan`'s section body.
#[doc(hidden)]
pub fn conformance_edit_plan_section_body_rejected(len: usize) -> bool {
    edit_plan_rejected(|p| p.edit.body = Some(filler(len)))
}

/// `trackerapi::MAX_DOC_BODY_BYTES`, through `User::edit_plan` adding the step `1`.
#[doc(hidden)]
pub fn conformance_edit_plan_step_body_rejected(len: usize) -> bool {
    edit_plan_rejected(|p| {
        p.edit = trackerapi::PlanEdit {
            op: trackerapi::PlanEditOp::AddStep,
            id: Some("1".into()),
            title: Some("t".into()),
            body: Some(filler(len)),
            tags: Some(vec!["t".into()]),
            after: None,
        }
    })
}

/// `trackerapi::MAX_TITLE_BYTES`, through `User::edit_plan` adding the step `1`: the task title `1: <title>` is `len` bytes.
#[doc(hidden)]
pub fn conformance_edit_plan_step_title_rejected(len: usize) -> bool {
    edit_plan_rejected(|p| {
        p.edit = trackerapi::PlanEdit {
            op: trackerapi::PlanEditOp::AddStep,
            id: Some("1".into()),
            title: Some(filler(len.saturating_sub(3))),
            body: Some(String::new()),
            tags: Some(vec!["t".into()]),
            after: None,
        }
    })
}

/// `trackerapi::MAX_TAG_BYTES`, through `User::edit_plan` replacing the tags of the step `1` with one tag.
#[doc(hidden)]
pub fn conformance_edit_plan_tag_rejected(len: usize) -> bool {
    edit_plan_rejected(|p| {
        p.edit = trackerapi::PlanEdit {
            op: trackerapi::PlanEditOp::Tags,
            id: Some("1".into()),
            tags: Some(vec![filler(len)]),
            ..Default::default()
        }
    })
}

/// `Items::document_decision` on `NO_PROJECT` with one field set by `set`; every other field passes its cap.
fn document_decision_rejected(set: impl FnOnce(&mut DocumentDecision)) -> bool {
    let mut write = DocumentDecision {
        project: NO_PROJECT.into(),
        slug: "a-plan".into(),
        decided_by: String::new(),
        what: "what".into(),
        quote: String::new(),
        on_behalf_of: String::new(),
        model: String::new(),
    };
    set(&mut write);
    invalid(|svc, id| async move {
        let DocumentDecision {
            project,
            slug,
            decided_by,
            what,
            quote,
            on_behalf_of,
            model,
        } = write;
        svc.document_decision(id, project, slug, decided_by, what, quote, on_behalf_of, model)
            .await
    })
}

/// `trackerapi::MAX_DECISION_BYTES` on `what`, through `Items::document_decision`.
#[doc(hidden)]
pub fn conformance_document_decision_what_rejected(len: usize) -> bool {
    document_decision_rejected(|write| write.what = filler(len))
}

/// `trackerapi::MAX_DECISION_BYTES` on `quote`, through `Items::document_decision`.
#[doc(hidden)]
pub fn conformance_document_decision_quote_rejected(len: usize) -> bool {
    document_decision_rejected(|write| write.quote = filler(len))
}

/// `trackerapi::MAX_HANDLE_BYTES` on `decided_by`, through `Items::document_decision`.
#[doc(hidden)]
pub fn conformance_document_decision_decided_by_rejected(len: usize) -> bool {
    document_decision_rejected(|write| write.decided_by = filler(len))
}

/// `trackerapi::MAX_HANDLE_BYTES` on `on_behalf_of`, through `Items::document_decision`.
#[doc(hidden)]
pub fn conformance_document_decision_on_behalf_of_rejected(len: usize) -> bool {
    document_decision_rejected(|write| write.on_behalf_of = filler(len))
}

/// `trackerapi::MAX_MODEL_BYTES` on `model`, through `Items::document_decision`.
#[doc(hidden)]
pub fn conformance_document_decision_model_rejected(len: usize) -> bool {
    document_decision_rejected(|write| write.model = filler(len))
}

/// `trackerapi::MAX_SLUG_BYTES` on `slug`, through `Items::document_decision`.
#[doc(hidden)]
pub fn conformance_document_decision_slug_rejected(len: usize) -> bool {
    document_decision_rejected(|write| write.slug = filler(len))
}

/// `Items::set_document_status` on `NO_PROJECT` with one field set by `set`; every other field passes its check.
fn set_document_status_rejected(set: impl FnOnce(&mut SetDocumentStatus)) -> bool {
    let mut write = SetDocumentStatus {
        project: NO_PROJECT.into(),
        slug: "a-plan".into(),
        from_status: "draft".into(),
        status: "done".into(),
        on_behalf_of: String::new(),
        model: String::new(),
    };
    set(&mut write);
    invalid(|svc, id| async move {
        let SetDocumentStatus {
            project,
            slug,
            from_status,
            status,
            on_behalf_of,
            model,
        } = write;
        svc.set_document_status(id, project, slug, from_status, status, on_behalf_of, model)
            .await
    })
}

/// `trackerapi::MAX_SLUG_BYTES` on `slug`, through `Items::set_document_status`.
#[doc(hidden)]
pub fn conformance_set_document_status_slug_rejected(len: usize) -> bool {
    set_document_status_rejected(|write| write.slug = filler(len))
}

/// `trackerapi::MAX_HANDLE_BYTES` on `on_behalf_of`, through `Items::set_document_status`.
#[doc(hidden)]
pub fn conformance_set_document_status_on_behalf_of_rejected(len: usize) -> bool {
    set_document_status_rejected(|write| write.on_behalf_of = filler(len))
}

/// `trackerapi::MAX_MODEL_BYTES` on `model`, through `Items::set_document_status`.
#[doc(hidden)]
pub fn conformance_set_document_status_model_rejected(len: usize) -> bool {
    set_document_status_rejected(|write| write.model = filler(len))
}

/// `Items::record_decision` on `NO_ITEM` with one field set by `set`; every other field passes its cap.
fn record_decision_rejected(set: impl FnOnce(&mut RecordDecision)) -> bool {
    let mut write = RecordDecision {
        key: NO_ITEM.into(),
        decided_by: String::new(),
        what: "what".into(),
        quote: String::new(),
        on_behalf_of: String::new(),
        model: String::new(),
    };
    set(&mut write);
    invalid(|svc, id| async move {
        let RecordDecision {
            key,
            decided_by,
            what,
            quote,
            on_behalf_of,
            model,
        } = write;
        svc.record_decision(id, key, decided_by, what, quote, on_behalf_of, model)
            .await
    })
}

/// `trackerapi::MAX_DECISION_BYTES` on `what`, through `Items::record_decision`.
#[doc(hidden)]
pub fn conformance_record_decision_what_rejected(len: usize) -> bool {
    record_decision_rejected(|write| write.what = filler(len))
}

/// `trackerapi::MAX_DECISION_BYTES` on `quote`, through `Items::record_decision`.
#[doc(hidden)]
pub fn conformance_record_decision_quote_rejected(len: usize) -> bool {
    record_decision_rejected(|write| write.quote = filler(len))
}

/// `trackerapi::MAX_HANDLE_BYTES` on `decided_by`, through `Items::record_decision`.
#[doc(hidden)]
pub fn conformance_record_decision_decided_by_rejected(len: usize) -> bool {
    record_decision_rejected(|write| write.decided_by = filler(len))
}

/// `trackerapi::MAX_HANDLE_BYTES` on `on_behalf_of`, through `Items::record_decision`.
#[doc(hidden)]
pub fn conformance_record_decision_on_behalf_of_rejected(len: usize) -> bool {
    record_decision_rejected(|write| write.on_behalf_of = filler(len))
}

/// `trackerapi::MAX_MODEL_BYTES`, through `Items::record_decision`.
#[doc(hidden)]
pub fn conformance_record_decision_model_rejected(len: usize) -> bool {
    record_decision_rejected(|write| write.model = filler(len))
}

/// `Items::set_state` to open on `NO_ITEM` with a decision and one field set by `set`: whether the
/// item is leaving needs-decision is known only after the read, so every cap passes the guard.
fn set_state_decision_rejected(set: impl FnOnce(&mut SetState)) -> bool {
    set_state_rejected(|write| {
        write.state = trackerapi::STATE_OPEN.into();
        write.subject = String::new();
        write.what = "what".into();
        set(write);
    })
}

/// `trackerapi::MAX_DECISION_BYTES` on `what`, through `Items::set_state`.
#[doc(hidden)]
pub fn conformance_set_state_what_rejected(len: usize) -> bool {
    set_state_decision_rejected(|write| write.what = filler(len))
}

/// `trackerapi::MAX_DECISION_BYTES` on `quote`, through `Items::set_state`.
#[doc(hidden)]
pub fn conformance_set_state_quote_rejected(len: usize) -> bool {
    set_state_decision_rejected(|write| write.quote = filler(len))
}

/// `trackerapi::MAX_HANDLE_BYTES` on `decided_by`, through `Items::set_state`.
#[doc(hidden)]
pub fn conformance_set_state_decided_by_rejected(len: usize) -> bool {
    set_state_decision_rejected(|write| write.decided_by = filler(len))
}

/// `trackerapi::MAX_QUERY_BYTES`, through `Items::decisions`: a word is no decisions token, so the
/// query is one item key padded with spaces.
#[doc(hidden)]
pub fn conformance_decisions_query_rejected(len: usize) -> bool {
    let query = format!("{:<len$}", "item:AB-1");
    invalid(|svc, id| async move { svc.decisions(id, NO_PROJECT.into(), query, String::new(), 0).await })
}

/// `trackerapi::MAX_CURSOR_BYTES`, through `Items::decisions`: only the cap is checked before the
/// project is read, so an at-cap filler reaches `visible` and answers NotFound.
#[doc(hidden)]
pub fn conformance_decisions_cursor_rejected(len: usize) -> bool {
    invalid(|svc, id| async move {
        svc.decisions(id, NO_PROJECT.into(), String::new(), filler(len), 0)
            .await
    })
}

/// `ID_HEX_BYTES`, through `User::project_by_repository` (the filler is lowercase hex): at the one
/// admitted length it passes the format check and fails on the dead pool, at any other length Invalid.
#[doc(hidden)]
pub fn conformance_project_by_repository_repository_rejected(len: usize) -> bool {
    invalid(|svc, id| async move { svc.project_by_repository(id, filler(len)).await })
}

/// `trackerapi::MAX_CURSOR_BYTES`, through `Items::item_history`: only the cap is checked before the
/// item is read, so an at-cap filler reaches `readable_item_to` and answers NotFound.
#[doc(hidden)]
pub fn conformance_item_history_cursor_rejected(len: usize) -> bool {
    invalid(|svc, id| async move { svc.item_history(id, NO_ITEM.into(), filler(len), 0).await })
}

/// `trackerapi::MAX_CURSOR_BYTES`, through `Items::item_comments`: only the cap is checked before the
/// item is read, so an at-cap filler reaches `readable_item_to` and answers NotFound.
#[doc(hidden)]
pub fn conformance_item_comments_cursor_rejected(len: usize) -> bool {
    invalid(|svc, id| async move { svc.item_comments(id, NO_ITEM.into(), filler(len), 0).await })
}

/// `trackerapi::MAX_CURSOR_BYTES`, through `Items::item_links`: only the cap is checked before the
/// item is read, so an at-cap filler reaches `readable_item_to` and answers NotFound.
#[doc(hidden)]
pub fn conformance_item_links_cursor_rejected(len: usize) -> bool {
    invalid(|svc, id| async move { svc.item_links(id, NO_ITEM.into(), filler(len), 0).await })
}

/// `ID_HEX_BYTES`, through `User::public_project_by_repository` (the filler is lowercase hex): at
/// the one admitted length it passes the format check and fails on the dead pool, at any other
/// length Invalid.
#[doc(hidden)]
pub fn conformance_public_project_by_repository_repository_rejected(len: usize) -> bool {
    invalid(|svc, _| async move { svc.public_project_by_repository(filler(len)).await })
}

/// `trackerapi::MAX_QUERY_BYTES`, through `Items::public_decisions`.
#[doc(hidden)]
pub fn conformance_public_decisions_query_rejected(len: usize) -> bool {
    let query = format!("{:<len$}", "item:AB-1");
    invalid(|svc, _| async move { svc.public_decisions(NO_PROJECT.into(), query, String::new(), 0).await })
}

/// `trackerapi::MAX_CURSOR_BYTES`, through `Items::public_decisions`.
#[doc(hidden)]
pub fn conformance_public_decisions_cursor_rejected(len: usize) -> bool {
    invalid(|svc, _| async move {
        svc.public_decisions(NO_PROJECT.into(), String::new(), filler(len), 0)
            .await
    })
}

fn public_commits_rejected(model: String, agent_type: String, kind: String, plan: String, cursor: String) -> bool {
    invalid(|svc, _| async move {
        svc.public_commits(
            NO_PROJECT.into(),
            String::new(),
            model,
            agent_type,
            kind,
            String::new(),
            String::new(),
            String::new(),
            plan,
            cursor,
            0,
        )
        .await
    })
}

/// `trackerapi::MAX_MODEL_BYTES`, through `Items::public_commits`.
#[doc(hidden)]
pub fn conformance_public_commits_model_rejected(len: usize) -> bool {
    public_commits_rejected(filler(len), String::new(), String::new(), String::new(), String::new())
}

/// `trackerapi::MAX_TRAILER_VALUE_BYTES` on `agent_type`, through `Items::public_commits`.
#[doc(hidden)]
pub fn conformance_public_commits_agent_type_rejected(len: usize) -> bool {
    public_commits_rejected(String::new(), filler(len), String::new(), String::new(), String::new())
}

/// `trackerapi::MAX_TRAILER_VALUE_BYTES` on `kind`, through `Items::public_commits`.
#[doc(hidden)]
pub fn conformance_public_commits_kind_rejected(len: usize) -> bool {
    public_commits_rejected(String::new(), String::new(), filler(len), String::new(), String::new())
}

/// `trackerapi::MAX_SLUG_BYTES` on `plan`, through `Items::public_commits`.
#[doc(hidden)]
pub fn conformance_public_commits_plan_rejected(len: usize) -> bool {
    public_commits_rejected(String::new(), String::new(), String::new(), filler(len), String::new())
}

/// `trackerapi::MAX_CURSOR_BYTES`, through `Items::public_commits`.
#[doc(hidden)]
pub fn conformance_public_commits_cursor_rejected(len: usize) -> bool {
    public_commits_rejected(String::new(), String::new(), String::new(), String::new(), filler(len))
}

/// `trackerapi::MAX_CURSOR_BYTES`, through `Items::public_item_history`.
#[doc(hidden)]
pub fn conformance_public_item_history_cursor_rejected(len: usize) -> bool {
    invalid(|svc, _| async move { svc.public_item_history(NO_ITEM.into(), filler(len), 0).await })
}

/// `trackerapi::MAX_CURSOR_BYTES`, through `Items::public_item_comments`.
#[doc(hidden)]
pub fn conformance_public_item_comments_cursor_rejected(len: usize) -> bool {
    invalid(|svc, _| async move { svc.public_item_comments(NO_ITEM.into(), filler(len), 0).await })
}

/// `trackerapi::MAX_CURSOR_BYTES`, through `Items::public_item_links`.
#[doc(hidden)]
pub fn conformance_public_item_links_cursor_rejected(len: usize) -> bool {
    invalid(|svc, _| async move { svc.public_item_links(NO_ITEM.into(), filler(len), 0).await })
}

/// `trackerapi::MAX_REF_BYTES` on `to`, through `Items::items_linked_to` with `to_kind` `lore-review`.
#[doc(hidden)]
pub fn conformance_items_linked_to_to_rejected(len: usize) -> bool {
    invalid(|svc, id| async move {
        svc.items_linked_to(id, NO_PROJECT.into(), "lore-review".into(), filler(len))
            .await
    })
}

/// `trackerapi::MAX_REF_BYTES` on `to`, through `Items::public_items_linked_to` with `to_kind` `lore-review`.
#[doc(hidden)]
pub fn conformance_public_items_linked_to_to_rejected(len: usize) -> bool {
    invalid(|svc, _| async move {
        svc.public_items_linked_to(NO_PROJECT.into(), "lore-review".into(), filler(len))
            .await
    })
}

/// `trackerapi::MAX_SLUG_BYTES`, through `Items::public_document`.
#[doc(hidden)]
pub fn conformance_public_document_slug_rejected(len: usize) -> bool {
    invalid(|svc, _| async move { svc.public_document(NO_PROJECT.into(), filler(len)).await })
}

fn public_documents_rejected(doc_type: String, query: String, cursor: String) -> bool {
    invalid(|svc, _| async move {
        svc.public_documents(NO_PROJECT.into(), doc_type, query, cursor, 0)
            .await
    })
}

/// `trackerapi::MAX_DOC_TYPE_BYTES`, through `Items::public_documents`.
#[doc(hidden)]
pub fn conformance_public_documents_doc_type_rejected(len: usize) -> bool {
    public_documents_rejected(filler(len), String::new(), String::new())
}

/// `trackerapi::MAX_QUERY_BYTES`, through `Items::public_documents`.
#[doc(hidden)]
pub fn conformance_public_documents_query_rejected(len: usize) -> bool {
    public_documents_rejected(String::new(), filler(len), String::new())
}

/// `trackerapi::MAX_CURSOR_BYTES`, through `Items::public_documents`.
#[doc(hidden)]
pub fn conformance_public_documents_cursor_rejected(len: usize) -> bool {
    public_documents_rejected(String::new(), String::new(), filler(len))
}

fn public_document_revisions_rejected(slug: String, cursor: String) -> bool {
    invalid(|svc, _| async move { svc.public_document_revisions(NO_PROJECT.into(), slug, cursor, 0).await })
}

/// `trackerapi::MAX_SLUG_BYTES`, through `Items::public_document_revisions`.
#[doc(hidden)]
pub fn conformance_public_document_revisions_slug_rejected(len: usize) -> bool {
    public_document_revisions_rejected(filler(len), String::new())
}

/// `trackerapi::MAX_CURSOR_BYTES`, through `Items::public_document_revisions`.
#[doc(hidden)]
pub fn conformance_public_document_revisions_cursor_rejected(len: usize) -> bool {
    public_document_revisions_rejected("a-plan".into(), filler(len))
}

/// `trackerapi::MAX_AREA_PATH_BYTES` on one pattern, through `User::set_area_paths`.
#[doc(hidden)]
pub fn conformance_set_area_paths_pattern_rejected(len: usize) -> bool {
    invalid(|svc, id| async move {
        svc.set_area_paths(id, NO_PROJECT.into(), NO_PROJECT.into(), vec![filler(len)])
            .await
    })
}

/// `trackerapi::MAX_AREA_PATHS` distinct patterns, through `User::set_area_paths`.
#[doc(hidden)]
pub fn conformance_set_area_paths_pattern_count_rejected(len: usize) -> bool {
    let patterns = (0..len).map(|i| format!("p{i}")).collect();
    invalid(|svc, id| async move {
        svc.set_area_paths(id, NO_PROJECT.into(), NO_PROJECT.into(), patterns)
            .await
    })
}

/// `User::record_step_event` on `NO_ITEM` with a valid command and exit code and the given values; past its guards
/// the op answers NotFound for the item.
fn step_event_rejected(
    state: String,
    detail: serde_json::Value,
    extensions: Vec<trackerapi::StepExtension>,
    model: String,
    on_behalf_of: String,
) -> bool {
    invalid(|svc, id| async move {
        svc.record_step_event(
            id,
            NO_ITEM.into(),
            "start".into(),
            0,
            state,
            detail,
            extensions,
            model,
            on_behalf_of,
        )
        .await
    })
}

fn step_extension(value: String, why: String) -> Vec<trackerapi::StepExtension> {
    vec![trackerapi::StepExtension {
        kind: "path".into(),
        value,
        why,
    }]
}

/// `trackerapi::MAX_STEP_STATE_BYTES`, through `User::record_step_event`.
#[doc(hidden)]
pub fn conformance_record_step_event_state_rejected(len: usize) -> bool {
    step_event_rejected(
        filler(len),
        serde_json::json!({}),
        Vec::new(),
        String::new(),
        String::new(),
    )
}

/// `trackerapi::MAX_STEP_DETAIL_BYTES` of compact JSON (an object holding one string), through `User::record_step_event`.
#[doc(hidden)]
pub fn conformance_record_step_event_detail_rejected(len: usize) -> bool {
    let detail = serde_json::json!({ "x": filler(len.saturating_sub(8)) });
    step_event_rejected(String::new(), detail, Vec::new(), String::new(), String::new())
}

/// `trackerapi::MAX_STEP_EXTENSIONS`, through `User::record_step_event`.
#[doc(hidden)]
pub fn conformance_record_step_event_extensions_rejected(len: usize) -> bool {
    let extensions = (0..len).flat_map(|_| step_extension("a".into(), "w".into())).collect();
    step_event_rejected(
        String::new(),
        serde_json::json!({}),
        extensions,
        String::new(),
        String::new(),
    )
}

/// `trackerapi::MAX_STEP_VALUE_BYTES` on one extension's value, through `User::record_step_event`.
#[doc(hidden)]
pub fn conformance_record_step_event_extension_value_rejected(len: usize) -> bool {
    step_event_rejected(
        String::new(),
        serde_json::json!({}),
        step_extension(filler(len), "w".into()),
        String::new(),
        String::new(),
    )
}

/// `trackerapi::MAX_STEP_WHY_BYTES` on one extension's why, through `User::record_step_event`.
#[doc(hidden)]
pub fn conformance_record_step_event_extension_why_rejected(len: usize) -> bool {
    step_event_rejected(
        String::new(),
        serde_json::json!({}),
        step_extension("a".into(), filler(len)),
        String::new(),
        String::new(),
    )
}

/// `trackerapi::MAX_MODEL_BYTES`, through `User::record_step_event`.
#[doc(hidden)]
pub fn conformance_record_step_event_model_rejected(len: usize) -> bool {
    step_event_rejected(
        String::new(),
        serde_json::json!({}),
        Vec::new(),
        filler(len),
        String::new(),
    )
}

/// `trackerapi::MAX_HANDLE_BYTES` on `on_behalf_of`, through `User::record_step_event`.
#[doc(hidden)]
pub fn conformance_record_step_event_on_behalf_of_rejected(len: usize) -> bool {
    step_event_rejected(
        String::new(),
        serde_json::json!({}),
        Vec::new(),
        String::new(),
        filler(len),
    )
}

/// `trackerapi::MAX_CURSOR_BYTES`, through `User::step_events`: only the cap is checked before the item is read,
/// so an at-cap filler reaches `readable_item` and answers NotFound.
#[doc(hidden)]
pub fn conformance_step_events_cursor_rejected(len: usize) -> bool {
    invalid(|svc, id| async move { svc.step_events(id, NO_ITEM.into(), filler(len), 0).await })
}

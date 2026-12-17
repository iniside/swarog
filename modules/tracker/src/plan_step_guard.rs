//! The `set_fields` guard for the task of a step of a structured plan. The plan renders from its prose and its step
//! tasks, so a text or title written to a task is checked by the one rule of the plan format: the composed plan with
//! the edit must render within `MAX_DOC_BODY_BYTES` and parse (`planmarkdown::parse`) back into the same plan, the same
//! sections and steps in the same order and the edited step with the title and text that were written. A text that would
//! split a step (a heading, an open code fence, a second `#` title, a newline in the title) fails that. A write that is
//! checked takes the locks in the system order (the users, the project `FOR KEY SHARE`, the document `FOR UPDATE`, then
//! the item that `tracker.set_item_fields` locks) in one transaction with the check, so two edits cannot pass the cap
//! together and a `sync_document` (the same order) cannot deadlock with them. The task of an ordinary item or of a
//! legacy plan is not checked.

use opsapi::Error;
use pgpipe::tokio_postgres::types::Type;
use planmarkdown::{parse, render, trim_blank};
use trackerapi::MAX_DOC_BODY_BYTES;

use crate::document_reads::{composed_with, StepEdit};
use crate::item_store::{self, FieldsWrite, Written};
use crate::service::{internal, Projects};

const SPLITS: &str = "body: the text or title of a plan step must not change how the plan reads back (a heading, an open code fence or a newline in the title)";

impl Projects {
    /// [`item_store::set_fields`] for the task `write.item`, a task with a step row, refusing an edit that would push
    /// the composed plan over `MAX_DOC_BODY_BYTES` or make it read back as another plan. A task that is not in a
    /// structured plan under the lock is written unchecked.
    pub(crate) async fn set_step_fields(
        &self,
        write: &FieldsWrite,
        key: &str,
        project: &str,
    ) -> Result<Written, Error> {
        // A browser textarea sends CRLF lines, which the plan reads back as LF.
        let write = &FieldsWrite {
            title: write.title.replace("\r\n", "\n"),
            body: write.body.replace("\r\n", "\n"),
            ..write.clone()
        };
        let db = |e: pgpipe::tokio_postgres::Error| internal(pgpipe::Error::Db(e));
        let mut conn = self.pipe.transaction().await.map_err(internal)?;
        let tx = conn.transaction().await.map_err(db)?;
        let users: Vec<&String> = [&write.actor, &write.on_behalf_of, &write.owner, &write.delegate]
            .into_iter()
            .filter(|u| !u.is_empty())
            .collect();
        let lock_users = tx
            .prepare_typed("SELECT tracker.lock_users($1::text[]::uuid[])", &[Type::TEXT_ARRAY])
            .await
            .map_err(db)?;
        tx.execute(&lock_users, &[&users]).await.map_err(db)?;
        let lock_project = tx
            .prepare_typed(
                "SELECT 1 FROM tracker.projects WHERE id = $1::uuid FOR KEY SHARE",
                &[Type::TEXT],
            )
            .await
            .map_err(db)?;
        tx.execute(&lock_project, &[&write.project]).await.map_err(db)?;
        let lock_document = tx
            .prepare_typed(
                "SELECT d.id::text FROM tracker.documents d JOIN tracker.document_steps s ON s.document_id = d.id \
                 WHERE s.item_id = $1::uuid FOR UPDATE OF d",
                &[Type::TEXT],
            )
            .await
            .map_err(db)?;
        if let Some(document) = tx.query_opt(&lock_document, &[&write.item]).await.map_err(db)? {
            let document: String = document.get(0);
            let body = if write.clear.iter().any(|f| f == "body") {
                Some("")
            } else {
                Some(write.body.as_str()).filter(|b| !b.is_empty())
            };
            let title = Some(write.title.as_str()).filter(|t| !t.is_empty());
            let edit = StepEdit { key, title, body };
            // None: no structured plan, or the task has no position in it.
            if let Some(plan) = composed_with(&tx, &document, &edit).await? {
                let text = render(&plan);
                if text.len() > MAX_DOC_BODY_BYTES {
                    return Err(Error::invalid(format!(
                        "body: the plan would render over {MAX_DOC_BODY_BYTES} bytes"
                    )));
                }
                let read = parse(&text, None).map_err(|_| Error::invalid(SPLITS))?.plan;
                let ids = |p: &planmarkdown::Plan| p.steps.iter().map(|s| s.id.clone()).collect::<Vec<_>>();
                let sections = |p: &planmarkdown::Plan| p.sections.iter().map(|s| s.title.clone()).collect::<Vec<_>>();
                let edited = |p: &planmarkdown::Plan| {
                    p.steps
                        .iter()
                        .find(|s| s.key.as_deref() == Some(key))
                        .map(|s| (s.title.clone(), trim_blank(&s.body).to_string()))
                };
                if ids(&read) != ids(&plan) || sections(&read) != sections(&plan) || edited(&read) != edited(&plan) {
                    return Err(Error::invalid(SPLITS));
                }
            }
        }
        let written = item_store::set_fields_in(&tx, write, key, project)
            .await
            .map_err(internal)?;
        tx.commit().await.map_err(db)?;
        Ok(written)
    }
}

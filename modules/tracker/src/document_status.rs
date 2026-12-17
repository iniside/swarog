//! The document status write (`trackerapi::Items::set_document_status`): a compare-and-set of a document's
//! status in `tracker.set_document_status` (`document_schema.rs`), which writes one `tracker.document_status_changes`
//! row per change and leaves the document's version and revisions alone.

use authzapi::Principal;
use opsapi::Error;
use pgpipe::tokio_postgres::types::Type;
use trackerapi::{DocumentStatusChange, ADMIN, DOC_STATUSES, WRITE};

use crate::document_reads::UNKNOWN_DOCUMENT;
use crate::documents::{is_slug, MALFORMED_SLUG};
use crate::items::{check_handles, check_model, id_of, purged, MAY_NOT_WRITE};
use crate::members::UNKNOWN_USER_NAME;
use crate::service::{holds, internal, Projects, MAY_NOT_ADMINISTER, REGISTRATION_PENDING};

const IN_PROGRESS: &str = "in progress";
const DONE: &str = "done";

pub(crate) const SAME_STATUS: &str = "status: the same as from_status";

/// The arguments of [`trackerapi::Items::set_document_status`] after the identity.
pub(crate) struct SetDocumentStatus {
    pub(crate) project: String,
    pub(crate) slug: String,
    pub(crate) from_status: String,
    pub(crate) status: String,
    pub(crate) on_behalf_of: String,
    pub(crate) model: String,
}

/// Invalid naming [`DOC_STATUSES`] for a value outside them; the value is not echoed.
pub(crate) fn check_status(field: &str, value: &str) -> Result<(), Error> {
    if DOC_STATUSES.contains(&value) {
        return Ok(());
    }
    Err(Error::invalid(format!("{field}: one of {}", DOC_STATUSES.join(", "))))
}

impl Projects {
    pub(crate) async fn doc_set_status(
        &self,
        caller: Principal,
        write: SetDocumentStatus,
    ) -> Result<DocumentStatusChange, Error> {
        check_status("from_status", &write.from_status)?;
        check_status("status", &write.status)?;
        if write.status == write.from_status {
            return Err(Error::invalid(SAME_STATUS));
        }
        check_model(&write.model)?;
        check_handles(&[("on_behalf_of", &write.on_behalf_of)])?;
        if !is_slug(&write.slug) {
            return Err(Error::invalid(MALFORMED_SLUG));
        }
        let (project, held) = self.visible(&caller, &write.project).await?;
        if !project.granted {
            return Err(Error::unavailable(REGISTRATION_PENDING));
        }
        if !holds(&held, WRITE) {
            return Err(Error::forbidden(MAY_NOT_WRITE));
        }
        // Approval is the project admin's: moving a plan into `in progress`, or out of `in progress` or `done`. The
        // compare-and-set below makes `from_status` the stored status, so checking it here checks the stored one.
        if !holds(&held, ADMIN)
            && (write.status == IN_PROGRESS || write.from_status == IN_PROGRESS || write.from_status == DONE)
        {
            return Err(Error::forbidden(MAY_NOT_ADMINISTER));
        }
        let on_behalf_of = self
            .effective_member("on_behalf_of", &project.id, &caller, write.on_behalf_of)
            .await?;
        let obo = id_of(&on_behalf_of);
        let sql =
            "SELECT out_status, out_detail, out_at FROM tracker.set_document_status($1::uuid, $2, $3, $4, $5::uuid, \
                   NULLIF($6, '')::uuid, $7)";
        let row = self
            .pipe
            .query_one(
                sql,
                &[
                    (&project.id, Type::TEXT),
                    (&write.slug, Type::TEXT),
                    (&write.from_status, Type::TEXT),
                    (&write.status, Type::TEXT),
                    (&caller.id, Type::TEXT),
                    (&obo, Type::TEXT),
                    (&write.model, Type::TEXT),
                ],
            )
            .await
            .map_err(internal)?;
        let answer: String = row.get(0);
        let detail: Option<String> = row.get(1);
        match answer.as_str() {
            "ok" => {}
            "purged" => return Err(purged(&detail.unwrap_or_default(), &caller, &[("on_behalf_of", &obo)])),
            "gone" => return Err(Error::not_found(UNKNOWN_DOCUMENT)),
            "conflict" => {
                return Err(Error::conflict(format!(
                    "from_status: the document is {}",
                    detail.unwrap_or_default()
                )));
            }
            other => {
                tracing::error!(answer = %other, "tracker: a document status write answered an unknown status");
                return Err(Error::internal(
                    "tracker: a document status write answered an unknown status",
                ));
            }
        }
        let handles = self.handles(vec![caller.id.clone()]).await?;
        tracing::info!(document = %write.slug, by = %caller.id, status = %write.status, "tracker: document status set");
        Ok(DocumentStatusChange {
            from_status: write.from_status,
            status: write.status,
            changed_by: handles
                .get(&caller.id)
                .cloned()
                .unwrap_or_else(|| UNKNOWN_USER_NAME.to_string()),
            on_behalf_of: on_behalf_of.map(|n| n.handle).unwrap_or_default(),
            model: write.model,
            changed_at: row.get(2),
        })
    }
}

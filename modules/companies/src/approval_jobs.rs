//! Keeps the mails about requests for approval that are to be sent: a row of `companies.approval_mails` per event and
//! person. The handler asks nobody and mails nothing. A deleted account takes its rows with it under a subscription of
//! its own, because an older process may take the deletion under the others and knows no such rows.

use sqlx::PgConnection;
use storeevents::{CompanyApprovalChanged, CompanyApprovalState};

pub(crate) const APPROVAL_CHANGED_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "companies.approval-changed.v1",
    start: bus::StartPosition::Genesis,
};

pub(crate) const APPROVAL_MAILS_PURGE_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "companies.approval-mails-user-deleted.v1",
    start: bus::StartPosition::Genesis,
};

/// The state as `companies.approval_mails` has it.
pub(crate) fn state_text(state: CompanyApprovalState) -> &'static str {
    match state {
        CompanyApprovalState::Waiting => "waiting",
        CompanyApprovalState::Approved => "approved",
        CompanyApprovalState::Rejected => "rejected",
        CompanyApprovalState::ChangesWanted => "changes_wanted",
    }
}

/// `None` for a state only a newer process writes.
pub(crate) fn parse_state(text: &str) -> Option<CompanyApprovalState> {
    [
        CompanyApprovalState::Waiting,
        CompanyApprovalState::Approved,
        CompanyApprovalState::Rejected,
        CompanyApprovalState::ChangesWanted,
    ]
    .into_iter()
    .find(|state| state_text(*state) == text)
}

pub(crate) async fn keep_mails(conn: &mut PgConnection, changed: &CompanyApprovalChanged) -> Result<(), bus::Error> {
    sqlx::query("SELECT companies.keep_approval_mails($1, $2, $3, $4, $5)")
        .bind(&changed.approval_id)
        .bind(&changed.company_id)
        .bind(&changed.user_id)
        .bind(changed.revision)
        .bind(state_text(changed.state))
        .execute(conn)
        .await
        .map_err(bus::Error::transport)?;
    Ok(())
}

pub(crate) async fn purge_mails(conn: &mut PgConnection, user_id: &str) -> Result<(), bus::Error> {
    sqlx::query("SELECT companies.purge_approval_mails($1)")
        .bind(user_id)
        .execute(conn)
        .await
        .map_err(bus::Error::transport)?;
    Ok(())
}

#[cfg(test)]
#[path = "approval_jobs_tests.rs"]
mod tests;

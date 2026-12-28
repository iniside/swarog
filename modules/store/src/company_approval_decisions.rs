//! A manager decides about a request for approval.

use std::time::Duration;

use companiesapi::CompanyRole;
use opsapi::{Error, Identity};
use storeapi::{ApprovalVerdict, CompanyApproval, COMPANY_APPROVALS_NOT_ALLOWED, COMPANY_APPROVAL_OWN};
use storeevents::{CompanyApprovalChanged, CompanyApprovalState};

use crate::company_approval_read::{check_approval_id, no_such_request};
use crate::company_approvals::{changed, check_revision, written, WAITS};
use crate::service::{caller, internal, Service};

/// How long an approval is good for an order.
pub(crate) const GOOD: Duration = Duration::from_secs(7 * 24 * 60 * 60);

const DECIDE_SQL: &str = "SELECT outcome, buyer FROM store.decide_approval($1, $2, $3, $4, $5, $6, $7)";

impl Service {
    /// `Storefront::decide_company_approval`. The role is asked for right before the write, and again for a repeat.
    pub(crate) async fn decide_company_approval(
        &self,
        identity: Identity,
        company_id: String,
        approval_id: String,
        seen_revision: i64,
        verdict: Option<ApprovalVerdict>,
        comment: Option<String>,
    ) -> Result<CompanyApproval, Error> {
        let manager = caller(&identity, "deciding about a request for approval")?;
        check_revision(seen_revision)?;
        let comment = written("comment", comment.as_deref())?;
        let (word, state, good) = match verdict {
            Some(ApprovalVerdict::Approved) => ("approved", CompanyApprovalState::Approved, Some(GOOD)),
            Some(ApprovalVerdict::Rejected) => ("rejected", CompanyApprovalState::Rejected, None),
            Some(ApprovalVerdict::ChangesWanted) => {
                ("changes_wanted", CompanyApprovalState::ChangesWanted, Some(WAITS))
            }
            None => return Err(Error::invalid("verdict is missing")),
        };
        if comment.is_none() && verdict != Some(ApprovalVerdict::Approved) {
            return Err(Error::invalid("comment is needed for any verdict but an approval"));
        }
        let refusal = format!("{COMPANY_APPROVALS_NOT_ALLOWED}: the caller may not decide for this company");
        let company_id = self
            .company_of_role(&identity, &company_id, &[CompanyRole::Manager], &refusal)
            .await?;
        check_approval_id(&approval_id)?;

        let mut tx = self.pool.begin().await.map_err(internal)?;
        let (outcome, buyer): (String, Option<String>) = sqlx::query_as(DECIDE_SQL)
            .bind(&company_id)
            .bind(&approval_id)
            .bind(seen_revision)
            .bind(&manager)
            .bind(word)
            .bind(&comment)
            .bind(good.map(|good| good.as_secs_f64()))
            .fetch_one(&mut *tx)
            .await
            .map_err(internal)?;
        let stands = match (outcome.as_str(), buyer) {
            ("decided", Some(user_id)) => {
                let decided = CompanyApprovalChanged {
                    approval_id: approval_id.clone(),
                    company_id: company_id.clone(),
                    user_id,
                    revision: seen_revision,
                    state,
                };
                self.tell(&mut tx, &decided).await?;
                true
            }
            ("repeated", _) => true,
            ("changed", _) => false,
            ("own", _) => {
                return Err(Error::forbidden(format!(
                    "{COMPANY_APPROVAL_OWN}: nobody decides about their own request"
                )))
            }
            ("gone", _) => return Err(Error::forbidden(refusal)),
            ("unknown", _) => return Err(no_such_request()),
            (other, _) => return Err(internal(format!("unknown outcome of a decision {other:?}"))),
        };
        tx.commit().await.map_err(internal)?;
        let now = self.approval_of_company(&company_id, &approval_id).await?;
        if stands {
            Ok(now)
        } else {
            Err(changed(&now))
        }
    }
}

#[cfg(test)]
#[path = "company_approval_decisions_tests.rs"]
pub(crate) mod tests;

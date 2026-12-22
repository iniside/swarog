//! `lorehubapi::User::reviewer_candidates`: the handles a writer may pick reviewers from. Bounded on
//! purpose: one page of role holders and the handle lookups that page needs, never a walk over
//! every holder. The answer and its errors carry no user id, role or count.

use std::collections::BTreeSet;

use authzapi::{Principal, PrincipalKind, MAX_PAGE_LIMIT};
use lorehubapi::reasons::{MALFORMED_ID, MAY_NOT_LIST_REVIEWERS, REVIEWERS_UNREADABLE, UNKNOWN_REPOSITORY};
use lorehubapi::{ReviewerCandidates, MAX_REVIEWER_CANDIDATES, REVIEW_ACTION, WRITE_ACTION};
use opsapi::{Error, Status};

use crate::catalog::KIND;
use crate::service::holds;
use crate::user::LorehubUser;

// One page of holders fits two handle lookups.
const _: () = assert!(MAX_PAGE_LIMIT as usize <= 2 * accountsapi::MAX_LOOKUP_IDS);

/// A failed read's error may quote what was asked, so it is logged, not answered.
fn unreadable(e: Error) -> Error {
    tracing::warn!(error = ?e, "lorehub: reading the reviewer candidates failed");
    Error::unavailable(REVIEWERS_UNREADABLE)
}

impl LorehubUser {
    pub(crate) async fn list_reviewer_candidates(
        &self,
        caller: Principal,
        repository: String,
    ) -> Result<ReviewerCandidates, Error> {
        let (_, held) =
            self.held_by_reader(&caller, &repository)
                .await
                .map_err(|e| match (e.status, e.msg.as_str()) {
                    (Status::Invalid, MALFORMED_ID) | (Status::NotFound, UNKNOWN_REPOSITORY) => e,
                    _ => unreadable(e),
                })?;
        if !holds(&held, WRITE_ACTION) {
            return Err(Error::forbidden(MAY_NOT_LIST_REVIEWERS));
        }
        let roles = self.query.roles(KIND.to_string()).await.map_err(unreadable)?;
        let reviewing: BTreeSet<String> = roles
            .into_iter()
            .filter(|role| role.actions.iter().any(|a| a == WRITE_ACTION || a == REVIEW_ACTION))
            .map(|role| role.name)
            .collect();
        let page = self
            .query
            .holders(KIND.to_string(), repository, None, MAX_PAGE_LIMIT)
            .await
            .map_err(unreadable)?;
        let ids: BTreeSet<String> = page
            .holders
            .into_iter()
            .filter(|h| !h.global && h.principal.kind == PrincipalKind::User && reviewing.contains(&h.role))
            .map(|h| h.principal.id)
            .filter(|id| *id != caller.id)
            .collect();
        let known = self.handles(ids.into_iter().collect()).await.map_err(unreadable)?;
        let mut handles: Vec<String> = known.into_values().collect();
        handles.sort_by_cached_key(|handle| (handle.to_lowercase(), handle.clone()));
        let more = page.next.is_some() || handles.len() > MAX_REVIEWER_CANDIDATES;
        handles.truncate(MAX_REVIEWER_CANDIDATES);
        Ok(ReviewerCandidates { handles, more })
    }
}

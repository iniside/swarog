//! `Revisions::others_may_review`: whether a repository has a second user who may review, read from authz's
//! holders. Whatever is not read to its end counts as somebody.

use std::collections::BTreeSet;
use std::future::Future;

use authzapi::{AuthzQuery, Holder, HoldersPage, PrincipalKind, MAX_PAGE_LIMIT};
use lorehubapi::{REVIEW_ACTION, WRITE_ACTION};
use opsapi::Error;

use crate::catalog::KIND;

/// The pages of [`MAX_PAGE_LIMIT`] holders read of the repository, and then of the kind.
pub(crate) const MAX_PAGES: usize = 10;

pub(crate) async fn others_may_review(query: &dyn AuthzQuery, repository: &str, user: &str) -> Result<bool, Error> {
    let roles = query.roles(KIND.to_string()).await?;
    // A role created after this read is in none of the lists, so it counts as one that reviews.
    let not_reviewing: BTreeSet<String> = roles
        .into_iter()
        .filter(|role| !role.actions.iter().any(|a| a == WRITE_ACTION || a == REVIEW_ACTION))
        .map(|role| role.name)
        .collect();
    let other = |holder: &Holder| {
        holder.principal.kind == PrincipalKind::User
            && !holder.principal.id.eq_ignore_ascii_case(user)
            && !not_reviewing.contains(&holder.role)
    };
    let on_repository = |cursor| query.holders(KIND.to_string(), repository.to_string(), cursor, MAX_PAGE_LIMIT);
    if any_holder(on_repository, other).await? {
        return Ok(true);
    }
    // `holders` lists no global role.
    let of_kind = |cursor| query.holders_of_kind(KIND.to_string(), cursor, MAX_PAGE_LIMIT);
    any_holder(of_kind, |holder| holder.global && other(holder)).await
}

/// Whether `wanted` holds for a holder of the pages `read` answers; true as well when [`MAX_PAGES`] did not end them.
async fn any_holder<F>(read: impl Fn(Option<String>) -> F, wanted: impl Fn(&Holder) -> bool) -> Result<bool, Error>
where
    F: Future<Output = Result<HoldersPage, Error>>,
{
    let mut cursor = None;
    for _ in 0..MAX_PAGES {
        let page = read(cursor).await?;
        if page.holders.iter().any(&wanted) {
            return Ok(true);
        }
        match page.next {
            Some(next) => cursor = Some(next),
            None => return Ok(false),
        }
    }
    Ok(true)
}

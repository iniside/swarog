//! The user lock reads (`lorehubapi::User::locks`, `public_locks` and `my_locks`): pages of `lorehub.locks` as the
//! event bridge last saw them, read by the admin Locks table's query (`admin_reads::locks`), so the
//! user pages and the admin pages share one order, one cursor and one stale rule. Without the
//! bridge `lorehub.locks` stays empty, so each answers Unavailable rather than an empty page.

use authzapi::{AuthzQuery, Principal, PrincipalKind, Resources};
use lorehubapi::{Lock, LockPage, MAX_BRANCH_NAME_BYTES, MAX_CURSOR_BYTES};
use opsapi::Error;

use crate::admin::{lock_cursor_of, parse_lock_cursor};
use crate::admin_reads::{self, LockAfter, LockRow, LockScope};
use crate::catalog::KIND;
use crate::client::NO_LORESERVER;
use crate::service::{
    from_hex, holds, internal, to_hex, MALFORMED_CURSOR, MALFORMED_ID, MAX_PAGE_LIMIT, READ, UNKNOWN_REPOSITORY,
    ZERO_LIMIT,
};
use crate::store::{RepositoryId, Store};
use crate::user::{LorehubUser, MALFORMED_BRANCH};

/// A lock page's cursor: over [`MAX_CURSOR_BYTES`] or not a Locks table cursor is Invalid, an empty
/// one starts at the first page.
fn lock_after(cursor: &str) -> Result<Option<LockAfter>, Error> {
    if cursor.is_empty() {
        return Ok(None);
    }
    if cursor.len() > MAX_CURSOR_BYTES {
        return Err(Error::invalid(MALFORMED_CURSOR));
    }
    parse_lock_cursor(cursor)
        .map(Some)
        .map_err(|_| Error::invalid(MALFORMED_CURSOR))
}

/// `limit` 0 is Invalid, over [`MAX_PAGE_LIMIT`] is clamped.
pub(crate) fn page_limit(limit: u32) -> Result<i64, Error> {
    if limit == 0 {
        return Err(Error::invalid(ZERO_LIMIT));
    }
    Ok(i64::from(limit.min(MAX_PAGE_LIMIT)))
}

/// The anonymous client `public_client` names, as an authz principal.
pub(crate) fn anonymous(public_client: Option<&String>) -> Option<Principal> {
    public_client.map(|id| Principal {
        kind: PrincipalKind::Client,
        id: id.clone(),
    })
}

/// Whether `caller` holds `read` on the granted repository `id` (`repository` in hex): `false` for no
/// caller, before any read, and for no granted row; an authz error passes through.
pub(crate) async fn reads_granted(
    store: &Store,
    query: &dyn AuthzQuery,
    caller: Option<Principal>,
    id: &RepositoryId,
    repository: String,
) -> Result<bool, Error> {
    let Some(caller) = caller else {
        return Ok(false);
    };
    if !store
        .registration(id)
        .await
        .map_err(internal)?
        .is_some_and(|r| r.granted)
    {
        return Ok(false);
    }
    let held = query.actions(caller, KIND.to_string(), Some(repository)).await?;
    Ok(holds(&held, READ))
}

impl LorehubUser {
    /// `lorehub.locks` and `lorehub.publicLocks`: checks every field, then the bridge, then that the caller
    /// reads the granted repository (else NotFound, as the other user ops); no caller (no anonymous
    /// client configured) reads none, answered before any read.
    pub(crate) async fn repository_locks(
        &self,
        caller: Option<Principal>,
        repository: String,
        branch: String,
        cursor: String,
        limit: u32,
    ) -> Result<LockPage, Error> {
        let id = from_hex(&repository).ok_or_else(|| Error::invalid(MALFORMED_ID))?;
        if branch.len() > MAX_BRANCH_NAME_BYTES || branch.contains('\0') {
            return Err(Error::invalid(MALFORMED_BRANCH));
        }
        let after = lock_after(&cursor)?;
        let limit = page_limit(limit)?;
        if self.bridge.is_none() {
            return Err(Error::unavailable(NO_LORESERVER));
        }
        if !reads_granted(&self.store, &*self.query, caller, &id, repository).await? {
            return Err(Error::not_found(UNKNOWN_REPOSITORY));
        }
        let scope = LockScope {
            repository: Some(&id),
            branch_name: Some(branch.as_str()).filter(|name| !name.is_empty()),
            ..LockScope::default()
        };
        self.lock_page(&scope, after.as_ref(), limit).await
    }

    /// `lorehub.myLocks`: the caller's locks, restricted in the page's own query to the repositories
    /// it reads, so a page is never short of what it could hold.
    pub(crate) async fn caller_locks(&self, caller: Principal, cursor: String, limit: u32) -> Result<LockPage, Error> {
        let after = lock_after(&cursor)?;
        let limit = page_limit(limit)?;
        if self.bridge.is_none() {
            return Err(Error::unavailable(NO_LORESERVER));
        }
        let readable = self.readable_repositories(&caller).await?;
        if readable.as_ref().is_some_and(Vec::is_empty) {
            return Ok(LockPage::default());
        }
        let scope = LockScope {
            owner: Some(caller.id.as_str()),
            repositories: readable.as_deref(),
            ..LockScope::default()
        };
        self.lock_page(&scope, after.as_ref(), limit).await
    }

    /// The repositories `caller` may read: `None` when its global role holds `read`, else every
    /// one it holds `read` on, paged to the end. A resource that is not a repository id (the
    /// resource server's wildcard) is skipped.
    pub(crate) async fn readable_repositories(&self, caller: &Principal) -> Result<Option<Vec<RepositoryId>>, Error> {
        let principal = caller.clone();
        let mut repositories = Vec::new();
        let mut cursor = None;
        loop {
            let page = self
                .query
                .resources_for(
                    principal.clone(),
                    KIND.into(),
                    READ.into(),
                    cursor.clone(),
                    authzapi::MAX_PAGE_LIMIT,
                )
                .await?;
            match page {
                Resources::All => return Ok(None),
                Resources::Only { resources, next } => {
                    repositories.extend(resources.iter().filter_map(|resource| from_hex(resource)));
                    match next {
                        Some(next) if cursor.as_ref() == Some(&next) => {
                            return Err(Error::unavailable(
                                "lorehub: an authz resources page repeated its cursor",
                            ));
                        }
                        Some(next) => cursor = Some(next),
                        None => return Ok(Some(repositories)),
                    }
                }
            }
        }
    }

    /// Up to `limit` locks of `scope` after `after`, each owner's handle from one accounts lookup.
    async fn lock_page(&self, scope: &LockScope<'_>, after: Option<&LockAfter>, limit: i64) -> Result<LockPage, Error> {
        let mut conn = self.store.pool.acquire().await.map_err(internal)?;
        let mut rows = admin_reads::locks(&mut conn, scope, after, limit + 1)
            .await
            .map_err(internal)?;
        drop(conn);
        let next = if rows.len() as i64 > limit {
            rows.truncate(limit as usize);
            rows.last().map(lock_cursor_of).unwrap_or_default()
        } else {
            String::new()
        };
        let mut owners: Vec<String> = rows.iter().map(|row| row.owner.clone()).collect();
        owners.sort();
        owners.dedup();
        // The page stands without accounts: a failed lookup leaves every handle empty.
        let handles = self
            .handles(owners)
            .await
            .inspect_err(|e| tracing::warn!(error = ?e, "lorehub: locks without the owners' handles"))
            .unwrap_or_default();
        let locks = rows
            .into_iter()
            .map(|row: LockRow| Lock {
                owner_handle: handles.get(&row.owner).cloned().unwrap_or_default(),
                repository: to_hex(&row.repository),
                repository_name: row.repo_name,
                branch: row.branch_name.unwrap_or_default(),
                path: row.path,
                owner_id: row.owner,
                locked_at: row.locked_at,
                stale: row.stale,
            })
            .collect();
        Ok(LockPage { locks, next })
    }
}

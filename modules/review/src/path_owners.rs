//! The code owners (`review.path_owners`): one row per repository holding the whole list of rules, each a path
//! pattern and its owners. A save checks the caller's right, reads the stored list, resolves the owners that list
//! does not have, and only then opens its transaction, which locks every owner it writes.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::future::Future;
use std::time::Duration;

use accountsapi::MAX_HANDLE_BYTES;
use futures::{StreamExt, TryStreamExt};
use opsapi::Error;
use pathpatterns::{Case, Patterns};
use reviewapi::{
    PathOwners, SetOwnerRule, MAX_DIFFERENT_OWNERS, MAX_OWNER_PATTERN_BYTES, MAX_OWNER_RULES, MAX_RULE_OWNERS,
};

use crate::checks::{
    check_lore_id, check_text, directory_unavailable, MAY_NOT_REVIEW, MAY_NOT_SET_OWNERS, NAMED_TWICE, NOT_A_WILDCARD,
    NO_OWNER, NO_SUCH_OWNER, OWNERS_MOVED, OWNERS_UNREADABLE, PATTERNS_TOO_LARGE, PATTERN_REPEATED,
};
use crate::internal;
use crate::owner_gate::Rights;
use crate::service::Service;
use crate::store_path_owners::{Owner, StoredOwners};
use tokio::time::Instant;

const _: () = assert!(MAX_OWNER_PATTERN_BYTES == pathpatterns::MAX_PATTERN_BYTES);

/// How many owners accounts or authz are asked about at once.
pub(crate) const OWNERS_AT_ONCE: usize = 4;

/// How long the owners of one call may take together.
pub(crate) const READ_BUDGET: Duration = Duration::from_secs(8);

/// The error about the rule at `position`, which it names counted from 1.
fn in_rule(position: usize, why: impl std::fmt::Display) -> Error {
    Error::invalid(format!("rule {}: {why}", position + 1))
}

/// Folds the case of a pattern one character at a time, as the matcher does.
fn fold(pattern: &str) -> String {
    pattern.chars().flat_map(char::to_lowercase).collect()
}

/// The form under which two handles are the same without asking the directory: whether `Ä` is `ä` there depends on
/// the locale of its database.
fn same_handle(handle: &str) -> String {
    handle.to_ascii_lowercase()
}

fn check_owner_rules(rules: &[SetOwnerRule], revision: i64) -> Result<(), Error> {
    if rules.len() > MAX_OWNER_RULES {
        return Err(Error::invalid(format!("at most {MAX_OWNER_RULES} rules")));
    }
    let mut patterns = HashSet::new();
    let mut owners = HashSet::new();
    for (position, rule) in rules.iter().enumerate() {
        pathpatterns::check_syntax(&rule.pattern).map_err(|e| in_rule(position, e))?;
        // The matcher takes these byte by byte, so they would miss names with letters outside ASCII.
        if rule.pattern.contains(['?', '[', ']', '{', '}']) {
            return Err(in_rule(position, NOT_A_WILDCARD));
        }
        if !patterns.insert(fold(&rule.pattern)) {
            return Err(in_rule(position, PATTERN_REPEATED));
        }
        if rule.owners.len() > MAX_RULE_OWNERS {
            return Err(in_rule(position, format!("at most {MAX_RULE_OWNERS} owners")));
        }
        for handle in &rule.owners {
            check_text("an owner's handle", handle, MAX_HANDLE_BYTES, true).map_err(|e| in_rule(position, e.msg))?;
            owners.insert(same_handle(handle));
        }
    }
    if owners.len() > MAX_DIFFERENT_OWNERS {
        return Err(Error::invalid(format!(
            "at most {MAX_DIFFERENT_OWNERS} different owners in one list"
        )));
    }
    if revision < 0 {
        return Err(Error::invalid("revision must not be negative"));
    }
    Ok(())
}

fn check_compiles(rules: &[SetOwnerRule]) -> Result<(), Error> {
    let patterns: Vec<&str> = rules.iter().map(|rule| rule.pattern.as_str()).collect();
    let Err(e) = Patterns::compile(&patterns, Case::Insensitive) else {
        return Ok(());
    };
    // A list that is too large as a whole names its last pattern, which compiles by itself.
    if Patterns::compile(&patterns[e.index..=e.index], Case::Insensitive).is_ok() {
        return Err(Error::invalid(PATTERNS_TOO_LARGE));
    }
    Err(in_rule(e.index, e.source))
}

/// A rule without owners is one a purge emptied: only the stored list can hold it, under the same pattern.
fn check_empty_rules(rules: &[SetOwnerRule], stored: &StoredOwners) -> Result<(), Error> {
    let kept = |pattern: &str| stored.rules.iter().any(|r| r.pattern == pattern && r.owners.is_empty());
    match rules.iter().position(|r| r.owners.is_empty() && !kept(&r.pattern)) {
        Some(position) => Err(in_rule(position, NO_OWNER)),
        None => Ok(()),
    }
}

pub(crate) async fn within<T>(budget: Duration, reads: impl Future<Output = Result<T, Error>>) -> Result<T, Error> {
    tokio::time::timeout(budget, reads).await.unwrap_or_else(|_| {
        tracing::warn!("review: reading the code owners took too long");
        Err(Error::unavailable(OWNERS_UNREADABLE))
    })
}

impl Service {
    /// Compare-and-set on `revision`, as [`Service::set_repository_rules`]. The right is checked first, so a caller
    /// without it causes no read, and again after the owners were read.
    pub(crate) async fn set_repository_owners(
        &self,
        caller: &str,
        repository: &str,
        rules: &[SetOwnerRule],
        revision: i64,
    ) -> Result<PathOwners, Error> {
        check_lore_id("repository", repository)?;
        check_owner_rules(rules, revision)?;
        self.may_change_settings(caller, repository, MAY_NOT_SET_OWNERS).await?;
        check_compiles(rules)?;
        let (_, stored) = self.store.rules_and_owners(repository).await.map_err(internal)?;
        // Against another list than the caller saw, an owner it only kept would look like an added one.
        if stored.revision != revision {
            return Err(Error::conflict(OWNERS_MOVED));
        }
        check_empty_rules(rules, &stored)?;
        let owners = within(READ_BUDGET, self.resolve_owners(repository, rules, &stored)).await?;

        let named: BTreeSet<&str> = owners.iter().flatten().map(|owner| owner.user_id.as_str()).collect();
        let named: Vec<&str> = named.into_iter().collect();
        let (mut tx, purged) = self
            .begin_settings_naming(caller, repository, MAY_NOT_SET_OWNERS, &named)
            .await?;
        for (position, owner) in owners
            .iter()
            .enumerate()
            .flat_map(|(p, of)| of.iter().map(move |o| (p, o)))
        {
            if purged.contains(&owner.user_id) {
                return Err(in_rule(position, format!("{NO_SUCH_OWNER} {}", owner.handle)));
            }
        }
        let patterns: Vec<&str> = rules.iter().map(|rule| rule.pattern.as_str()).collect();
        let stored = self
            .store
            .set_path_owners_tx(&mut tx, repository, &patterns, &owners, revision, caller)
            .await
            .map_err(internal)?
            .ok_or_else(|| Error::conflict(OWNERS_MOVED))?;
        self.store
            .owners_saved_tx(&mut tx, repository, rules.is_empty())
            .await
            .map_err(internal)?;
        tx.commit().await.map_err(internal)?;
        Ok(stored.answer(&Rights::new()))
    }

    /// The owners of each of `rules`. A handle on the `stored` list is the user stored with it; every other one is
    /// looked up, and a user who is not on that list must hold the right to review.
    async fn resolve_owners(
        &self,
        repository: &str,
        rules: &[SetOwnerRule],
        stored: &StoredOwners,
    ) -> Result<Vec<Vec<Owner>>, Error> {
        let on_list = || stored.rules.iter().flat_map(|rule| &rule.owners);
        let kept: HashSet<&str> = on_list().map(|owner| owner.user_id.as_str()).collect();
        let mut by_handle: HashMap<String, Owner> = on_list().map(|o| (same_handle(&o.handle), o.clone())).collect();

        let mut seen = HashSet::new();
        let unknown: Vec<(usize, &str)> = rules
            .iter()
            .enumerate()
            .flat_map(|(position, rule)| rule.owners.iter().map(move |handle| (position, handle.as_str())))
            .filter(|(_, handle)| {
                let handle = same_handle(handle);
                !by_handle.contains_key(&handle) && seen.insert(handle)
            })
            .collect();
        let lookups: Vec<_> = unknown
            .iter()
            .map(|(_, handle)| self.directory().find_by_handle(handle.to_string()))
            .collect();
        let found: Vec<_> = futures::stream::iter(lookups)
            .buffered(OWNERS_AT_ONCE)
            .try_collect()
            .await
            .map_err(directory_unavailable)?;
        let mut added = Vec::new();
        for ((position, handle), user) in unknown.into_iter().zip(found) {
            let user = user.ok_or_else(|| in_rule(position, format!("{NO_SUCH_OWNER} {handle}")))?;
            let owner = Owner {
                user_id: user.user_id,
                handle: user.handle,
            };
            if !kept.contains(owner.user_id.as_str()) {
                added.push((position, owner.clone()));
            }
            by_handle.insert(same_handle(handle), owner);
        }
        let may = self
            .which_may_review(repository, added.iter().map(|(_, owner)| owner.user_id.as_str()))
            .await?;
        if let Some((position, owner)) = added.iter().find(|(_, owner)| !may[&owner.user_id]) {
            return Err(in_rule(*position, format!("{} {MAY_NOT_REVIEW}", owner.handle)));
        }

        let mut owners = Vec::with_capacity(rules.len());
        for (position, rule) in rules.iter().enumerate() {
            let mut users = HashSet::new();
            let mut of_rule = Vec::with_capacity(rule.owners.len());
            for handle in &rule.owners {
                let owner = &by_handle[&same_handle(handle)];
                if !users.insert(owner.user_id.as_str()) {
                    return Err(in_rule(position, format!("{handle} {NAMED_TWICE}")));
                }
                of_rule.push(owner.clone());
            }
            owners.push(of_rule);
        }
        Ok(owners)
    }

    /// Whether each of `users` may review on `repository`, asked once per user, [`OWNERS_AT_ONCE`] at a time.
    async fn which_may_review<'a>(
        &self,
        repository: &str,
        users: impl Iterator<Item = &'a str>,
    ) -> Result<HashMap<String, bool>, Error> {
        let users: BTreeSet<&str> = users.collect();
        let checks: Vec<_> = users.iter().map(|user| self.may_review(user, repository)).collect();
        let may: Vec<bool> = futures::stream::iter(checks)
            .buffered(OWNERS_AT_ONCE)
            .try_collect()
            .await?;
        Ok(users.into_iter().map(str::to_string).zip(may).collect())
    }

    /// Whether each of `users` may review on `repository`, asked once per user, [`OWNERS_AT_ONCE`] at a time. A
    /// right that cannot be read, or not within `budget` for all of them, is `None`.
    pub(crate) async fn rights_of<'a>(
        &self,
        repository: &str,
        users: impl Iterator<Item = &'a str>,
        budget: Duration,
    ) -> Rights {
        let until = Instant::now() + budget;
        let users: BTreeSet<&str> = users.collect();
        let ask = |user| async move {
            if Instant::now() >= until {
                return None;
            }
            match tokio::time::timeout_at(until, self.may_review(user, repository)).await {
                Ok(Ok(may)) => Some(may),
                Ok(Err(e)) => {
                    tracing::warn!("review: a code owner's right could not be read: {}", e.msg);
                    None
                }
                Err(_) => {
                    tracing::warn!("review: reading the code owners' rights took too long");
                    None
                }
            }
        };
        let asked: Vec<_> = users.iter().map(|user| ask(*user)).collect();
        let rights: Vec<Option<bool>> = futures::stream::iter(asked).buffered(OWNERS_AT_ONCE).collect().await;
        users.into_iter().map(str::to_string).zip(rights).collect()
    }

    /// `owners` as `rules` answers them to a caller who may change them.
    pub(crate) async fn owners_with_rights(&self, repository: &str, owners: &StoredOwners) -> PathOwners {
        let users = owners.rules.iter().flat_map(|rule| &rule.owners);
        let users = users.map(|owner| owner.user_id.as_str());
        owners.answer(&self.rights_of(repository, users, READ_BUDGET).await)
    }
}

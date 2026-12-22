//! `askOwners`: the author asks the owners of the code owner rules a merge request waits for to review it. Whom
//! to ask is decided again under the merge request's row lock, from what the calls before it answered.

use std::collections::{HashMap, HashSet};

use accountsapi::MAX_LOOKUP_IDS;
use opsapi::Error;
use reviewapi::{
    OwnerNotAsked, OwnersAsked, Reviewer, MAX_DIFFERENT_OWNERS, MAX_REVIEWERS, NOT_ASKED_FULL, NOT_ASKED_NO_RIGHT,
    NOT_ASKED_REVIEWER, NOT_ASKED_RIGHT_UNREAD, STATE_OPEN,
};

use crate::checks::{
    directory_unavailable, merge_request_id, NOT_AUTHOR, NOT_OPEN, NOT_WRITER, NO_MERGE_REQUEST, OWNERS_NOT_KNOWN,
    REQUEST_MOVED,
};
use crate::internal;
use crate::owner_gate::{OwnersAnswer, Rights};
use crate::path_owners::READ_BUDGET;
use crate::rules::lifted_by;
use crate::service::Service;
use crate::service_helpers::Reader;
use crate::store_path_owners::{Owner, StoredRule};

/// The caller is looked up with the owners in one call.
const _: () = assert!(MAX_DIFFERENT_OWNERS < MAX_LOOKUP_IDS);

impl Service {
    pub(crate) async fn ask_rule_owners(&self, caller: &str, merge_request_id: &str) -> Result<OwnersAsked, Error> {
        let id = self::merge_request_id(merge_request_id)?;
        let mut merge_request = self.readable(Reader::User(caller), &id).await?;
        if !merge_request.author_id.eq_ignore_ascii_case(caller) {
            return Err(Error::forbidden(NOT_AUTHOR));
        }
        if merge_request.state != STATE_OPEN {
            return Err(Error::conflict(NOT_OPEN));
        }
        let repository = merge_request.repository.clone();
        let ids = [id.clone()];
        let (may_write, reviewers, (_, owners), touched) = futures::try_join!(
            self.may_write(caller, &repository),
            async { self.store.reviewers(&id).await.map_err(internal) },
            async { self.store.rules_and_owners(&repository).await.map_err(internal) },
            async {
                self.store
                    .owners_touched(&self.store.pool, &ids)
                    .await
                    .map_err(internal)
            },
        )?;
        if !may_write {
            return Err(Error::forbidden(NOT_WRITER));
        }
        let candidates: HashSet<&str> = OwnersAnswer::of(&merge_request, &owners, touched.get(&id), &[])
            .touched()
            .iter()
            .flat_map(|gate| &gate.rule.owners)
            .map(|owner| owner.user_id.as_str())
            .collect();
        let users = reviewers.iter().map(|r| r.user_id.as_str());
        let looked_up = std::iter::once(caller).chain(candidates.iter().copied());
        let (rights, handles) = futures::join!(
            self.rights_of(&repository, users.chain(candidates.iter().copied()), READ_BUDGET),
            self.directory().users_by_id(looked_up.map(str::to_string).collect()),
        );
        let handles: HashMap<String, String> = handles
            .map_err(directory_unavailable)?
            .into_iter()
            .map(|user| (user.user_id.to_ascii_lowercase(), user.handle))
            .collect();

        let mut tx = self.store.pool.begin().await.map_err(internal)?;
        let named: Vec<&str> = candidates.iter().copied().collect();
        let purged = self
            .lock_users_answering_purged(&mut tx, Some(caller), &named, NO_MERGE_REQUEST)
            .await?;
        if self.lock_merge_request(&mut tx, &merge_request).await? != STATE_OPEN {
            return Err(Error::conflict(NOT_OPEN));
        }
        let (source_head, override_head) = self.store.gate_heads_tx(&mut tx, &id).await.map_err(internal)?;
        merge_request.source_head = source_head;
        let present = self.store.reviewers_tx(&mut tx, &id).await.map_err(internal)?;
        let (rules, owners) = self
            .store
            .rules_and_owners_tx(&mut tx, &repository)
            .await
            .map_err(internal)?;
        let touched = self.store.owners_touched(&mut *tx, &ids).await.map_err(internal)?;

        // A reviewer who came after the rights were read passed that check in the write that added them.
        let counting: Vec<Reviewer> = present
            .iter()
            .filter(|r| rights.get(&r.user_id).copied().unwrap_or(Some(true)) == Some(true))
            .cloned()
            .collect();
        if !lifted_by(&merge_request, &counting, &rules, &override_head).is_empty() {
            return Ok(OwnersAsked::default());
        }
        let answer = OwnersAnswer::of(&merge_request, &owners, touched.get(&id), &counting);
        if matches!(answer, OwnersAnswer::Reading | OwnersAnswer::Unreadable) {
            return Err(Error::conflict(OWNERS_NOT_KNOWN));
        }
        let unmet: Vec<&StoredRule> = answer.unmet().collect();
        let gone = |owner: &Owner| {
            purged.contains(&owner.user_id) || !handles.contains_key(&owner.user_id.to_ascii_lowercase())
        };
        let Choice { asked, not_asked } =
            choose(&unmet, &present, &counting, &rights, gone).ok_or_else(|| Error::conflict(REQUEST_MOVED))?;
        if !asked.is_empty() {
            let added: Vec<(String, String)> = asked
                .iter()
                .map(|owner| {
                    (
                        owner.user_id.clone(),
                        handles[&owner.user_id.to_ascii_lowercase()].clone(),
                    )
                })
                .collect();
            self.store
                .append_reviewers_tx(&mut tx, &id, &added)
                .await
                .map_err(internal)?;
            let detail: Vec<String> = added.iter().map(|(_, handle)| format!("+{handle}")).collect();
            let actor_handle = handles.get(&caller.to_ascii_lowercase()).cloned().unwrap_or_default();
            let added = added.into_iter().map(|(user_id, _)| user_id).collect();
            self.reviewers_changed(&mut tx, &id, (caller, &actor_handle), &detail.join(","), added)
                .await?;
            tx.commit().await.map_err(internal)?;
        }
        Ok(OwnersAsked {
            asked: asked.iter().map(|owner| owner.handle.clone()).collect(),
            not_asked,
        })
    }
}

/// Whom to ask, and who is not asked and why.
struct Choice<'a> {
    asked: Vec<&'a Owner>,
    not_asked: Vec<OwnerNotAsked>,
}

/// Picks among the owners of the `unmet` rules while there is room beside the reviewers `present`: one for each
/// rule none of whose owners is `counting`, then the others. `None` when `rights` does not name one of them.
fn choose<'a>(
    unmet: &[&'a StoredRule],
    present: &[Reviewer],
    counting: &[Reviewer],
    rights: &Rights,
    gone: impl Fn(&Owner) -> bool,
) -> Option<Choice<'a>> {
    let among = |reviewers: &[Reviewer], owner: &Owner| {
        reviewers.iter().any(|r| r.user_id.eq_ignore_ascii_case(&owner.user_id))
    };
    let mut seen = HashSet::new();
    let owners = unmet.iter().flat_map(|rule| &rule.owners);
    let owners: Vec<&Owner> = owners.filter(|owner| seen.insert(owner.user_id.as_str())).collect();
    let mut reasons: HashMap<&str, &str> = HashMap::new();
    for owner in &owners {
        let reason = if among(present, owner) {
            NOT_ASKED_REVIEWER
        } else {
            match rights.get(&owner.user_id)? {
                _ if gone(owner) => NOT_ASKED_NO_RIGHT,
                Some(true) => continue,
                Some(false) => NOT_ASKED_NO_RIGHT,
                None => NOT_ASKED_RIGHT_UNREAD,
            }
        };
        reasons.insert(owner.user_id.as_str(), reason);
    }

    let room = MAX_REVIEWERS.saturating_sub(present.len());
    let mut picked: HashSet<&str> = HashSet::new();
    for rule in unmet {
        let covered = |o: &Owner| among(counting, o) || picked.contains(o.user_id.as_str());
        if picked.len() == room || rule.owners.iter().any(covered) {
            continue;
        }
        let first = rule.owners.iter().find(|o| !reasons.contains_key(o.user_id.as_str()));
        picked.extend(first.map(|owner| owner.user_id.as_str()));
    }
    for owner in &owners {
        if picked.len() < room && !reasons.contains_key(owner.user_id.as_str()) {
            picked.insert(owner.user_id.as_str());
        }
    }

    let (asked, rest): (Vec<&Owner>, Vec<&Owner>) =
        owners.into_iter().partition(|o| picked.contains(o.user_id.as_str()));
    let not_asked = rest.into_iter().map(|owner| OwnerNotAsked {
        handle: owner.handle.clone(),
        reason: reasons
            .get(owner.user_id.as_str())
            .unwrap_or(&NOT_ASKED_FULL)
            .to_string(),
    });
    Some(Choice {
        asked,
        not_asked: not_asked.collect(),
    })
}

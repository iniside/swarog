//! lorehub's `Revisions` as the review tests script it.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use lorehubapi::{
    ArchiveOutcome, ArchiveRefusal, BranchHead, DefaultBranch, MergedHeads, MergedMatch, PatternTouch, Revisions,
    TouchedPatterns, NO_HEAD, UNKNOWN_BRANCH,
};
use opsapi::Error;
use pathpatterns::{Case, Patterns};
use tokio::sync::Notify;

/// What [`FakeLore::archive_branch`] does for one branch.
#[derive(Clone)]
pub(super) enum ArchiveScript {
    Refuse(ArchiveRefusal),
    Fail(fn() -> Error),
    /// Deletes the branch and answers Unavailable.
    LoseAnswer,
    /// Never answers.
    Hang,
    /// Signals the first, waits for the second, then deletes as usual.
    Gate(Arc<Notify>, Arc<Notify>),
}

/// Every branch exists with head = its id twice (64 hex) unless named unknown.
#[derive(Default)]
pub(super) struct FakeLore {
    pub(super) unknown: Mutex<Vec<String>>,
    pub(super) no_head: Mutex<Vec<String>>,
    /// Heads that differ from [`head_of`].
    pub(super) heads: Mutex<HashMap<String, String>>,
    /// The repositories whose merge checks this fake answers; once one is named, any other is
    /// Unavailable, so a pass in one test only backs off another test's rows.
    pub(super) repositories: Mutex<Vec<String>>,
    /// The heads every target's history holds.
    pub(super) merged: Mutex<Vec<String>>,
    /// What the history of a head holds below it, for a `merged_heads` that walks to the first revision; a head not
    /// named holds only itself.
    pub(super) histories: Mutex<HashMap<String, Vec<String>>>,
    /// Exact `(source_head -> merge_revision)` entries returned in `MergedHeads.matches`.
    pub(super) matches: Mutex<HashMap<String, String>>,
    /// Every call answers Unavailable.
    pub(super) unavailable: Mutex<bool>,
    /// What `merged_heads` answers instead of its walk.
    pub(super) failure: Mutex<Option<fn() -> Error>>,
    /// The changed paths of the merge of a source head into a target head, by `(target, source)`; one not named
    /// changes nothing.
    pub(super) diffs: Mutex<HashMap<(String, String), Vec<String>>>,
    /// What `touched_patterns` answers instead, for every source head.
    pub(super) touched_failure: Mutex<Option<fn() -> Error>>,
    /// The same for one source head.
    pub(super) unreadable: Mutex<HashMap<String, fn() -> Error>>,
    /// Taken by the next `touched_patterns`, which then answers what it read, but only once released.
    pub(super) touched_gate: Mutex<Option<(Arc<Notify>, Arc<Notify>)>>,
    /// `(target_head, source_head, patterns)` of each `touched_patterns` of a repository this fake answers.
    pub(super) touched_calls: Mutex<Vec<(String, String, Vec<String>)>>,
    /// What `branch_head` answers instead of a head.
    pub(super) head_failure: Mutex<Option<fn() -> Error>>,
    pub(super) truncated: Mutex<bool>,
    /// Branch names that differ from `branch-{id}`.
    pub(super) names: Mutex<HashMap<String, String>>,
    /// Each repository's default branch id; a repository not named has none.
    pub(super) defaults: Mutex<HashMap<String, String>>,
    /// `default_branch` alone answers Unavailable.
    pub(super) default_down: Mutex<bool>,
    /// The repositories `public_read` answers true for.
    pub(super) public: Mutex<Vec<String>>,
    /// The `(repository, user)` pairs `others_may_review` answers false for.
    pub(super) alone: Mutex<Vec<(String, String)>>,
    /// What it answers instead, and whether it never answers.
    pub(super) others_failure: Mutex<Option<fn() -> Error>>,
    pub(super) others_hang: Mutex<bool>,
    /// The repositories it was asked about.
    pub(super) others_calls: Mutex<Vec<String>>,
    /// `(head, stop_at, candidates)` of each answered `merged_heads`.
    pub(super) calls: Mutex<Vec<(String, String, usize)>>,
    /// `(entered, release)` pairs: each `merged_heads` call takes the first, signals `entered` and
    /// waits for `release`.
    pub(super) gates: Mutex<std::collections::VecDeque<(Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>)>>,
    /// The branches `branch_head` was asked for.
    pub(super) head_calls: Mutex<Vec<String>>,
    /// `branch_head` calls running now, and the most at once.
    pub(super) heads_in_flight: Mutex<(usize, usize)>,
    /// Taken by the next `branch_head`, which then answers what it read, but only once released.
    pub(super) head_gate: Mutex<Option<(Arc<Notify>, Arc<Notify>)>>,
    /// The branches `archive_branch` deleted; `branch_head` answers them as unknown.
    pub(super) archived: Mutex<Vec<String>>,
    /// What `archive_branch` does for a branch instead of deleting it at the expected head.
    pub(super) archive_scripts: Mutex<HashMap<String, ArchiveScript>>,
    /// `(branch, expected_head)` of each `archive_branch`.
    pub(super) archive_calls: Mutex<Vec<(String, String)>>,
}

pub(super) fn head_of(branch: &str) -> String {
    branch.repeat(2)
}

#[async_trait]
impl Revisions for FakeLore {
    async fn branch_head(&self, repository: String, branch: String) -> Result<BranchHead, Error> {
        self.head_calls.lock().unwrap().push(branch.clone());
        {
            let mut running = self.heads_in_flight.lock().unwrap();
            running.0 += 1;
            running.1 = running.1.max(running.0);
        }
        tokio::task::yield_now().await;
        self.heads_in_flight.lock().unwrap().0 -= 1;
        let repositories = self.repositories.lock().unwrap().clone();
        if *self.unavailable.lock().unwrap() || !(repositories.is_empty() || repositories.contains(&repository)) {
            return Err(Error::unavailable("fake lorehub down"));
        }
        if let Some(failure) = *self.head_failure.lock().unwrap() {
            return Err(failure());
        }
        if self.unknown.lock().unwrap().contains(&branch) || self.archived.lock().unwrap().contains(&branch) {
            return Err(Error::not_found(UNKNOWN_BRANCH));
        }
        if self.no_head.lock().unwrap().contains(&branch) {
            return Err(Error::not_found(NO_HEAD));
        }
        let head = self
            .heads
            .lock()
            .unwrap()
            .get(&branch)
            .cloned()
            .unwrap_or_else(|| head_of(&branch));
        let name = self
            .names
            .lock()
            .unwrap()
            .get(&branch)
            .cloned()
            .unwrap_or_else(|| format!("branch-{branch}"));
        let gate = self.head_gate.lock().unwrap().take();
        if let Some((entered, release)) = gate {
            entered.notify_one();
            release.notified().await;
        }
        Ok(BranchHead { name, head })
    }

    async fn default_branch(&self, repository: String) -> Result<Option<DefaultBranch>, Error> {
        let repositories = self.repositories.lock().unwrap().clone();
        if *self.unavailable.lock().unwrap() || !(repositories.is_empty() || repositories.contains(&repository)) {
            return Err(Error::unavailable("fake lorehub down"));
        }
        if *self.default_down.lock().unwrap() {
            return Err(Error::unavailable("fake lorehub: default_branch down"));
        }
        let branch = self.defaults.lock().unwrap().get(&repository).cloned();
        Ok(branch.map(|branch| DefaultBranch {
            name: format!("branch-{branch}"),
            branch,
        }))
    }

    async fn public_read(&self, repository: String) -> Result<bool, Error> {
        if *self.unavailable.lock().unwrap() {
            return Err(Error::unavailable("fake lorehub down"));
        }
        Ok(self.public.lock().unwrap().contains(&repository))
    }

    async fn others_may_review(&self, repository: String, user: String) -> Result<bool, Error> {
        self.others_calls.lock().unwrap().push(repository.clone());
        if *self.others_hang.lock().unwrap() {
            return std::future::pending().await;
        }
        if let Some(failure) = *self.others_failure.lock().unwrap() {
            return Err(failure());
        }
        Ok(!self.alone.lock().unwrap().contains(&(repository, user)))
    }

    async fn touched_patterns(
        &self,
        repository: String,
        target_head: String,
        source_head: String,
        patterns: Vec<String>,
    ) -> Result<TouchedPatterns, Error> {
        if *self.unavailable.lock().unwrap() || !self.repositories.lock().unwrap().contains(&repository) {
            return Err(Error::unavailable("fake lorehub down"));
        }
        self.touched_calls
            .lock()
            .unwrap()
            .push((target_head.clone(), source_head.clone(), patterns.clone()));
        let failure = *self.touched_failure.lock().unwrap();
        let failure = failure.or(self.unreadable.lock().unwrap().get(&source_head).copied());
        let diff = self.diffs.lock().unwrap().get(&(target_head, source_head)).cloned();
        let mut touched = vec![PatternTouch::default(); patterns.len()];
        let compiled = Patterns::compile(&patterns, Case::Insensitive).unwrap();
        for path in diff.unwrap_or_default() {
            for index in compiled.matches(&path) {
                touched[index].count += 1;
                touched[index].example.get_or_insert_with(|| path.clone());
            }
        }
        let gate = self.touched_gate.lock().unwrap().take();
        if let Some((entered, release)) = gate {
            entered.notify_one();
            release.notified().await;
        }
        match failure {
            Some(failure) => Err(failure()),
            None => Ok(TouchedPatterns { patterns: touched }),
        }
    }

    async fn archive_branch(
        &self,
        repository: String,
        branch: String,
        expected_head: String,
    ) -> Result<ArchiveOutcome, Error> {
        if !self.repositories.lock().unwrap().contains(&repository) {
            return Err(Error::unavailable("fake lorehub: another test's repository"));
        }
        self.archive_calls
            .lock()
            .unwrap()
            .push((branch.clone(), expected_head.clone()));
        let script = self.archive_scripts.lock().unwrap().get(&branch).cloned();
        match script {
            Some(ArchiveScript::Refuse(refusal)) => return Ok(ArchiveOutcome::Refused(refusal)),
            Some(ArchiveScript::Fail(failure)) => return Err(failure()),
            Some(ArchiveScript::LoseAnswer) => {
                self.archived.lock().unwrap().push(branch);
                return Err(Error::unavailable("fake lorehub: the answer was lost"));
            }
            Some(ArchiveScript::Hang) => return std::future::pending().await,
            Some(ArchiveScript::Gate(entered, release)) => {
                entered.notify_one();
                release.notified().await;
            }
            None => {}
        }
        let name = format!("branch-{branch}");
        let known = self.heads.lock().unwrap().get(&branch).cloned();
        let head = known.unwrap_or_else(|| head_of(&branch));
        let mut archived = self.archived.lock().unwrap();
        if archived.contains(&branch) {
            return Ok(ArchiveOutcome::AlreadyArchived { name, head: Some(head) });
        }
        if head != expected_head {
            return Ok(ArchiveOutcome::Refused(ArchiveRefusal::HeadMoved { head }));
        }
        archived.push(branch);
        Ok(ArchiveOutcome::Archived { name, head: Some(head) })
    }

    async fn merged_heads(
        &self,
        repository: String,
        head: String,
        stop_at: String,
        candidates: Vec<String>,
    ) -> Result<MergedHeads, Error> {
        if !self.repositories.lock().unwrap().contains(&repository) {
            return Err(Error::unavailable("fake lorehub: another test's repository"));
        }
        let whole = stop_at.bytes().all(|b| b == b'0');
        let below = self.histories.lock().unwrap().get(&head).cloned().unwrap_or_default();
        self.calls
            .lock()
            .unwrap()
            .push((head.clone(), stop_at, candidates.len()));
        let gate = self.gates.lock().unwrap().pop_front();
        if let Some((entered, release)) = gate {
            entered.notify_one();
            release.notified().await;
        }
        if *self.unavailable.lock().unwrap() {
            return Err(Error::unavailable("fake lorehub down"));
        }
        if let Some(failure) = *self.failure.lock().unwrap() {
            return Err(failure());
        }
        let merged = self.merged.lock().unwrap();
        let merged_list: Vec<String> = candidates
            .into_iter()
            .filter(|c| {
                if whole {
                    *c == head || below.contains(c)
                } else {
                    merged.contains(c)
                }
            })
            .collect();
        let match_map = self.matches.lock().unwrap();
        let matches = merged_list
            .iter()
            .filter_map(|h| {
                match_map.get(h).map(|mr| MergedMatch {
                    source_head: h.clone(),
                    merge_revision: mr.clone(),
                })
            })
            .collect();
        Ok(MergedHeads {
            merged: merged_list,
            matches,
            truncated: *self.truncated.lock().unwrap(),
        })
    }
}

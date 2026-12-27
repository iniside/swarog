//! lorehub's `Merges` as the review tests script it, over the branches of [`FakeLore`].

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use lorehubapi::{
    BuildMerge, BuildOutcome, BuildRefusal, BuildUpdate, BuiltMerge, Merges, PushMerge, PushOutcome, PushRefusal,
    PushUpdate,
};
use opsapi::Error;
use tokio::sync::Notify;

use super::lore_fake::{head_of, FakeLore};
use super::lore_id;

pub(super) type Gate = (Arc<Notify>, Arc<Notify>);
pub(super) type PushAnswer = fn() -> Result<PushOutcome, Error>;

/// Builds a new revision on the target's head and lands every push, unless told otherwise.
#[derive(Default)]
pub(super) struct FakeMerges {
    pub(super) lore: Arc<FakeLore>,
    /// Builds a merge whatever is asked for, as a lorehub without the squash does.
    pub(super) old: Mutex<bool>,
    /// The head a build finds instead of the branch's.
    pub(super) build_on: Mutex<Option<String>>,
    /// Lands every push and answers that nothing was heard of it.
    pub(super) lose_answer: Mutex<bool>,
    /// Answers every build instead.
    pub(super) refuse_build: Mutex<Option<BuildRefusal>>,
    /// Answers every push instead, which does not land.
    pub(super) refuse_push: Mutex<Option<PushAnswer>>,
    /// `(entered, release)`, taken by the next build or push.
    pub(super) build_gate: Mutex<Option<Gate>>,
    pub(super) push_gate: Mutex<Option<Gate>>,
    pub(super) builds: Mutex<Vec<BuildMerge>>,
    pub(super) pushes: Mutex<Vec<PushMerge>>,
    pub(super) update_builds: Mutex<Vec<BuildUpdate>>,
    pub(super) update_pushes: Mutex<Vec<PushUpdate>>,
}

pub(super) async fn pass(gate: &Mutex<Option<Gate>>) {
    let gate = gate.lock().unwrap().take();
    if let Some((entered, release)) = gate {
        entered.notify_one();
        release.notified().await;
    }
}

impl FakeMerges {
    pub(super) fn head(&self, branch: &str) -> String {
        let known = self.lore.heads.lock().unwrap().get(branch).cloned();
        known.unwrap_or_else(|| head_of(branch))
    }
}

#[async_trait]
impl Merges for FakeMerges {
    async fn build_merge(&self, merge: BuildMerge) -> Result<BuildOutcome, Error> {
        self.builds.lock().unwrap().push(merge.clone());
        pass(&self.build_gate).await;
        let found = self.build_on.lock().unwrap().clone();
        let target_head = found.unwrap_or_else(|| self.head(&merge.target_branch));
        if let Some(refusal) = self.refuse_build.lock().unwrap().clone() {
            return Ok(BuildOutcome::Refused(refusal));
        }
        Ok(BuildOutcome::Built(BuiltMerge {
            revision: format!("{}{}", lore_id(), lore_id()),
            number: 7,
            target_head,
            paths: Vec::new(),
            paths_total: 0,
            squash: merge.squash && !*self.old.lock().unwrap(),
        }))
    }

    async fn push_merge(&self, push: PushMerge) -> Result<PushOutcome, Error> {
        self.pushes.lock().unwrap().push(push.clone());
        pass(&self.push_gate).await;
        if let Some(refuse) = *self.refuse_push.lock().unwrap() {
            return refuse();
        }
        if self.head(&push.target_branch) != push.target_head {
            return Ok(PushOutcome::Refused(PushRefusal::TargetMoved));
        }
        let mut below = vec![push.target_head];
        if push.squash_of.is_none() {
            below.push(self.head(&push.source_branch));
        }
        self.lore.histories.lock().unwrap().insert(push.revision.clone(), below);
        self.lore
            .heads
            .lock()
            .unwrap()
            .insert(push.target_branch, push.revision);
        if *self.lose_answer.lock().unwrap() {
            return Ok(PushOutcome::Unanswered);
        }
        Ok(PushOutcome::Landed { number: 7 })
    }

    async fn build_update(&self, update: BuildUpdate) -> Result<BuildOutcome, Error> {
        self.update_builds.lock().unwrap().push(update.clone());
        pass(&self.build_gate).await;
        if let Some(refusal) = self.refuse_build.lock().unwrap().clone() {
            return Ok(BuildOutcome::Refused(refusal));
        }
        let head = self.head(&update.branch);
        if head != update.head {
            return Ok(BuildOutcome::Refused(BuildRefusal::SourceMoved { head }));
        }
        Ok(BuildOutcome::Built(BuiltMerge {
            revision: format!("{}{}", lore_id(), lore_id()),
            number: 7,
            target_head: head,
            paths: Vec::new(),
            paths_total: 0,
            squash: false,
        }))
    }

    async fn push_update(&self, push: PushUpdate) -> Result<PushOutcome, Error> {
        self.update_pushes.lock().unwrap().push(push.clone());
        pass(&self.push_gate).await;
        if let Some(refuse) = *self.refuse_push.lock().unwrap() {
            return refuse();
        }
        if self.head(&push.branch) != push.head {
            return Ok(PushOutcome::Refused(PushRefusal::TargetMoved));
        }
        let mut histories = self.lore.histories.lock().unwrap();
        histories.insert(push.revision.clone(), vec![push.head]);
        self.lore.heads.lock().unwrap().insert(push.branch, push.revision);
        if *self.lose_answer.lock().unwrap() {
            return Ok(PushOutcome::Unanswered);
        }
        Ok(PushOutcome::Landed { number: 7 })
    }
}

//! lorehub's `Merges` as the review tests script it, over the branches of [`FakeLore`].

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use lorehubapi::{BuildMerge, BuildOutcome, BuildRefusal, BuiltMerge, Merges, PushMerge, PushOutcome, PushRefusal};
use opsapi::Error;
use tokio::sync::Notify;

use super::lore_fake::{head_of, FakeLore};
use super::lore_id;

pub(super) type Gate = (Arc<Notify>, Arc<Notify>);
type PushAnswer = fn() -> Result<PushOutcome, Error>;

/// Builds a new revision on the target's head and lands every push, unless told otherwise.
#[derive(Default)]
pub(super) struct FakeMerges {
    pub(super) lore: Arc<FakeLore>,
    /// Answers every build instead.
    pub(super) refuse_build: Mutex<Option<BuildRefusal>>,
    /// Answers every push instead, which does not land.
    pub(super) refuse_push: Mutex<Option<PushAnswer>>,
    /// `(entered, release)`, taken by the next build or push.
    pub(super) build_gate: Mutex<Option<Gate>>,
    pub(super) push_gate: Mutex<Option<Gate>>,
    pub(super) builds: Mutex<Vec<BuildMerge>>,
    pub(super) pushes: Mutex<Vec<PushMerge>>,
}

async fn pass(gate: &Mutex<Option<Gate>>) {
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
        let target_head = self.head(&merge.target_branch);
        pass(&self.build_gate).await;
        if let Some(refusal) = self.refuse_build.lock().unwrap().clone() {
            return Ok(BuildOutcome::Refused(refusal));
        }
        Ok(BuildOutcome::Built(BuiltMerge {
            revision: format!("{}{}", lore_id(), lore_id()),
            number: 7,
            target_head,
            paths: Vec::new(),
            paths_total: 0,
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
        let below = vec![push.target_head, self.head(&push.source_branch)];
        self.lore.histories.lock().unwrap().insert(push.revision.clone(), below);
        self.lore
            .heads
            .lock()
            .unwrap()
            .insert(push.target_branch, push.revision);
        Ok(PushOutcome::Landed { number: 7 })
    }
}

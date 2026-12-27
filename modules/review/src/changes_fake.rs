//! lorehub's `Changes` as the review tests script it, over the branches of [`FakeLore`].

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use lorehubapi::{
    BuildChange, BuiltChange, ChangeOutcome, ChangeRefusal, Changes, CreateBranch, CreateOutcome, CreateRefusal,
    PushChange, PushOutcome, PushRefusal,
};
use opsapi::Error;

use super::lore_fake::{head_of, FakeLore};
use super::lore_id;
use super::merges_fake::{pass, Gate, PushAnswer};

/// A branch is there once it was created, or once `heads` of the fake lorehub names it. Creates each branch once, builds a new revision every time and lands every push, unless told otherwise.
#[derive(Default)]
pub(super) struct FakeChanges {
    pub(super) lore: Arc<FakeLore>,
    /// The name and start of each branch made.
    pub(super) made: Mutex<HashMap<String, (String, String)>>,
    /// Answers every creation instead.
    pub(super) refuse_create: Mutex<Option<CreateRefusal>>,
    /// Makes no branch and answers that nothing was heard of it.
    pub(super) no_create_answer: Mutex<bool>,
    /// Answers every build instead.
    pub(super) refuse_build: Mutex<Option<ChangeRefusal>>,
    /// Answers every push instead, which does not land.
    pub(super) refuse_push: Mutex<Option<PushAnswer>>,
    /// Lands every push and answers that nothing was heard of it.
    pub(super) lose_answer: Mutex<bool>,
    /// `(entered, release)`, taken by the next call at that point.
    pub(super) create_gate: Mutex<Option<Gate>>,
    /// The point after a branch was created.
    pub(super) created_gate: Mutex<Option<Gate>>,
    pub(super) build_gate: Mutex<Option<Gate>>,
    pub(super) push_gate: Mutex<Option<Gate>>,
    /// The point after a push landed.
    pub(super) landed_gate: Mutex<Option<Gate>>,
    pub(super) creates: Mutex<Vec<CreateBranch>>,
    pub(super) builds: Mutex<Vec<BuildChange>>,
    pub(super) pushes: Mutex<Vec<PushChange>>,
}

impl FakeChanges {
    fn head(&self, branch: &str) -> String {
        let known = self.lore.heads.lock().unwrap().get(branch).cloned();
        known.unwrap_or_else(|| head_of(branch))
    }

    /// Makes the branch unless the same one is there.
    fn make(&self, branch: &CreateBranch) -> Option<CreateRefusal> {
        let asked = (branch.name.clone(), branch.start.clone());
        let mut made = self.made.lock().unwrap();
        if let Some(there) = made.get(&branch.branch) {
            return (*there != asked).then_some(CreateRefusal::IdTaken);
        }
        if made.values().any(|(name, _)| *name == branch.name) {
            return Some(CreateRefusal::NameTaken);
        }
        made.insert(branch.branch.clone(), asked);
        let mut heads = self.lore.heads.lock().unwrap();
        heads.insert(branch.branch.clone(), branch.start.clone());
        None
    }
}

#[async_trait]
impl Changes for FakeChanges {
    async fn create_branch(&self, branch: CreateBranch) -> Result<CreateOutcome, Error> {
        self.creates.lock().unwrap().push(branch.clone());
        pass(&self.create_gate).await;
        if let Some(refusal) = self.refuse_create.lock().unwrap().clone() {
            return Ok(CreateOutcome::Refused(refusal));
        }
        if *self.no_create_answer.lock().unwrap() {
            return Ok(CreateOutcome::Unanswered);
        }
        if let Some(refusal) = self.make(&branch) {
            return Ok(CreateOutcome::Refused(refusal));
        }
        pass(&self.created_gate).await;
        Ok(CreateOutcome::Created {
            head: self.head(&branch.branch),
        })
    }

    async fn build_change(&self, change: BuildChange) -> Result<ChangeOutcome, Error> {
        self.builds.lock().unwrap().push(change.clone());
        pass(&self.build_gate).await;
        if let Some(refusal) = self.refuse_build.lock().unwrap().clone() {
            return Ok(ChangeOutcome::Refused(refusal));
        }
        let known = self.lore.heads.lock().unwrap().get(&change.branch).cloned();
        let refusal = match (known, change.parent) {
            (Some(head), _) => (head != change.head).then_some(ChangeRefusal::HeadMoved { head }),
            (None, None) => Some(ChangeRefusal::NotFound),
            (None, Some(parent)) => (self.head(&parent) != change.head).then_some(ChangeRefusal::StartNotOnParent),
        };
        if let Some(refusal) = refusal {
            return Ok(ChangeOutcome::Refused(refusal));
        }
        Ok(ChangeOutcome::Built(BuiltChange {
            revision: format!("{}{}", lore_id(), lore_id()),
            number: 7,
            paths: Vec::new(),
        }))
    }

    async fn push_change(&self, push: PushChange) -> Result<PushOutcome, Error> {
        self.pushes.lock().unwrap().push(push.clone());
        pass(&self.push_gate).await;
        if let Some(refuse) = *self.refuse_push.lock().unwrap() {
            return refuse();
        }
        let known = self.lore.heads.lock().unwrap().get(&push.branch).cloned();
        let Some(head) = known else {
            return Ok(PushOutcome::NotSent(PushRefusal::NotFound));
        };
        if head != push.revision {
            if head != push.head {
                return Ok(PushOutcome::Refused(PushRefusal::TargetMoved));
            }
            let mut histories = self.lore.histories.lock().unwrap();
            histories.insert(push.revision.clone(), vec![push.head]);
            self.lore.heads.lock().unwrap().insert(push.branch, push.revision);
        }
        pass(&self.landed_gate).await;
        if *self.lose_answer.lock().unwrap() {
            return Ok(PushOutcome::Unanswered);
        }
        Ok(PushOutcome::Landed { number: 7 })
    }
}

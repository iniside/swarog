//! Creating a branch on loreserver, as the `lore` CLI has it made by a branch's first push.

use std::future::Future;

use lore_base::runtime::LORE_CONTEXT;
use lore_base::types::BranchPoint;
use lore_revision::branch;
use lore_transport::BranchRecord;

use crate::{error, Branch, Error, Repository};

/// A branch to create.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewBranch {
    /// New and chosen by the caller, who repeats a call that got no clear answer with the same one.
    pub id: [u8; 16],
    pub name: String,
    /// The parent, with the revision of it to start at. That the revision is one of the parent's is for
    /// the caller to know.
    pub from: Branch,
    /// The id loreserver knows the person by, recorded as the branch's creator.
    pub person: String,
}

#[derive(Debug, thiserror::Error)]
pub enum CreateError {
    /// Lore takes no such name: it is empty, over 1000 bytes or reads as a branch id. Or the id is zero.
    #[error("{0}")]
    Invalid(String),
    /// A live branch with another id has the name.
    #[error("the branch name is taken")]
    NameTaken,
    /// The id is of a branch with another name, start or creator, or of a deleted one.
    #[error("the branch id is taken")]
    IdTaken,
    /// No branch can start there.
    #[error("no branch can start there: {0}")]
    Start(String),
    /// The token does not carry the right to create a branch.
    #[error("no right to create a branch: {0}")]
    NotAllowed(String),
    /// The branch may be there or may still come: the same call again tells.
    #[error("no clear answer to the new branch: {0}")]
    Unanswered(Error),
    /// Nothing was sent.
    #[error(transparent)]
    Failed(#[from] Error),
}

impl Repository {
    /// Creates `new`, or finds that an earlier call did, and answers it with the head it has now: the
    /// start, unless something was pushed since. Unlike the CLI it makes no branch in a linked repository.
    /// Dropping the future leaves it open whether the branch is made.
    pub async fn create_branch(&self, new: &NewBranch) -> Result<Branch, CreateError> {
        LORE_CONTEXT
            .scope(self.context.clone(), Box::pin(self.create(new)))
            .await
    }

    async fn create(&self, new: &NewBranch) -> Result<Branch, CreateError> {
        branch::check_create_arguments(new.id.into(), &new.name).map_err(|e| CreateError::Invalid(e.to_string()))?;
        // First, because loreserver would restore a deleted branch under this id.
        if let Some(held) = whole(|| self.record(Some(new.id), None)).await? {
            return new.made(held);
        }
        let start = |why: &str| CreateError::Start(why.to_owned());
        if new.from.head == [0; 32] {
            return Err(start("the branch has no revision yet"));
        }
        let parent = match self.record(Some(new.from.id), None).await? {
            Some(parent) if !parent.deleted => parent,
            _ => return Err(start("there is no such branch")),
        };
        if parent.category == branch::personal_category() {
            return Err(start("the branch is a personal one"));
        }
        self.state(new.from.head.into()).await?;
        let mut stack = vec![new.start()];
        stack.extend(parent.stack);
        let remote = self.remote_revisions().await?;
        let category = branch::default_category();
        let created = remote.branch_create(new.id.into(), &new.name, category, &new.person, &stack, None);
        let e = match created.await {
            Ok(made) => return new.made(made),
            Err(e) => e,
        };
        // loreserver names no reason in a form Lore's crates hand on, and a lost connection sends the call
        // again, so an error may stand for a branch that is there.
        let looking = async {
            let own = whole(|| self.record(Some(new.id), None)).await?;
            Ok((own, self.record(None, Some(&new.name)).await?))
        };
        let refused = e.is_not_authorized() || e.is_not_authenticated();
        let e = error(e, &self.token);
        match looking.await {
            Ok((own, named)) => match new.found(own, named) {
                Some(found) => found,
                None if refused => Err(CreateError::NotAllowed(e.to_string())),
                None => Err(CreateError::Unanswered(e)),
            },
            Err(e) => Err(CreateError::Unanswered(e)),
        }
    }

    /// The branch with this id, live or deleted, or the live one with this name.
    async fn record(&self, id: Option<[u8; 16]>, name: Option<&str>) -> Result<Option<BranchRecord>, Error> {
        let revisions = self.remote_revisions().await?;
        match revisions.branch_query(id.map(Into::into), name).await {
            Ok(record) => Ok(Some(record)),
            Err(e) if e.is_not_found() => Ok(None),
            Err(e) => Err(error(e, &self.token)),
        }
    }
}

/// What `read` answers for a branch id. loreserver looks at the name first and at the head after it, so a branch
/// made in between reads as a deleted one with a head: such an answer is asked for once more.
pub(crate) async fn whole<F>(read: impl Fn() -> F) -> Result<Option<BranchRecord>, Error>
where
    F: Future<Output = Result<Option<BranchRecord>, Error>>,
{
    match read().await? {
        Some(held) if held.deleted && !held.latest.is_zero() => read().await,
        held => Ok(held),
    }
}

impl NewBranch {
    fn start(&self) -> BranchPoint {
        BranchPoint {
            branch: self.from.id.into(),
            revision: self.from.head.into(),
        }
    }

    /// What the branch with this id and, read after it, the one with this name say of a create that failed. The
    /// create may have ended between the two.
    pub(crate) fn found(
        &self,
        own: Option<BranchRecord>,
        named: Option<BranchRecord>,
    ) -> Option<Result<Branch, CreateError>> {
        match (own, named) {
            (Some(own), _) => Some(self.made(own)),
            (None, Some(named)) if named.id == self.id.into() => Some(self.made(named)),
            (None, Some(_)) => Some(Err(CreateError::NameTaken)),
            (None, None) => None,
        }
    }

    /// `held`, which has the id asked for, as this branch.
    fn made(&self, held: BranchRecord) -> Result<Branch, CreateError> {
        let same = held.name == self.name && held.creator == self.person && held.stack.first() == Some(&self.start());
        if !same {
            return Err(CreateError::IdTaken);
        }
        // loreserver stores the head last, and until the name is claimed it calls the branch deleted.
        if held.latest.is_zero() {
            return Err(CreateError::Unanswered(Error::Unavailable(
                "loreserver has not finished the branch".to_owned(),
            )));
        }
        if held.deleted {
            return Err(CreateError::IdTaken);
        }
        Ok(Branch {
            id: self.id,
            head: held.latest.into(),
        })
    }
}

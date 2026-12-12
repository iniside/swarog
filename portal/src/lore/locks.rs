//! A repository's file locks as loreserver keeps them (`urc.lock.LockService`): the locks of a
//! repository, of one branch, or of one path on a branch (`Query`, which checks no action), taking
//! a lock (`Lock`, which needs write) and releasing one (`Unlock`, which needs write, and owner or
//! admin for another user's lock). Each call carries the repository's partition and token and is
//! bounded and mapped like the rest of the client (D5b, D6).
//!
//! A lock's resource is built as Lore's CLI builds it (`lore-revision`'s
//! `assemble_resource_for_path`, called with the relative path): the branch id, the blake3 hash of
//! the path's bytes and the path itself as the description. The lore bridge keeps that description
//! as a lock's path, so the path the pages show and the one sent here are one form. Paths arrive
//! here as the pages route them; a leading `/` is dropped, as Lore's relative paths have none.

use lore_wire::lore::model::v1::Branch;
use lore_wire::urc::lock::lock_service_client::LockServiceClient;
use lore_wire::urc::lock::{Lock, LockRequest, QueryRequest, Resource, UnlockRequest};
use tonic::codegen::Bytes;

use super::{Listing, Lore, LoreError, RepositoryId};

/// `path` as Lore keeps a lock's description: no leading `/`.
pub(crate) fn lock_path(path: &str) -> &str {
    path.trim_start_matches('/')
}

/// The resource of `path` on the branch with id `branch`, as Lore's CLI builds it: the blake3 hash
/// of the path's bytes, the path as the description.
pub(crate) fn resource(branch: Bytes, path: &str) -> Resource {
    let path = lock_path(path);
    let hash = Bytes::copy_from_slice(blake3::hash(path.as_bytes()).as_bytes());
    Resource { branch, hash, description: path.to_string() }
}

/// The id of the branch named `name` in `branches`, the repository's branch listing; a name not
/// there is not found.
pub(crate) fn branch_named(branches: &Listing<Branch>, name: &str) -> Result<Bytes, LoreError> {
    match branches.entries.iter().find(|branch| branch.name == name) {
        Some(branch) => Ok(branch.id.clone()),
        None => {
            tracing::warn!("no branch named {name:?} in the repository's branch listing");
            Err(LoreError::NotFound)
        }
    }
}

/// Whether the user `user_id` holds `lock`: the owner id against theirs, compared as
/// [`crate::gateway::is_mine`] compares a bridge lock's, never `Query`'s exact owner match.
pub(crate) fn holds(lock: &Lock, user_id: &str) -> bool {
    crate::gateway::owned_by(&lock.owner, user_id)
}

impl Lore {
    /// The locks of `repository` `Query` answers: on the branch with id `branch` when given, of the
    /// path `description` when given (exact, after [`lock_path`]).
    pub(crate) async fn locks(
        &self,
        repository: &RepositoryId,
        token: &str,
        branch: Option<Bytes>,
        description: Option<&str>,
    ) -> Result<Vec<Lock>, LoreError> {
        let message =
            QueryRequest { branch, owner: None, description: description.map(|path| lock_path(path).to_string()) };
        let request = self.request(message, Some(repository), token)?;
        let mut client = LockServiceClient::new(self.channel.clone());
        self.bounded(async move { Ok(client.query(request).await?.into_inner().result) }).await
    }

    /// Takes the lock of `path` on the branch with id `branch` for the token's user; the locks
    /// loreserver created.
    pub(crate) async fn lock(
        &self,
        repository: &RepositoryId,
        token: &str,
        branch: Bytes,
        path: &str,
    ) -> Result<Vec<Lock>, LoreError> {
        let message = LockRequest { resources: vec![resource(branch, path)] };
        let request = self.request(message, Some(repository), token)?;
        let mut client = LockServiceClient::new(self.channel.clone());
        self.bounded(async move { Ok(client.lock(request).await?.into_inner().locks) }).await
    }

    /// Releases the lock of `path` on the branch with id `branch`: `Query` by branch and path, then
    /// `Unlock` of the resources it answered, as loreserver keeps them. The resources released;
    /// none when no lock was held, and then no `Unlock` is sent.
    pub(crate) async fn release(
        &self,
        repository: &RepositoryId,
        token: &str,
        branch: Bytes,
        path: &str,
    ) -> Result<Vec<Resource>, LoreError> {
        let held = self.locks(repository, token, Some(branch), Some(path)).await?;
        let resources: Vec<Resource> = held.into_iter().filter_map(|lock| lock.resource).collect();
        if resources.is_empty() {
            return Ok(Vec::new());
        }
        let request = self.request(UnlockRequest { resources }, Some(repository), token)?;
        let mut client = LockServiceClient::new(self.channel.clone());
        self.bounded(async move { Ok(client.unlock(request).await?.into_inner().resources) }).await
    }
}

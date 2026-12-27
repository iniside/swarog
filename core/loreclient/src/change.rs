//! Building a revision that changes files of a branch head, without a working copy. As for a merge, the
//! revision and what is new in it are on loreserver when it is answered, and no branch holds it yet.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::Arc;

use lore_base::runtime::LORE_CONTEXT;
use lore_base::types::{Address, Context, Hash};
use lore_revision::instance::InstanceId;
use lore_revision::metadata::{self, Metadata};
use lore_revision::node::{validate_node_name_for_store, Node, NodeFlags, NodeID, ROOT_NODE};
use lore_revision::state::{Content, LevelMark, State, StateError};
use lore_revision::{commit, immutable};
use lore_storage::hash::hash_string;

use crate::stored::Stated;
use crate::{compare, context_of, error, failure, Branch, Built, Error, Repository, STORED_CHECK_WITHIN};

/// Files to change on a branch head. The head is taken as given, not read again.
#[derive(Clone, Debug)]
pub struct Change {
    pub branch: Branch,
    /// The id loreserver knows the person by, recorded as author and committer.
    pub person: String,
    pub message: String,
    /// Each path at most once, in any spelling of its case.
    pub files: Vec<FileChange>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileChange {
    /// From the root of the repository, with `/` between the names, which are taken as they are spelled.
    pub path: String,
    pub action: Action,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    /// A new file, with the folders of its path that do not exist yet.
    Add(Contents),
    /// Other content for a file, which keeps its id, mode and metadata.
    Replace(Contents),
    /// Deletes a file; its folder stays, also when it is left empty.
    Delete,
}

#[derive(Clone, PartialEq, Eq)]
pub enum Contents {
    Bytes(Vec<u8>),
    /// Content loreserver already holds in this repository, cut as Lore's CLI cuts a file. [`Repository::build_change`]
    /// asks loreserver whether it is there whole and has this size.
    Stored {
        hash: [u8; 32],
        /// The id of the file it was stored for: the replaced file's own, or a new random one for a file to add. That no
        /// other file of the tree has the new one is **not checked**: Lore keeps no index of ids, so it would take a read
        /// of the whole tree. Whoever may write can give a file such an id with the CLI too.
        file: [u8; 16],
        size: u64,
    },
}

impl std::fmt::Debug for Contents {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Contents::Bytes(bytes) => write!(f, "Bytes({})", bytes.len()),
            Contents::Stored { hash, size, .. } => write!(f, "Stored({}, {size})", Hash::from(*hash)),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ChangeError {
    /// Every file already is as the change would make it.
    #[error("the change changes nothing")]
    NothingToChange,
    /// This process builds as many revisions as it may at once; the same call may succeed a moment later.
    #[error("too many revisions are being built")]
    Busy,
    /// loreserver did not describe the stored contents within [`STORED_CHECK_WITHIN`].
    #[error("the stored contents took too long to check")]
    TooSlow,
    /// Every path that cannot be changed as asked, in the order of the change and never empty.
    #[error("{} paths cannot be changed", .0.len())]
    Refused(Vec<Refusal>),
    #[error(transparent)]
    Failed(#[from] Error),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refusal {
    pub path: String,
    pub reason: Reason,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reason {
    /// A name of the path is empty, reserved or one Lore does not take.
    Name,
    /// The change would add this name, which Windows cannot hold: a device's such as `CON` or `nul.txt`, or one with a
    /// control character or any of `< > : " | ? *`. A dot or a space at the end and a `\` are a [`Reason::Name`].
    Windows(String),
    /// The path is a link to another repository or lies under one.
    Link,
    /// There is no such file.
    Missing,
    /// The file to add is there already.
    Exists,
    /// Something is there under this path, whose spelling differs only in case.
    OtherCase(String),
    /// The path is a folder.
    Folder,
    /// This part of the path is a file, so nothing can be inside it.
    InsideFile(String),
    /// The change names the path more than once.
    Repeated,
    /// The stored content belongs to another file than the one it replaces, or its hash and size contradict each other.
    Content,
    /// The new id of the stored content is zero, or another file of the change has it.
    FileId,
    /// loreserver holds no such content for this file in this repository.
    NotStored,
    /// A fragment of the stored content is not there, or is not the one its list tells of.
    Incomplete,
    /// The stored content has another size than stated.
    OtherSize,
    /// The stored content is cut into other fragments than Lore's CLI makes of a file.
    Cut,
}

/// What stands at a path.
pub(crate) enum Place {
    File(NodeID, Node),
    /// Nothing; the folder that is there, and how many names of the path lead to it.
    Free(NodeID, usize),
}

pub(crate) enum Placing {
    Refused(Reason),
    Failed(Error),
}

impl From<Error> for Placing {
    fn from(e: Error) -> Placing {
        Placing::Failed(e)
    }
}

/// A file whose content is still to be set.
struct Filling<'a> {
    /// Its place in the change.
    at: usize,
    path: &'a str,
    id: NodeID,
    node: Node,
    contents: &'a Contents,
}

impl Repository {
    /// Builds and uploads a revision on `change.branch.head` with the files changed. A refused change
    /// uploads nothing. Stored contents are checked first, for up to [`STORED_CHECK_WITHIN`]. Dropping the future stops it; what was uploaded by then stays on loreserver, held
    /// by no branch.
    pub async fn build_change(&self, change: &Change) -> Result<Built, ChangeError> {
        let _permit = compare::permit(&compare::BUILDING)
            .await
            .map_err(|_| ChangeError::Busy)?;
        // Boxed: Lore's futures are large, and the caller's would carry them.
        LORE_CONTEXT
            .scope(self.context.clone(), Box::pin(self.change(change)))
            .await
    }

    pub(crate) async fn change(&self, change: &Change) -> Result<Built, ChangeError> {
        let lore = &self.lore;
        let tree = self.state(change.branch.head.into()).await?;
        let mut paths = BTreeSet::new();
        let mut refused = BTreeMap::new();
        let mut filling = Vec::new();
        let mut named = HashSet::new();
        // The ids of the files that are there and that the change names.
        let mut held = HashSet::new();
        for (at, FileChange { path, action }) in change.files.iter().enumerate() {
            let placed = if named.insert(path.to_lowercase()) {
                self.place(&tree, at, path, action, &mut paths, &mut held).await
            } else {
                Err(Placing::Refused(Reason::Repeated))
            };
            match placed {
                Ok(file) => filling.extend(file),
                Err(Placing::Failed(e)) => return Err(e.into()),
                Err(Placing::Refused(reason)) => {
                    refused.insert(at, reason);
                }
            }
        }
        let mut given = HashSet::new();
        let mut stated = Vec::new();
        for file in &filling {
            let Contents::Stored { hash, size, .. } = file.contents else {
                continue;
            };
            let id = file.node.address.context;
            let added = paths.contains(file.path);
            if added && (held.contains(&id) || !given.insert(id)) {
                refused.insert(file.at, Reason::FileId);
            } else if *size > 0 {
                stated.push(Stated {
                    at: file.at,
                    address: address(*hash, id),
                    size: *size,
                });
            }
        }
        if !stated.is_empty() {
            let checking = tokio::time::timeout(STORED_CHECK_WITHIN, self.unfit(&stated));
            refused.extend(checking.await.map_err(|_| ChangeError::TooSlow)??);
        }
        if !refused.is_empty() {
            let refusal = |(at, reason): (usize, Reason)| Refusal {
                path: change.files[at].path.clone(),
                reason,
            };
            return Err(ChangeError::Refused(refused.into_iter().map(refusal).collect()));
        }
        for file in filling {
            let (address, size) = self.contents(file.contents, file.node.address.context).await?;
            // An added file is a change even when it is empty.
            if (address, size) == (file.node.address, file.node.size) && !paths.contains(file.path) {
                continue;
            }
            let content = Content {
                mode: file.node.mode,
                size,
                address,
            };
            tree.node_modify_staged(lore, file.id, &content)
                .await
                .map_err(|e| failure!(self, "a changed file", e))?;
            paths.insert(file.path.to_owned());
        }
        if paths.is_empty() {
            return Err(ChangeError::NothingToChange);
        }
        Ok(self.commit_tree(change, tree, paths.into_iter().collect()).await?)
    }

    /// Commits what is staged in `tree` on the head it was read from and uploads it.
    pub(crate) async fn commit_tree(
        &self,
        change: &Change,
        tree: Arc<State>,
        paths: Vec<String>,
    ) -> Result<Built, Error> {
        let head = Hash::from(change.branch.head);
        let metadata = revision_metadata(change).map_err(|e| failure!(self, "the revision's metadata", e))?;
        // Lore's commit moves the branch in the context's own store and refuses one that stands elsewhere,
        // so each build gets a store in which the branch stands nowhere.
        let remote = self.lore.remote().await.map_err(|e| error(e, &self.token))?;
        let own = context_of(remote, self.lore.id, self.lore.immutable_store())
            .await
            .map_err(|e| self.io(&e))?;
        let own = Arc::new(own);
        let token = own
            .try_write_token()
            .ok_or_else(|| Error::Unavailable("no write token".to_owned()))?;
        let branch = change.branch.id.into();
        let revision = commit::commit_in_memory_revision(
            own.clone(),
            token,
            tree.clone(),
            metadata,
            head,
            Hash::default(),
            branch,
        )
        .await
        .map_err(|e| failure!(self, "the revision", e.error))?;
        self.upload(self.state(head).await?, tree.clone()).await?;
        Ok(Built {
            revision: revision.into(),
            number: tree.revision_number(),
            onto: change.branch.head,
            paths,
        })
    }

    /// Does `action` in `tree`, but for the content of a file, which it answers. What it makes or
    /// deletes goes into `paths`, the id of a file that is there into `held`.
    async fn place<'a>(
        &self,
        tree: &Arc<State>,
        at: usize,
        path: &'a str,
        action: &'a Action,
        paths: &mut BTreeSet<String>,
        held: &mut HashSet<Context>,
    ) -> Result<Option<Filling<'a>>, Placing> {
        let lore = &self.lore;
        let names: Vec<&str> = path.split('/').collect();
        if names.iter().any(|name| validate_node_name_for_store(name).is_err()) {
            return Err(Placing::Refused(Reason::Name));
        }
        let (id, node, contents) = match (action, self.find(tree, &names).await?) {
            (Action::Add(_), Place::File(..)) => return Err(Placing::Refused(Reason::Exists)),
            (Action::Replace(_) | Action::Delete, Place::Free(..)) => return Err(Placing::Refused(Reason::Missing)),
            (Action::Delete, Place::File(id, node)) => {
                let marked = tree
                    .node_delete_level(lore, id, node.parent)
                    .await
                    .map_err(|e| failure!(self, "a deleted file", e))?;
                if !matches!(marked, LevelMark::Marked(_)) {
                    return Err(Error::Unavailable(format!("{path} was not deleted: {marked:?}")).into());
                }
                paths.insert(path.to_owned());
                held.insert(node.address.context);
                return Ok(None);
            }
            (Action::Replace(contents), Place::File(id, node)) => {
                if !fits(contents, Some(node.address.context)) {
                    return Err(Placing::Refused(Reason::Content));
                }
                held.insert(node.address.context);
                (id, node, contents)
            }
            (Action::Add(contents), Place::Free(mut folder, mut known)) => {
                if let Some(name) = names[known..].iter().find(|name| !windows_holds(name)) {
                    return Err(Placing::Refused(Reason::Windows((*name).to_owned())));
                }
                if matches!(contents, Contents::Stored { file, .. } if Context::from(*file).is_zero()) {
                    return Err(Placing::Refused(Reason::FileId));
                }
                if !fits(contents, None) {
                    return Err(Placing::Refused(Reason::Content));
                }
                while known + 1 < names.len() {
                    folder = self.add(tree, folder, names[known], Node::default()).await?;
                    known += 1;
                    paths.insert(names[..known].join("/"));
                }
                let file = match contents {
                    Contents::Stored { file, .. } => Context::from(*file),
                    // The time-ordered id Lore gives a new file, which it makes in no public function of its own.
                    Contents::Bytes(_) => Context::from(*InstanceId::generate().data()),
                };
                let node = Node {
                    flags: NodeFlags::File.bits(),
                    address: Address {
                        hash: Hash::default(),
                        context: file,
                    },
                    ..Default::default()
                };
                let id = self.add(tree, folder, names[known], node).await?;
                paths.insert(path.to_owned());
                (id, node, contents)
            }
        };
        Ok(Some(Filling {
            at,
            path,
            id,
            node,
            contents,
        }))
    }

    async fn add(&self, tree: &Arc<State>, folder: NodeID, name: &str, mut node: Node) -> Result<NodeID, Error> {
        node.name_hash = hash_string(name);
        tree.node_add_staged(self.lore.clone(), folder, node, name)
            .await
            .map_err(|e| failure!(self, "an added file", e))
    }

    /// Follows `names` from the root. Lore finds a name in any case, so one spelled otherwise is refused
    /// rather than taken for the same or for another.
    pub(crate) async fn find(&self, tree: &Arc<State>, names: &[&str]) -> Result<Place, Placing> {
        let lore = &self.lore;
        let read = |e: StateError| failure!(self, "a path", e);
        let mut folder = ROOT_NODE;
        for (at, name) in names.iter().enumerate() {
            let found = tree.find_live_subnode_if_present(lore.clone(), folder, hash_string(name));
            let Some((id, _)) = found.await.map_err(read)? else {
                return Ok(Place::Free(folder, at));
            };
            let upto = |last: &str| [&names[..at], &[last]].concat().join("/");
            let held = tree.node_name_clone(lore.clone(), id).await.map_err(read)?;
            if held != *name {
                return Err(Placing::Refused(Reason::OtherCase(upto(&held))));
            }
            let node = tree.node(lore.clone(), id).await.map_err(read)?;
            let last = at + 1 == names.len();
            if node.is_link() {
                return Err(Placing::Refused(Reason::Link));
            }
            match (node.is_file(), last) {
                (true, true) => return Ok(Place::File(id, node)),
                (true, false) => return Err(Placing::Refused(Reason::InsideFile(upto(name)))),
                (false, true) => return Err(Placing::Refused(Reason::Folder)),
                (false, false) => folder = id,
            }
        }
        Err(Placing::Refused(Reason::Name))
    }

    /// The address and size of `contents` as the content of `file`, written where they are bytes.
    async fn contents(&self, contents: &Contents, file: Context) -> Result<(Address, u64), Error> {
        let bytes = match contents {
            Contents::Stored { hash, size, .. } => return Ok((address(*hash, file), *size)),
            // As Lore records an empty file: the zero hash, which names nothing stored.
            Contents::Bytes(bytes) if bytes.is_empty() => return Ok((address([0; 32], file), 0)),
            Contents::Bytes(bytes) => bytes,
        };
        let options = immutable::write_options_from_repository(self.lore.clone());
        let written = immutable::write_borrowed(self.lore.clone(), file, bytes, options)
            .await
            .map_err(|e| failure!(self, "a file's content", e))?;
        Ok((written, bytes.len() as u64))
    }
}

/// Whether Windows can hold a file called `name`, which Lore takes: it refuses a dot or a space at the end and `\` itself.
fn windows_holds(name: &str) -> bool {
    const DEVICES: [&str; 6] = ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"];
    if name.contains(|c: char| c.is_control() || r#"<>:"|?*"#.contains(c)) {
        return false;
    }
    let stem = name.split('.').next().unwrap_or(name).trim_end().to_ascii_uppercase();
    // Windows takes the superscripts for digits too.
    let port = ["COM", "LPT"].iter().find_map(|port| stem.strip_prefix(port));
    let port = port.is_some_and(|rest| rest.chars().count() == 1 && rest.contains(|c| "123456789¹²³".contains(c)));
    !port && !DEVICES.contains(&stem.as_str())
}

fn address(hash: [u8; 32], context: Context) -> Address {
    Address {
        hash: hash.into(),
        context,
    }
}

/// Whether `contents` can be those of `file`, or of a new file.
fn fits(contents: &Contents, file: Option<Context>) -> bool {
    match contents {
        Contents::Bytes(_) => true,
        Contents::Stored { hash, file: of, size } => {
            let of = Context::from(*of);
            file.is_none_or(|file| file == of) && Hash::from(*hash).is_zero() == (*size == 0)
        }
    }
}

/// Lore's commit adds the branch and the time.
fn revision_metadata(change: &Change) -> Result<Metadata, metadata::MetadataError> {
    let mut metadata = Metadata::new();
    metadata.set_string(metadata::MESSAGE, &change.message)?;
    for key in [metadata::CREATED_BY, metadata::COMMITTED_BY] {
        metadata.set_string(key, &change.person)?;
    }
    Ok(metadata)
}

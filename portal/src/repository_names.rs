//! The repository a page names: lorehub keeps each as a 32-hex id, the pages show its name, never the id.

use std::collections::{BTreeSet, HashMap};
use std::time::Instant;

use futures::stream::{self, StreamExt as _};

use crate::browse_pages::COUNT_BUDGET;
use crate::gateway::{Lock, OpError};
use crate::lore::browse::{BrowseError, Repo};
use crate::lore::RepositoryId;
use crate::read_budget;
use crate::session::Session;
use crate::Portal;

/// What a page shows for a repository whose name it could not read.
pub(crate) const UNKNOWN_REPOSITORY: &str = "unknown repository";

/// The most by-id name reads [`Names::complete`] runs at once, and for one page; a name past the latter stays
/// [`UNKNOWN_REPOSITORY`].
const NAME_READS_AT_ONCE: usize = 8;
const NAME_READS_PER_PAGE: usize = 50;

/// The repository names the first `lorehub.list` page holds, by id, whether the list goes on past it, and whether
/// reading it failed.
#[derive(Default)]
pub(crate) struct Names {
    pub(crate) by_id: HashMap<String, String>,
    pub(crate) more: bool,
    pub(crate) failed: bool,
}

impl Names {
    /// Repository `id`'s name, else [`UNKNOWN_REPOSITORY`].
    pub(crate) fn name_of(&self, id: &str) -> String {
        name_of(&self.by_id, id)
    }

    /// Reads the names of `ids` the first page does not hold, each repository once and by id (`RepositoryGet` through
    /// [`Repo::record`]), all under one [`COUNT_BUDGET`] deadline: the user's list names only their own grants, and a
    /// watched public repository they have none on opens with the anonymous client's token. A repository neither may
    /// read is an answer and stays [`UNKNOWN_REPOSITORY`]; a read that fails or runs past the deadline leaves its name
    /// out and marks the page partial. A failed list reads nothing more.
    pub(crate) async fn complete<'i>(
        &mut self,
        portal: &Portal,
        session: &Session,
        ids: impl IntoIterator<Item = &'i str>,
    ) {
        if self.failed {
            return;
        }
        let missing: BTreeSet<&str> = ids
            .into_iter()
            .filter(|id| !id.is_empty() && !self.by_id.contains_key(*id))
            .collect();
        let deadline = tokio::time::Instant::now() + COUNT_BUDGET;
        // Collected first: a lazy iterator held across the awaits would make the handler not Send.
        let reads: Vec<_> = missing
            .into_iter()
            .take(NAME_READS_PER_PAGE)
            .filter_map(|id| {
                RepositoryId::parse(id).map(|parsed| name_by_id(portal, session, id.to_string(), parsed, deadline))
            })
            .collect();
        let named: Vec<(String, Option<String>)> =
            stream::iter(reads).buffer_unordered(NAME_READS_AT_ONCE).collect().await;
        self.by_id
            .extend(named.into_iter().filter_map(|(id, name)| name.map(|name| (id, name))));
    }
}

/// Repository `id`'s name read by id by `deadline`; none when the user may not read it (an answer) or when the read
/// fails or runs late, which marks the page partial.
async fn name_by_id(
    portal: &Portal,
    session: &Session,
    id: String,
    parsed: RepositoryId,
    deadline: tokio::time::Instant,
) -> (String, Option<String>) {
    let what = format!("the name of repository {id}");
    let named = async {
        let record = async {
            Repo::open(portal, Some(session), parsed, Instant::now())
                .await?
                .record()
                .await
        };
        match record.await {
            Ok(listed) => Ok(Some(listed.name)),
            Err(BrowseError::NotFound) => Ok(None),
            Err(error) => Err(error),
        }
    };
    let name = read_budget::by(deadline, &what, named).await.flatten();
    (id, name)
}

/// The names `gateway.repository_names` read and the "6 repositories" line of their count ("6+" when the list goes on
/// past its first page); no names and no line when the read failed, which marks the page partial as the names of
/// `whose`.
pub(crate) fn readable(read: Result<(HashMap<String, String>, bool), OpError>, whose: &str) -> (Names, Option<String>) {
    match read {
        Ok((by_id, more)) => {
            let count = by_id.len();
            let noun = if count == 1 && !more {
                "repository"
            } else {
                "repositories"
            };
            let readable = format!("{count}{} {noun}", if more { "+" } else { "" });
            let names = Names {
                by_id,
                more,
                failed: false,
            };
            (names, Some(readable))
        }
        Err(error) => {
            read_budget::failed(&format!("the repository names of {whose}"), &error);
            let names = Names {
                failed: true,
                ..Names::default()
            };
            (names, None)
        }
    }
}

/// Repository `id`'s name in `names`, else [`UNKNOWN_REPOSITORY`].
pub(crate) fn name_of(names: &HashMap<String, String>, id: &str) -> String {
    shown(names.get(id).map(String::as_str).unwrap_or_default())
}

/// The name of the repository `lock` is in, else [`UNKNOWN_REPOSITORY`].
pub(crate) fn lock_repository(lock: &Lock) -> String {
    shown(&lock.repository_name)
}

/// `name`, else [`UNKNOWN_REPOSITORY`] when it is empty.
pub(crate) fn shown(name: &str) -> String {
    if name.is_empty() {
        UNKNOWN_REPOSITORY.to_string()
    } else {
        name.to_string()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::{name_of, UNKNOWN_REPOSITORY};

    #[test]
    fn a_repository_with_no_name_read_shows_the_placeholder_never_its_id() {
        let id = "0123456789abcdef0123456789abcdef";
        let names = HashMap::from([
            (id.to_string(), "game".to_string()),
            ("ffffffffffffffffffffffffffffffff".to_string(), String::new()),
        ]);
        assert_eq!(name_of(&names, id), "game");
        assert_eq!(name_of(&HashMap::new(), id), UNKNOWN_REPOSITORY);
        assert_eq!(name_of(&names, "ffffffffffffffffffffffffffffffff"), UNKNOWN_REPOSITORY);
    }
}

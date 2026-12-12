//! The repository a page names: lore keeps each as a 32-hex id, the pages show its name, never the id.

use std::collections::HashMap;

use crate::gateway::{Lock, OpError};

/// What a page shows for a repository whose name it could not read.
pub(crate) const UNKNOWN_REPOSITORY: &str = "unknown repository";

/// The names `gateway.repository_names` read and the "6 repositories" line of their count ("6+" when the list goes on
/// past its first page); no names and no line when the read failed, which marks the page partial as the names of
/// `whose`.
pub(crate) fn readable(read: Result<(HashMap<String, String>, bool), OpError>, whose: &str) -> (HashMap<String, String>, Option<String>) {
    match read {
        Ok((names, more)) => {
            let count = names.len();
            let noun = if count == 1 && !more { "repository" } else { "repositories" };
            let readable = format!("{count}{} {noun}", if more { "+" } else { "" });
            (names, Some(readable))
        }
        Err(error) => {
            crate::read_budget::failed(&format!("the repository names of {whose}"), &error);
            (HashMap::new(), None)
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
    if name.is_empty() { UNKNOWN_REPOSITORY.to_string() } else { name.to_string() }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::{name_of, UNKNOWN_REPOSITORY};

    #[test]
    fn a_repository_with_no_name_read_shows_the_placeholder_never_its_id() {
        let id = "0123456789abcdef0123456789abcdef";
        let names = HashMap::from([(id.to_string(), "game".to_string()), ("ffffffffffffffffffffffffffffffff".to_string(), String::new())]);
        assert_eq!(name_of(&names, id), "game");
        assert_eq!(name_of(&HashMap::new(), id), UNKNOWN_REPOSITORY);
        assert_eq!(name_of(&names, "ffffffffffffffffffffffffffffffff"), UNKNOWN_REPOSITORY);
    }
}

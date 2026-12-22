//! A settings form over a whole list that somebody else saved first: each entry is compared as the form was drawn
//! with, as the user left it and as it is stored, and the form drawn next holds both changes.

use super::Banner;

/// Whose value an entry of the merged form takes.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Merged {
    /// The stored one: the user left the entry as it was shown.
    Stored,
    /// The user's; `clash` when somebody else changed the same entry to something else.
    Typed { clash: bool },
}

pub(super) fn merged<T: PartialEq>(shown: &T, typed: &T, stored: &T) -> Merged {
    if typed == shown {
        Merged::Stored
    } else {
        Merged::Typed {
            clash: stored != shown && stored != typed,
        }
    }
}

/// The banner of a merged form: `what` changed, each change of somebody else, and what holds the merge now. `over` is
/// the number of entries it holds and the most it may, with their name, when it holds too many.
pub(super) fn merged_banner(what: &str, changes: &[String], place: &str, over: Option<(usize, usize, &str)>) -> Banner {
    let changes = if changes.is_empty() {
        "The stored values are the ones you were shown.".to_string()
    } else {
        format!("Changed meanwhile: {}.", changes.join(", "))
    };
    let over = over.map_or_else(String::new, |(held, max, name)| {
        format!(" That makes {held} {name}, at most {max} are allowed: remove some first.")
    });
    Banner::err(format!(
        "Someone changed {what} since you opened this page. Nothing was saved. {changes} {place} now holds their \
         changes and yours: check it and save again.{over}"
    ))
}

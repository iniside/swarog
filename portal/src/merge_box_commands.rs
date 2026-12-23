//! The words of the merge box that name branches: the Lore client commands that merge a request or bring the target
//! into its source, and who holds the locks in the way.

use serde::Serialize;

use crate::branch_names::Ends;
use crate::gateway::review::MergeRequest;
use crate::lock_rows::HeldRow;

#[derive(Serialize)]
pub(crate) struct Line {
    pub(crate) text: String,
    pub(crate) note: bool,
}

/// The words `lore branch merge` reads as its subcommand, not a branch (lore-client's `BranchMergeCommands` and
/// clap's `help`); `lore branch switch` has no subcommand.
pub(super) const MERGE_SUBCOMMANDS: [&str; 8] = [
    "unresolve",
    "into",
    "start",
    "restart",
    "resolve",
    "abort",
    "conflicts",
    "help",
];

/// Whether `word` is one argument, unquoted and unchanged, in sh, cmd.exe and PowerShell, and never an option or a
/// subcommand: ASCII letters, digits and `/ . _ -`, not empty, with no leading `-` and none of [`MERGE_SUBCOMMANDS`].
pub(crate) fn shell_safe(word: &str) -> bool {
    !word.is_empty()
        && !word.starts_with('-')
        && !MERGE_SUBCOMMANDS.contains(&word)
        && word
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'/'))
}

/// The merge commit message for merging `source` (already [`shell_safe`]): "Merge <source>: <title>", the title
/// cut to what reads the same inside double quotes in bash, PowerShell and cmd (letters, digits, spaces and
/// `-_./:,()#+=`; any other character becomes a space), runs of spaces folded and at most 72 characters kept.
/// A title with nothing left gives "Merge <source>".
pub(super) fn merge_message(source: &str, title: &str) -> String {
    let kept: String = title
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | '/' | ':' | ',' | '(' | ')' | '#' | '+' | '=') {
                c
            } else {
                ' '
            }
        })
        .collect();
    let title: String = kept
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(72)
        .collect();
    let title = title.trim_end();
    if title.is_empty() {
        format!("Merge {source}")
    } else {
        format!("Merge {source}: {title}")
    }
}

pub(super) fn command(text: String) -> Line {
    Line { text, note: false }
}

/// The Lore client lines that merge `mr` from branch `source` into `target` (by name), or with conflicts bring the
/// target into the source first; a note in their place when a branch was not read or a name is not [`shell_safe`]. Each branch follows `--`, so a name that looks like an option stays
/// a branch; a name that is a merge subcommand is refused all the same, since Windows PowerShell 5.1 may drop the
/// `--`. A message is double-quoted, which reads the same in all three shells when it holds
/// only safe characters and spaces.
pub(crate) fn commands(mr: &MergeRequest, ends: &Ends, conflicts: bool) -> Vec<Line> {
    let (Some(source), Some(target)) = (&ends.source, &ends.target) else {
        return vec![Line {
            text: "The branches could not be read right now.".to_string(),
            note: true,
        }];
    };
    let (source, target) = (&source.name, &target.name);
    if !shell_safe(source) || !shell_safe(target) {
        let named_like_a_subcommand = [source, target]
            .iter()
            .any(|name| MERGE_SUBCOMMANDS.contains(&name.as_str()));
        let text = if named_like_a_subcommand {
            "A branch is named like a Lore client subcommand: write these commands by hand."
        } else {
            "Quote the branch names for your shell."
        };
        return vec![Line {
            text: text.to_string(),
            note: true,
        }];
    }
    if conflicts {
        return vec![
            command(format!("lore branch switch -- {source}")),
            command(format!("lore branch merge -- {target}")),
            Line {
                text: "resolve the conflicts".to_string(),
                note: true,
            },
            command(format!("lore commit \"Merge {target}\"")),
            command("lore push".to_string()),
        ];
    }
    let message = format!(" --message \"{}\"", merge_message(source, &mr.title));
    vec![
        command(format!("lore branch switch -- {target}")),
        command("lore sync".to_string()),
        command(format!("lore branch merge{message} -- {source}")),
        command("lore push".to_string()),
    ]
}

/// The `locked` head's detail for the locks others hold, `held` the ones read (`more`: the branch holds more), each
/// holder named once in the order read and those accounts does not know as "others". Empty when no lock read names
/// its holder.
pub(super) fn locked_detail(held: &[HeldRow], more: bool) -> String {
    let mut names: Vec<&str> = Vec::new();
    for row in held {
        if !row.handle.is_empty() && !names.contains(&row.handle.as_str()) {
            names.push(&row.handle);
        }
    }
    if names.is_empty() {
        return String::new();
    }
    let unnamed = held.iter().any(|row| row.handle.is_empty());
    let one_holder = names.len() == 1 && !unnamed;
    if unnamed {
        names.push("others");
    }
    let who = match names.split_last() {
        Some((last, [])) => last.to_string(),
        Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
        None => String::new(),
    };
    let verb = if one_holder { "holds" } else { "hold" };
    if held.len() == 1 && !more {
        return format!(
            "{who} {verb} a lock on a changed file. Ask them to release it. This page cannot merge until then, and no override lifts a lock."
        );
    }
    let count = if more {
        String::new()
    } else {
        format!("{} ", held.len())
    };
    format!(
        "{who} {verb} locks on {count}changed files. Ask them to release them. This page cannot merge until then, and no override lifts a lock."
    )
}

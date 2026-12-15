//! lore-import: copies git master's first-parent history into a Lore repository.
//!
//! Only the git-reading half exists so far (`git.rs`); the import loop is the next step.

// The import loop that calls the git reader lands in the next step.
#[allow(dead_code)]
mod git;
#[cfg(test)]
mod git_tests;

fn main() {
    eprintln!("usage: lore-import <git-repo> <lore-repo>  (not implemented yet: git reader only)");
    std::process::exit(2);
}

//! The harness session key that names this session's claim file
//! (`claims/<profile>/<key>.json`, see [`crate::claims`]).
//!
//! The first set variable of [`CHAIN`] wins. A Codex run started inside Claude Code inherits
//! `CLAUDE_CODE_SESSION_ID`, so Codex's own `CODEX_THREAD_ID` comes first (the innermost harness
//! of the nesting we expect). The mirror nesting (Claude Code inside Codex) picks the Codex
//! session's file; a fixed order cannot detect nesting, so a nested harness sets
//! `TRACKER_SESSION_ID`. Antigravity sets no variable: there the CLI has no key.

use crate::config::Env;

/// Checked in order; an empty value counts as unset.
pub const CHAIN: [&str; 3] = ["TRACKER_SESSION_ID", "CODEX_THREAD_ID", "CLAUDE_CODE_SESSION_ID"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionKey {
    /// The variable it came from.
    pub var: &'static str,
    pub value: String,
}

impl SessionKey {
    /// The claim file's name without `.json`: letters, digits, `-` and `_` as they are, every
    /// other byte as `%XX`, so no value reaches outside the profile's claim directory.
    pub fn stem(&self) -> String {
        let mut stem = String::with_capacity(self.value.len());
        for byte in self.value.bytes() {
            if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_') {
                stem.push(byte as char);
            } else {
                stem.push_str(&format!("%{byte:02X}"));
            }
        }
        stem
    }
}

pub fn key(env: &Env) -> Option<SessionKey> {
    CHAIN.iter().find_map(|var| {
        env.get(var).map(|value| SessionKey {
            var,
            value: value.to_string(),
        })
    })
}

#[cfg(test)]
#[path = "session_tests.rs"]
mod session_tests;

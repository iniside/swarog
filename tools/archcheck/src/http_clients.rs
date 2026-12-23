//! Rule 26: production code starts every reqwest client at `outbound::http_builder`. Cargo unifies
//! features over a binary, so a client built from reqwest's defaults changes its trust roots, HTTP
//! version and proxy with whatever another crate turns on.

use std::path::Path;

const OWNER: &str = "core/outbound/src/http.rs";

/// Developer programs, which link none of the crates that change reqwest's defaults.
const TOOLS: &str = "tools/";

/// What of reqwest makes a client; naming the type `reqwest::Client` in full stays allowed.
const MAKERS: [&str; 3] = ["ClientBuilder", "blocking", "get"];

pub(crate) fn http_client_violations(root: &Path) -> Vec<String> {
    let mut violations = Vec::new();
    for path in crate::workspace_rs_files(root, &[TOOLS, OWNER]) {
        let rel = crate::workspace_rel(root, &path);
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        if crate::is_test_source(&rel) || !text.contains("reqwest") {
            continue;
        }
        for (line, what) in client_makers(&text) {
            violations.push(format!(
                "{rel}:{line}: `{what}` makes an HTTP client from reqwest's defaults — start at \
                 `outbound::http_builder` or `outbound::http_builder_env_proxy` (rule 26)"
            ));
        }
    }
    violations
}

/// The line and text of every place in `text` that makes a reqwest client or imports what would let
/// a later line make one unseen. Reads tokens, not types: `Default::default()` where a client is
/// expected is not seen.
pub(crate) fn client_makers(text: &str) -> Vec<(usize, String)> {
    let tokens = tokens(text);
    let word = |at: usize| tokens.get(at).map_or("", |(token, _)| *token);
    let mut found = Vec::new();
    let mut in_use = false;
    let mut in_alias = false;
    for (at, (token, offset)) in tokens.iter().enumerate() {
        match *token {
            "use" => in_use = true,
            // `r#type` is a name.
            "type" => in_alias = at == 0 || word(at - 1) != "#",
            ";" => (in_use, in_alias) = (false, false),
            "reqwest" => {
                let what = if in_use {
                    imported(&tokens[at + 1..])
                } else if word(at + 1) != "::" {
                    None
                } else if MAKERS.contains(&word(at + 2)) {
                    Some(word(at + 2).to_owned())
                } else if word(at + 2) != "Client" {
                    None
                } else if word(at + 3) == "::" {
                    Some(format!("Client::{}", word(at + 4)))
                } else if in_alias {
                    Some("Client".to_owned())
                } else {
                    qualified(&tokens, at).map(|made| format!("Client::{made}"))
                };
                if let Some(what) = what {
                    found.push((crate::line_of(text, *offset), format!("reqwest::{what}")));
                }
            }
            _ => {}
        }
    }
    found
}

/// The function a qualified path calls on the client named at `at`: `<reqwest::Client>::new` or
/// `<reqwest::Client as Default>::default`. The type argument of `Arc::<reqwest::Client>::new` is no such path.
fn qualified<'a>(tokens: &[(&'a str, usize)], at: usize) -> Option<&'a str> {
    let word = |at: usize| tokens.get(at).map_or("", |(token, _)| *token);
    let before = |back: usize| at.checked_sub(back).map_or("", word);
    let open = if before(1) == "::" { 2 } else { 1 };
    if before(open) != "<" || before(open + 1) == "::" {
        return None;
    }
    let close = (at + 3..tokens.len()).find(|&at| word(at) == ">")?;
    let as_default = word(at + 3) == "as" && word(close - 1) == "Default";
    let whole = close == at + 3 || as_default;
    (whole && word(close + 1) == "::").then(|| word(close + 2))
}

/// What a `use` item takes from reqwest that makes a client; `rest` starts after `reqwest`.
fn imported(rest: &[(&str, usize)]) -> Option<String> {
    let item = rest.iter().map(|(token, _)| *token).take_while(|token| *token != ";");
    if rest.first().is_some_and(|(token, _)| *token == "as") {
        return Some("self".to_owned());
    }
    item.into_iter()
        .find(|token| MAKERS.contains(token) || ["Client", "self", "*"].contains(token))
        .map(str::to_owned)
}

/// The words, `::` and single punctuation marks of `text` outside comments and literals.
fn tokens(text: &str) -> Vec<(&str, usize)> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        if let Some(end) = crate::skip_literal_or_comment(text, at) {
            at = end;
            continue;
        }
        let word = bytes[at..].iter().take_while(|&&b| crate::is_ident_byte(b)).count();
        let len = if word > 0 {
            word
        } else if text[at..].starts_with("::") {
            2
        } else {
            text[at..].chars().next().map_or(1, char::len_utf8)
        };
        if !bytes[at].is_ascii_whitespace() {
            out.push((&text[at..at + len], at));
        }
        at += len;
    }
    out
}

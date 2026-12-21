//! Rule 22's one sanctioned forward migration: which bytes of a file hold it, so the
//! `ALTER TABLE` / `ADD COLUMN` refusals skip exactly those and nothing else.

use std::ops::Range;

use std::path::Path;

use super::{
    call_arg_spans, collapse_ws, create_schemas, find_all_words, guarded_ident_escapes, is_ident_byte, lexed_spans,
    line_of, suffixed_item_spans, DDL_IDENT, MIGRATIONS_IDENT,
};

/// The [`super::LOCKING_DDL_FORMS`] phrases the sanctioned form contains.
pub(crate) const SANCTIONED_PHRASES: [&str; 2] = ["ALTER TABLE", "ADD COLUMN"];

/// Source byte ranges of every string literal in `text` (root-relative `rel`) that is a
/// sanctioned forward migration ([`sanctioned_migrations`]).
pub(crate) fn sanctioned_migration_spans(rel: &str, text: &str) -> Vec<Range<usize>> {
    sanctioned_migrations(rel, text)
        .into_iter()
        .map(|(_, literal)| literal)
        .collect()
}

/// One violation per `.migration(` call in `text` whose argument is not a bare
/// identifier naming a [`sanctioned_migrations`] item of this file (and no unsanctioned
/// item of the same name). So the value the runner gets is the literal the gate read:
/// an inline literal (whose `\x20` escapes hide the phrases from the text scan), a
/// path, a reference or any expression is refused, and outside `modules/` — where no
/// file has an own schema — every call is.
pub(crate) fn migration_call_violations(rel: &str, text: &str) -> Vec<String> {
    let sanctioned = sanctioned_migrations(rel, text);
    let items = suffixed_item_spans(text, MIGRATIONS_IDENT.suffix);
    let mut out = Vec::new();
    for call in call_arg_spans(text, MIGRATIONS_IDENT.methods) {
        let args = &text[call.clone()];
        let arg = args.strip_prefix('(').unwrap_or(args);
        let arg = arg.strip_suffix(')').unwrap_or(arg).trim();
        let bare = !arg.is_empty() && arg.bytes().all(is_ident_byte);
        let named = |list: &[(&str, Range<usize>)]| list.iter().filter(|(n, _)| *n == arg).count();
        let ok = bare
            && arg.ends_with(MIGRATIONS_IDENT.suffix)
            && named(&sanctioned) > 0
            && named(&sanctioned) == named(&items);
        if !ok {
            out.push(format!(
                "{rel}:{}: `.migration({arg})` — a forward migration's argument must be the bare \
                 name of this file's `const <NAME>_MIGRATIONS: &str = \"<form on the module's own \
                 schema>\";` (only under modules/<name>/); no inline literal, path or expression",
                line_of(text, call.start)
            ));
        }
    }
    out
}

/// `(name, literal range)` of every sanctioned forward migration in `text`
/// (root-relative `rel`): a `*_MIGRATIONS` item of exactly the shape
/// `const|static NAME: &str = <one string literal>;` ([`sole_literal`]), that this file
/// passes to `.migration(` and uses nowhere else outside comments, literals and `use`
/// items, whose every `;`-separated statement parses as `migrationform`'s
/// `ALTER TABLE <schema>.<table> ADD COLUMN IF NOT EXISTS …` on the file's own schema
/// ([`own_schema`]). The literal is read as the compiler builds it: a non-raw literal
/// holding any `\` (an escape or a line continuation, which could hide a `'` or `;`
/// from the gate) is never sanctioned; a raw literal has no escapes.
fn sanctioned_migrations<'t>(rel: &str, text: &'t str) -> Vec<(&'t str, Range<usize>)> {
    let Some(own) = own_schema(rel, text) else {
        return Vec::new();
    };
    let escaped: Vec<String> = guarded_ident_escapes(text, &MIGRATIONS_IDENT)
        .into_iter()
        .map(|(_, path)| path.rsplit("::").next().unwrap_or(&path).to_string())
        .collect();
    let calls = call_arg_spans(text, MIGRATIONS_IDENT.methods);
    let literals = string_literals(text);
    let mut out = Vec::new();
    for (name, item) in suffixed_item_spans(text, MIGRATIONS_IDENT.suffix) {
        let passed = calls.iter().any(|c| !find_all_words(&text[c.clone()], name).is_empty());
        if !passed || escaped.iter().any(|e| e == name) {
            continue;
        }
        let Some(literal) = sole_literal(text, name, &item, &literals) else {
            continue;
        };
        let Some(body) = literal_body(&text[literal.clone()]) else {
            continue;
        };
        let (collapsed, _) = collapse_ws(body);
        let on_own_schema =
            migrationform::parse(&collapsed).is_ok_and(|columns| columns.iter().all(|c| c.schema == own));
        if on_own_schema {
            out.push((name, literal));
        }
    }
    out
}

/// The one string literal `item` (named `name`) is, when the item is exactly
/// `const|static NAME: &str = <literal>;` (or `&'static str`, any whitespace): no
/// macro such as `concat!`, no comment and no other expression around the literal, so
/// the item's value is that literal and nothing the gate did not read.
fn sole_literal(text: &str, name: &str, item: &Range<usize>, literals: &[Range<usize>]) -> Option<Range<usize>> {
    let inside: Vec<&Range<usize>> = literals
        .iter()
        .filter(|l| item.start <= l.start && l.end <= item.end)
        .collect();
    let [literal] = inside.as_slice() else {
        return None;
    };
    let head: String = text[item.start..literal.start].split_whitespace().collect();
    let tail = text[literal.end..item.end].trim();
    let shape = ["const", "static"].iter().any(|kw| {
        ["&str", "&'staticstr"]
            .iter()
            .any(|ty| head == format!("{kw}{name}:{ty}="))
    });
    (shape && matches!(tail, "" | ";")).then(|| (*literal).clone())
}

/// Source byte ranges of every `"…"` / `r#"…"#` string literal in `text` (comments
/// excluded).
fn string_literals(text: &str) -> Vec<Range<usize>> {
    lexed_spans(text, true)
        .into_iter()
        .filter(|s| matches!(text.as_bytes()[s.start], b'"' | b'r'))
        .collect()
}

/// The file's own schema, from code only: the `CREATE SCHEMA IF NOT EXISTS` names in
/// the string literals of its `*_DDL` items (a comment or any other literal claims
/// nothing). Under `modules/<name>/` it is `<name>`, and a file whose DDL creates
/// another schema has none. Outside `modules/` no file has one: only modules own
/// schemas, and a `*_DDL` item there (used or not) claims nothing, so no forward
/// migration is sanctioned in `core/`, `cmd/`, `tools/` or `demos/`.
fn own_schema(rel: &str, text: &str) -> Option<String> {
    let literals = string_literals(text);
    let mut created: Vec<String> = Vec::new();
    for (_, item) in suffixed_item_spans(text, DDL_IDENT.suffix) {
        for literal in literals.iter().filter(|l| item.start <= l.start && l.end <= item.end) {
            let Some(inner) = literal_inner(&text[literal.clone()]) else {
                continue;
            };
            for schema in create_schemas(inner) {
                let schema = schema.to_ascii_lowercase();
                if !created.contains(&schema) {
                    created.push(schema);
                }
            }
        }
    }
    let module = rel
        .strip_prefix("modules/")
        .and_then(|r| r.split('/').next())
        .map(str::to_ascii_lowercase);
    match (module, created.as_slice()) {
        (Some(dir), []) => Some(dir),
        (Some(dir), [one]) => (*one == dir).then_some(dir),
        _ => None,
    }
}

/// The text between the quotes of a `"…"` or `r#"…"#` literal, as written.
fn literal_inner(literal: &str) -> Option<&str> {
    if let Some(raw) = literal.strip_prefix('r') {
        let hashes = raw.bytes().take_while(|&b| b == b'#').count();
        let inner = raw.get(hashes + 1..raw.len().checked_sub(hashes + 1)?)?;
        return raw[hashes..].starts_with('"').then_some(inner);
    }
    literal.strip_prefix('"')?.strip_suffix('"')
}

/// The literal's value as the compiler builds it, where that is its source text: a
/// raw literal, or a non-raw one with no `\`. Any other literal is `None`, so an
/// escape cannot make the gate and the runner read different statements.
fn literal_body(literal: &str) -> Option<&str> {
    let inner = literal_inner(literal)?;
    (literal.starts_with('r') || !inner.contains('\\')).then_some(inner)
}

/// Rule 22's exclusion of [`super::MIGRATION_FORM_OWNER`] is safe only while that
/// crate cannot run SQL: one violation per dependency its `Cargo.toml` declares.
pub(crate) fn migration_form_dependency_violations(root: &Path) -> Vec<String> {
    let rel = format!("{}/Cargo.toml", super::MIGRATION_FORM_OWNER);
    let Ok(text) = std::fs::read_to_string(root.join(&rel)) else {
        return Vec::new();
    };
    manifest_dependency_violations(&rel, &text)
}

/// [`migration_form_dependency_violations`] for one manifest's `text`: any key under
/// a `[*dependencies*]` table, any `[dependencies.<name>]` table and any dotted
/// `dependencies.<name>` key.
pub(crate) fn manifest_dependency_violations(rel: &str, text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut table = String::new();
    for (n, line) in text.lines().enumerate() {
        let line = line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let entry = if let Some(header) = line.strip_prefix('[') {
            table = header.trim_matches(|c| c == '[' || c == ']').trim().to_string();
            table.contains("dependencies.")
        } else {
            table.contains("dependencies") || line.split('=').next().unwrap_or("").contains("dependencies")
        };
        if entry {
            out.push(format!(
                "{rel}:{}: `{line}` — {} must stay dependency-free: rule 22 skips it as \
                 the migration-form owner, which is safe only while it cannot run SQL",
                n + 1,
                super::MIGRATION_FORM_OWNER
            ));
        }
    }
    out
}

#[cfg(test)]
#[path = "migration_tests.rs"]
mod tests;

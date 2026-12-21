//! The one sanctioned forward-migration statement form, shared by its runner
//! (`lifecycle::Ddl::migration`) and its gate (archcheck rule 22) so the two cannot
//! drift:
//!
//! ```text
//! ALTER TABLE <schema>.<table> ADD COLUMN IF NOT EXISTS <column> <type> [NULL | DEFAULT <constant>]
//! ```
//!
//! Additive only: it keeps every existing row, and with no default or a constant default
//! Postgres adds the column without rewriting the table. `<type>` is one of a short
//! allowlist ([`ALLOWED_TYPES`], `varchar(n)`, `numeric(p[,s])`, each optionally `[]`),
//! so no `serial` sequence or other rewriting type gets in. Anything else (a rename, a
//! type change, a constraint, `NOT NULL`, a drop, a data rewrite) is a separate,
//! owner-approved step (`.agents/shared/core-rules.md` **No Dual-Write, No Topology
//! Branch, Forward Migration**).

#[cfg(test)]
mod tests;

/// One parsed statement of the sanctioned form. Identifiers are ASCII-lowercased, as
/// Postgres folds them unquoted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddColumn {
    pub schema: String,
    pub table: String,
    pub column: String,
    /// The statement text exactly as written (trimmed, without its `;`): what the
    /// runner executes, so a `DEFAULT '…'` string keeps its whitespace.
    pub statement: String,
}

impl AddColumn {
    /// `<schema>.<table>`.
    pub fn qualified_table(&self) -> String {
        format!("{}.{}", self.schema, self.table)
    }
}

/// Words a column type may not hold: each would add a constraint, a default, a
/// generated value or a second subcommand outside the form.
const TYPE_FORBIDDEN_WORDS: [&str; 20] = [
    "NOT",
    "NULL",
    "DEFAULT",
    "PRIMARY",
    "KEY",
    "REFERENCES",
    "UNIQUE",
    "CHECK",
    "CONSTRAINT",
    "GENERATED",
    "IDENTITY",
    "COLLATE",
    "ADD",
    "DROP",
    "ALTER",
    "RENAME",
    "USING",
    "AS",
    "SET",
    "COLUMN",
];

/// Parses `text` (one or more `;`-separated statements; empty pieces are skipped) and
/// returns every statement, or the first refusal naming the offending statement.
pub fn parse(text: &str) -> Result<Vec<AddColumn>, String> {
    let statements: Vec<AddColumn> = text
        .split(';')
        .map(|s| s.trim_matches(&SQL_WHITESPACE[..]))
        .filter(|s| !s.is_empty())
        .map(|s| {
            let collapsed = collapse_whitespace(s);
            parse_statement(&collapsed)
                .map(|column| AddColumn {
                    statement: s.to_string(),
                    ..column
                })
                .map_err(|why| format!("{why}: `{collapsed}`"))
        })
        .collect::<Result<_, _>>()?;
    if statements.is_empty() {
        return Err("no statement".to_string());
    }
    Ok(statements)
}

/// The characters Postgres' lexer reads as whitespace. Any other character (a
/// non-ASCII space included) stays inside its word, where the grammar refuses it.
const SQL_WHITESPACE: [char; 6] = [' ', '\t', '\n', '\r', '\x0b', '\x0c'];

/// Collapses runs of [`SQL_WHITESPACE`] to one space, for matching only: the
/// executed statement keeps the original text.
fn collapse_whitespace(s: &str) -> String {
    s.split(SQL_WHITESPACE)
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// One whitespace-collapsed statement without its `;`. Its `statement` is the
/// collapsed text; [`parse`] replaces it with the original.
fn parse_statement(stmt: &str) -> Result<AddColumn, String> {
    let mut rest = stmt;
    expect_words(&mut rest, &["ALTER", "TABLE"])?;
    let target = next_word(&mut rest).ok_or("missing <schema>.<table>")?;
    let (schema, table) = target
        .split_once('.')
        .filter(|(s, t)| is_ident(s) && is_ident(t))
        .ok_or_else(|| format!("`{target}` is not an unquoted <schema>.<table>"))?;
    expect_words(&mut rest, &["ADD", "COLUMN", "IF", "NOT", "EXISTS"])?;
    let column = next_word(&mut rest).ok_or("missing <column>")?;
    if !is_ident(column) {
        return Err(format!("`{column}` is not an unquoted column name"));
    }
    let (ty, default) = match find_word_ci(rest, "DEFAULT") {
        Some(at) => (&rest[..at], Some(rest[at + "DEFAULT".len()..].trim())),
        None => match rest.rsplit_once(' ') {
            Some((ty, last)) if last.eq_ignore_ascii_case("NULL") => (ty, None),
            _ => (rest, None),
        },
    };
    check_type(ty.trim())?;
    if let Some(constant) = default {
        check_constant(constant)?;
    }
    Ok(AddColumn {
        schema: schema.to_ascii_lowercase(),
        table: table.to_ascii_lowercase(),
        column: column.to_ascii_lowercase(),
        statement: stmt.to_string(),
    })
}

fn next_word<'a>(rest: &mut &'a str) -> Option<&'a str> {
    let s = rest.trim_start();
    if s.is_empty() {
        return None;
    }
    let (word, tail) = s.split_once(' ').unwrap_or((s, ""));
    *rest = tail;
    Some(word)
}

fn expect_words(rest: &mut &str, words: &[&str]) -> Result<(), String> {
    for want in words {
        match next_word(rest) {
            Some(got) if got.eq_ignore_ascii_case(want) => {}
            got => {
                return Err(format!(
                    "expected `{want}`, found `{}` — the only form is ALTER TABLE <schema>.<table> \
                     ADD COLUMN IF NOT EXISTS <column> <type> [NULL | DEFAULT <constant>]",
                    got.unwrap_or("<end>")
                ))
            }
        }
    }
    Ok(())
}

/// An unquoted SQL identifier: `[A-Za-z_][A-Za-z0-9_]*`.
fn is_ident(s: &str) -> bool {
    let mut chars = s.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// The offset of the first whole-word, ASCII case-insensitive `word` in `s`.
fn find_word_ci(s: &str, word: &str) -> Option<usize> {
    let upper = s.to_ascii_uppercase();
    let b = upper.as_bytes();
    let mut from = 0;
    while let Some(pos) = upper[from..].find(word) {
        let at = from + pos;
        let end = at + word.len();
        let glued = |i: usize| b[i].is_ascii_alphanumeric() || b[i] == b'_';
        if (at == 0 || !glued(at - 1)) && (end == b.len() || !glued(end)) {
            return Some(at);
        }
        from = end;
    }
    None
}

/// The column types the form adds: none creates a sequence or a volatile default, so
/// the column is added without a table rewrite. Matched ASCII case-insensitively,
/// whitespace collapsed.
pub const ALLOWED_TYPES: [&str; 18] = [
    "text",
    "varchar",
    "boolean",
    "bool",
    "smallint",
    "integer",
    "int",
    "bigint",
    "numeric",
    "real",
    "double precision",
    "date",
    "timestamp",
    "timestamptz",
    "timestamp with time zone",
    "uuid",
    "jsonb",
    "bytea",
];

/// True when `ty` is an [`ALLOWED_TYPES`] name, `varchar(n)` (`n` in 1..=10485760),
/// `numeric(p)` or `numeric(p,s)` (`p` in 1..=1000, `s` in 0..=1000), optionally
/// followed by one `[]`: Postgres' own limits, so an accepted type does not fail at boot.
fn is_allowed_type(ty: &str) -> bool {
    let lower: String = collapse_whitespace(ty)
        .to_ascii_lowercase()
        .replace(" (", "(")
        .replace("( ", "(")
        .replace(" ,", ",")
        .replace(", ", ",")
        .replace(" )", ")")
        .replace(" [", "[");
    let base = lower.strip_suffix("[]").unwrap_or(&lower);
    let within = |s: &str, lo: u64, hi: u64| {
        !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) && s.parse::<u64>().is_ok_and(|n| (lo..=hi).contains(&n))
    };
    match base.split_once('(') {
        None => ALLOWED_TYPES.contains(&base),
        Some((name, args)) => {
            let Some(args) = args.strip_suffix(')') else {
                return false;
            };
            match name {
                "varchar" => within(args, 1, 10_485_760),
                "numeric" => match args.split_once(',') {
                    Some((p, s)) => within(p, 1, 1000) && within(s, 0, 1000),
                    None => within(args, 1, 1000),
                },
                _ => false,
            }
        }
    }
}

/// A column type: words, digits, `()` and `[]`, with commas only inside parentheses
/// (`numeric(10,2)`), none of [`TYPE_FORBIDDEN_WORDS`], and an [`is_allowed_type`].
fn check_type(ty: &str) -> Result<(), String> {
    if !ty.starts_with(|c: char| c.is_ascii_alphabetic()) {
        return Err(format!("`{ty}` is not a column type"));
    }
    let mut depth = 0i32;
    for c in ty.chars() {
        match c {
            '(' | '[' => depth += 1,
            ')' | ']' => depth -= 1,
            ',' if depth > 0 => {}
            c if c.is_ascii_alphanumeric() || c == '_' || c == ' ' => {}
            _ => return Err(format!("`{c}` in column type `{ty}` is outside the form")),
        }
        if depth < 0 {
            return Err(format!("unbalanced brackets in column type `{ty}`"));
        }
    }
    if depth != 0 {
        return Err(format!("unbalanced brackets in column type `{ty}`"));
    }
    let upper = ty.to_ascii_uppercase();
    for word in upper.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')) {
        if TYPE_FORBIDDEN_WORDS.contains(&word) {
            return Err(format!(
                "`{word}` after the column type is outside the form — only NULL or \
                 DEFAULT <constant> may follow it"
            ));
        }
    }
    if !is_allowed_type(ty) {
        return Err(format!(
            "column type `{ty}` is outside the allowlist (text, varchar(n), boolean, smallint, \
             integer, bigint, numeric(p,s), real, double precision, date, timestamp, \
             timestamptz, uuid, jsonb, bytea, each optionally []) — serial types and others \
             create a sequence or rewrite the table"
        ));
    }
    Ok(())
}

/// A constant default: a number, a single-quoted string (`''` escapes a quote), `TRUE` or
/// `FALSE`, optionally cast as `::<type>` — never an expression, which may be volatile
/// and rewrite the table.
fn check_constant(constant: &str) -> Result<(), String> {
    let (value, cast) = match constant.rfind("::") {
        Some(at) if !constant[at..].contains('\'') => (&constant[..at], Some(&constant[at + 2..])),
        _ => (constant, None),
    };
    if let Some(cast) = cast {
        if !is_allowed_type(cast) {
            return Err(format!("`::{cast}` in DEFAULT `{constant}` is not a plain type cast"));
        }
    }
    let number = {
        let digits = value.strip_prefix('-').unwrap_or(value);
        let (int, frac) = digits.split_once('.').unwrap_or((digits, "0"));
        !int.is_empty() && !frac.is_empty() && int.bytes().chain(frac.bytes()).all(|b| b.is_ascii_digit())
    };
    // No backslash: with `standard_conforming_strings` off it would escape a quote.
    let string = value.len() >= 2
        && value.starts_with('\'')
        && value.ends_with('\'')
        && !value.contains('\\')
        && value[1..value.len() - 1].replace("''", "").find('\'').is_none();
    let boolean = value.eq_ignore_ascii_case("TRUE") || value.eq_ignore_ascii_case("FALSE");
    if number || string || boolean {
        Ok(())
    } else {
        Err(format!(
            "DEFAULT `{constant}` is not a constant (a number, a '…' string, TRUE or FALSE, \
             optionally ::<type>)"
        ))
    }
}

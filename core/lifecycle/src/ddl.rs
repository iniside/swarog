use anyhow::Context as _;
use sqlx::PgPool;

use crate::app::MODULE_MIGRATE_LOCK_TIMEOUT;

/// Transaction-scoped advisory-lock key serializing every [`Ddl::run`] against
/// one shared DB, so probe→create and parallel first creation never race. It
/// differs from `MODULE_MIGRATE_LOCK_KEY` because `App::migrate` holds that one
/// as a SESSION lock on a separate connection while module `migrate`s run: the
/// same key here would always fail with `55P03` once the `lock_timeout` expires.
/// ASCII `"lifeddl!"` as a positive i64.
pub(crate) const DDL_LOCK_KEY: i64 = 0x6C69_6665_6464_6C21;

/// Step label a `55P03` on the advisory-lock acquisition carries.
pub(crate) const ADVISORY_LOCK_STEP: &str = "advisory DDL lock";

/// How many characters of an `sql` step's whitespace-collapsed text its label
/// quotes.
const SQL_EXCERPT_CHARS: usize = 120;

/// A module's boot-time DDL, run in ONE transaction under `lock_timeout` and the
/// `DDL_LOCK_KEY` transaction advisory lock: create-only steps and additive
/// [`Ddl::migration`]s, all in builder order.
///
/// Ordering rule: put a [`Ddl::migration`] right after the `sql` step that creates
/// its table and before every index, trigger, SQL function or view that names the
/// new column. On an existing table the `CREATE TABLE IF NOT EXISTS` is a no-op, so
/// the column exists only once the migration has run; a step before it that uses the
/// column fails with `42703` and boot fails.
///
/// [`Ddl::index`], [`Ddl::trigger`] and [`Ddl::migration`] probe the catalog and
/// create only what is missing, so with the object present they take no lock on
/// module tables. Apart from the new column a [`Ddl::migration`] adds, they never
/// alter an existing object: a changed index or trigger, a rename, a type change
/// or a data rewrite is a separate, owner-approved step (`.agents/shared/core-rules.md` **No Dual-Write, No
/// Topology Branch, Forward Migration**). Every lock wait in the run —
/// including an `INSERT … ON CONFLICT DO NOTHING` seed waiting on an in-flight
/// writer of the same row — is bounded by the `lock_timeout` and fails with
/// SQLSTATE `55P03` naming the step.
///
/// The name/text tripwires in [`Ddl::index`], [`Ddl::trigger`] and
/// [`Ddl::migration`] panic at the builder call, before any SQL runs.
pub struct Ddl {
    pool: PgPool,
    steps: Vec<Step>,
}

pub(crate) enum Step {
    Sql(&'static str),
    Index {
        qualified_name: &'static str,
        create_sql: &'static str,
    },
    Trigger {
        table: &'static str,
        name: &'static str,
        create_sql: &'static str,
    },
    /// Runs at its place in builder order, like every other step.
    Migration(Vec<migrationform::AddColumn>),
}

impl Step {
    /// The step as a `55P03` or failure context names it.
    pub(crate) fn label(&self) -> String {
        match self {
            Step::Sql(sql) => {
                let collapsed = collapse_whitespace(sql);
                let mut excerpt: String = collapsed.chars().take(SQL_EXCERPT_CHARS).collect();
                if excerpt.len() < collapsed.len() {
                    excerpt.push('…');
                }
                format!("sql `{excerpt}`")
            }
            Step::Index { qualified_name, .. } => format!("index {qualified_name}"),
            Step::Trigger { table, name, .. } => format!("trigger {name} on {table}"),
            Step::Migration(columns) => {
                let names: Vec<String> = columns
                    .iter()
                    .map(|c| format!("{}.{}", c.qualified_table(), c.column))
                    .collect();
                format!("migration adds column {}", names.join(", "))
            }
        }
    }
}

/// The context for a `55P03` raised while running `step` (a [`Step::label`] or
/// [`ADVISORY_LOCK_STEP`]).
pub(crate) fn lock_timeout_message(step: &str, lock_timeout: &str) -> String {
    format!(
        "module DDL: lock not acquired within {lock_timeout} at {step} — an open \
         transaction holds a conflicting lock; see pg_locks / pg_blocking_pids"
    )
}

fn collapse_whitespace(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The schemas the statements of `sql` create, lowercased: each statement that
/// starts `CREATE SCHEMA [IF NOT EXISTS] <unquoted name>`. Text Postgres does not run
/// as a statement — comments, `'…'` / `E'…'` strings, `"…"` identifiers and
/// `$tag$…$tag$` bodies — is blanked first, so it claims nothing; a quoted schema
/// name claims nothing either.
pub(crate) fn created_schemas(sql: &str) -> Vec<String> {
    let code = blank_non_code(sql);
    let mut out = Vec::new();
    for statement in code.split(';') {
        let words: Vec<&str> = statement.split_whitespace().collect();
        let name = match words.as_slice() {
            [c, s, i, n, e, name, ..]
                if c.eq_ignore_ascii_case("CREATE")
                    && s.eq_ignore_ascii_case("SCHEMA")
                    && i.eq_ignore_ascii_case("IF")
                    && n.eq_ignore_ascii_case("NOT")
                    && e.eq_ignore_ascii_case("EXISTS") =>
            {
                *name
            }
            [c, s, name, ..] if c.eq_ignore_ascii_case("CREATE") && s.eq_ignore_ascii_case("SCHEMA") => *name,
            _ => continue,
        };
        let ident = name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        if ident && !name.eq_ignore_ascii_case("IF") && !name.eq_ignore_ascii_case("AUTHORIZATION") {
            let name = name.to_ascii_lowercase();
            if !out.contains(&name) {
                out.push(name);
            }
        }
    }
    out
}

/// `sql` with every comment (`--`, nested `/* */`), string (`'…'` with `''`, `E'…'`
/// with backslash escapes), quoted identifier and dollar-quoted body replaced by
/// spaces; an unterminated one runs to the end.
fn blank_non_code(sql: &str) -> String {
    let b = sql.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let start = i;
        if b[i..].starts_with(b"--") {
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
        } else if b[i..].starts_with(b"/*") {
            let mut depth = 0;
            while i < b.len() {
                if b[i..].starts_with(b"/*") {
                    depth += 1;
                    i += 2;
                } else if b[i..].starts_with(b"*/") {
                    depth -= 1;
                    i += 2;
                    if depth == 0 {
                        break;
                    }
                } else {
                    i += 1;
                }
            }
        } else if b[i] == b'\'' || b[i] == b'"' {
            let quote = b[i];
            let escapes = quote == b'\''
                && i > 0
                && b[i - 1].eq_ignore_ascii_case(&b'e')
                && (i < 2 || !(b[i - 2].is_ascii_alphanumeric() || b[i - 2] == b'_'));
            i += 1;
            while i < b.len() {
                if escapes && b[i] == b'\\' {
                    i += 2;
                } else if b[i] == quote {
                    i += 1;
                    if b.get(i) != Some(&quote) {
                        break;
                    }
                    i += 1;
                } else {
                    i += 1;
                }
            }
        } else if let Some(tag_len) = dollar_tag(&b[i..]) {
            let tag = &b[i..i + tag_len];
            i += tag_len;
            while i < b.len() && !b[i..].starts_with(tag) {
                i += 1;
            }
            i = (i + tag_len).min(b.len());
        } else {
            out.push(b[i]);
            i += 1;
            continue;
        }
        out.extend(std::iter::repeat_n(b' ', i.min(b.len()) - start));
        i = i.min(b.len());
    }
    // Only ASCII bytes were replaced, by ASCII spaces, over whole runs.
    String::from_utf8_lossy(&out).into_owned()
}

/// The length of the `$tag$` opening a dollar quote at the start of `b` (`$$` or
/// `$<ident>$`; `$1` is a parameter, not a quote).
fn dollar_tag(b: &[u8]) -> Option<usize> {
    if b.first() != Some(&b'$') {
        return None;
    }
    let ident = b[1..]
        .iter()
        .take_while(|&&c| c.is_ascii_alphanumeric() || c == b'_' || c >= 0x80)
        .count();
    if ident > 0 && b[1].is_ascii_digit() {
        return None;
    }
    (b.get(1 + ident) == Some(&b'$')).then_some(ident + 2)
}

fn is_lock_timeout(err: &sqlx::Error) -> bool {
    matches!(err, sqlx::Error::Database(db) if db.code().as_deref() == Some("55P03"))
}

fn step_error(err: sqlx::Error, step: &str, lock_timeout: &str) -> anyhow::Error {
    if is_lock_timeout(&err) {
        anyhow::Error::new(err).context(lock_timeout_message(step, lock_timeout))
    } else {
        anyhow::Error::new(err).context(format!("module DDL failed at {step}"))
    }
}

impl Ddl {
    pub fn new(pool: &PgPool) -> Self {
        Ddl {
            pool: pool.clone(),
            steps: Vec::new(),
        }
    }

    /// Idempotent statements: `CREATE SCHEMA/TABLE IF NOT EXISTS`,
    /// `CREATE OR REPLACE FUNCTION`, `ON CONFLICT DO NOTHING` seeds.
    /// Multi-statement text is allowed.
    pub fn sql(mut self, sql: &'static str) -> Self {
        self.steps.push(Step::Sql(sql));
        self
    }

    /// Runs `create_sql` only when `to_regclass(qualified_name)` is NULL.
    ///
    /// # Panics
    /// When `qualified_name` is not `<schema>.<index>` or `create_sql` does not
    /// contain `INDEX <index> ON <schema>.` (ASCII case-insensitive, whitespace
    /// collapsed): a mismatch would skip the creation forever.
    pub fn index(mut self, qualified_name: &'static str, create_sql: &'static str) -> Self {
        let (schema, index) = qualified_name
            .split_once('.')
            .filter(|(s, i)| !s.is_empty() && !i.is_empty() && !i.contains('.'))
            .unwrap_or_else(|| panic!("Ddl::index: {qualified_name:?} must be `<schema>.<index>`"));
        let needle = format!("INDEX {index} ON {schema}.").to_ascii_uppercase();
        assert!(
            collapse_whitespace(create_sql).to_ascii_uppercase().contains(&needle),
            "Ddl::index: create_sql for {qualified_name} must contain `{needle}`: {create_sql}"
        );
        self.steps.push(Step::Index {
            qualified_name,
            create_sql,
        });
        self
    }

    /// Runs `create_sql` only when `table` has no non-internal trigger `name`.
    ///
    /// # Panics
    /// When `create_sql` does not contain `TRIGGER <name> ` and ` ON <table> `
    /// (ASCII case-insensitive, whitespace collapsed): a mismatch would skip the
    /// creation forever.
    pub fn trigger(mut self, table: &'static str, name: &'static str, create_sql: &'static str) -> Self {
        let text = format!(" {} ", collapse_whitespace(create_sql)).to_ascii_uppercase();
        for needle in [format!(" TRIGGER {name} "), format!(" ON {table} ")] {
            let needle = needle.to_ascii_uppercase();
            assert!(
                text.contains(&needle),
                "Ddl::trigger: create_sql for {name} on {table} must contain `{}`: {create_sql}",
                needle.trim()
            );
        }
        self.steps.push(Step::Trigger {
            table,
            name,
            create_sql,
        });
        self
    }

    /// The forward migration boot may run: every `;`-separated statement of
    /// `statements` is the one additive form the `migrationform` grammar accepts: a
    /// new `<col> <type>` on `<schema>.<table>`, if not exists, with an optional
    /// `NULL` or constant `DEFAULT`. Each runs only when the column is missing
    /// from `pg_attribute`, at its place in builder order (see [`Ddl`]: after its
    /// table's `CREATE TABLE`, before what uses the column). archcheck rule 22 allows the
    /// form only in a `*_MIGRATIONS` const passed here, on the module's own
    /// schema; each one ships with the owner's go. Whatever the gate read, the runner
    /// checks the value it got: every table must lie in a schema an earlier
    /// [`Ddl::sql`] step of this same `Ddl` creates (`CREATE SCHEMA`), so a migration
    /// never touches another module's schema.
    ///
    /// # Panics
    /// When a statement is outside the form: no `NOT NULL`, non-constant default,
    /// constraint, `DROP`, `ALTER COLUMN`, type change, `RENAME` or second
    /// subcommand; or when its schema is not one an earlier `sql` step creates (a
    /// `Ddl` with no `CREATE SCHEMA` step refuses every migration).
    pub fn migration(mut self, statements: &'static str) -> Self {
        let columns = migrationform::parse(statements).unwrap_or_else(|why| panic!("Ddl::migration: {why}"));
        let created: Vec<String> = self
            .steps
            .iter()
            .filter_map(|s| match s {
                Step::Sql(sql) => Some(created_schemas(sql)),
                _ => None,
            })
            .flatten()
            .collect();
        for column in &columns {
            assert!(
                created.contains(&column.schema),
                "Ddl::migration: {}.{} is not in a schema this Ddl creates before it ({}) — a \
                 forward migration adds columns to its own module's tables only",
                column.qualified_table(),
                column.column,
                if created.is_empty() {
                    "no earlier `CREATE SCHEMA` step".to_string()
                } else {
                    created.join(", ")
                }
            );
        }
        self.steps.push(Step::Migration(columns));
        self
    }

    /// Runs the steps under `MODULE_MIGRATE_LOCK_TIMEOUT`.
    pub async fn run(self) -> anyhow::Result<()> {
        self.run_with_lock_timeout(MODULE_MIGRATE_LOCK_TIMEOUT).await
    }

    /// [`Ddl::run`] with the `lock_timeout` GUC value as a parameter. `t` is a
    /// trusted crate-internal/test string spliced into `SET LOCAL`, which takes
    /// no bind parameter.
    pub(crate) async fn run_with_lock_timeout(self, t: &str) -> anyhow::Result<()> {
        assert!(
            !t.is_empty() && t.chars().all(|c| c.is_ascii_alphanumeric()),
            "Ddl: lock_timeout {t:?} must be ASCII alphanumeric (digits + unit, e.g. \"60s\")"
        );

        // A failed step drops `tx`, whose Drop rolls back before the connection
        // returns to the pool.
        let mut tx = self.pool.begin().await.context("module DDL: begin")?;
        sqlx::query(sqlx::AssertSqlSafe(format!("SET LOCAL lock_timeout = '{t}'")))
            .execute(&mut *tx)
            .await
            .context("module DDL: set lock_timeout")?;
        sqlx::query("SELECT pg_advisory_xact_lock($1)")
            .bind(DDL_LOCK_KEY)
            .execute(&mut *tx)
            .await
            .map_err(|e| step_error(e, ADVISORY_LOCK_STEP, t))?;

        for step in &self.steps {
            let create_sql = match step {
                Step::Sql(sql) => Some(*sql),
                Step::Migration(columns) => {
                    for column in columns {
                        let missing: bool = sqlx::query_scalar(
                            "SELECT NOT EXISTS (SELECT 1 FROM pg_attribute \
                             WHERE attrelid = $1::regclass AND attname = $2 AND NOT attisdropped)",
                        )
                        .bind(column.qualified_table())
                        .bind(&column.column)
                        .fetch_one(&mut *tx)
                        .await
                        .map_err(|e| step_error(e, &step.label(), t))?;
                        if missing {
                            sqlx::Executor::execute(&mut *tx, sqlx::AssertSqlSafe(column.statement.clone()))
                                .await
                                .map_err(|e| step_error(e, &step.label(), t))?;
                        }
                    }
                    None
                }
                Step::Index {
                    qualified_name,
                    create_sql,
                } => {
                    let missing: bool = sqlx::query_scalar("SELECT to_regclass($1) IS NULL")
                        .bind(*qualified_name)
                        .fetch_one(&mut *tx)
                        .await
                        .map_err(|e| step_error(e, &step.label(), t))?;
                    missing.then_some(*create_sql)
                }
                Step::Trigger {
                    table,
                    name,
                    create_sql,
                } => {
                    let missing: bool = sqlx::query_scalar(
                        "SELECT NOT EXISTS (SELECT 1 FROM pg_trigger \
                         WHERE tgrelid = $1::regclass AND tgname = $2 AND NOT tgisinternal)",
                    )
                    .bind(*table)
                    .bind(*name)
                    .fetch_one(&mut *tx)
                    .await
                    .map_err(|e| step_error(e, &step.label(), t))?;
                    missing.then_some(*create_sql)
                }
            };
            if let Some(sql) = create_sql {
                // A bare `&str` with no arguments runs over the simple-query
                // protocol, so multi-statement text works as with `raw_sql`
                // (sqlx-postgres-0.8.6 `connection/executor.rs:280-282`), and
                // unlike `raw_sql(..).execute(&mut PgConnection)` its future is
                // `Send`.
                sqlx::Executor::execute(&mut *tx, sql)
                    .await
                    .map_err(|e| step_error(e, &step.label(), t))?;
            }
        }

        tx.commit().await.context("module DDL: commit")
    }
}

/// Module `migrate` futures cross `#[async_trait]`, which requires `Send`.
#[allow(dead_code)]
fn run_future_is_send(ddl: Ddl) -> impl std::future::Future<Output = anyhow::Result<()>> + Send {
    ddl.run()
}

#[cfg(test)]
#[path = "ddl_tests.rs"]
mod tests;

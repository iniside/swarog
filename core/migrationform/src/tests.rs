use super::*;

fn refused(text: &str) -> String {
    parse(text).expect_err(text)
}

#[test]
fn accepts_each_shape_of_the_form() {
    for (text, column) in [
        (
            "ALTER TABLE store.orders ADD COLUMN IF NOT EXISTS return_url text",
            "return_url",
        ),
        ("alter table store.orders add column if not exists n bigint null", "n"),
        (
            "ALTER TABLE store.orders ADD COLUMN IF NOT EXISTS n bigint DEFAULT 0",
            "n",
        ),
        (
            "ALTER TABLE store.orders ADD COLUMN IF NOT EXISTS n numeric(10,2) DEFAULT -1.5",
            "n",
        ),
        (
            "ALTER TABLE store.orders ADD COLUMN IF NOT EXISTS f boolean DEFAULT false",
            "f",
        ),
        (
            "ALTER TABLE store.orders ADD COLUMN IF NOT EXISTS s text DEFAULT 'it''s'",
            "s",
        ),
        (
            "ALTER TABLE store.orders ADD COLUMN IF NOT EXISTS j jsonb DEFAULT '{}'::jsonb",
            "j",
        ),
        (
            "ALTER TABLE store.orders ADD COLUMN IF NOT EXISTS a text[] DEFAULT '{}'",
            "a",
        ),
        (
            "ALTER TABLE store.orders ADD COLUMN IF NOT EXISTS t timestamp with time zone",
            "t",
        ),
    ] {
        let got = parse(text).unwrap_or_else(|e| panic!("{text}: {e}"));
        assert_eq!(got.len(), 1, "{text}");
        assert_eq!(got[0].schema, "store", "{text}");
        assert_eq!(got[0].table, "orders", "{text}");
        assert_eq!(got[0].column, column, "{text}");
    }
}

#[test]
fn splits_statements_and_keeps_each_as_written() {
    let got =
        parse("ALTER TABLE S.T ADD COLUMN IF NOT EXISTS A int;\n  ALTER TABLE s.t\n ADD COLUMN IF NOT EXISTS b text;")
            .unwrap();
    assert_eq!(got.iter().map(|c| c.column.as_str()).collect::<Vec<_>>(), ["a", "b"]);
    assert_eq!(got[0].qualified_table(), "s.t");
    assert_eq!(got[1].statement, "ALTER TABLE s.t\n ADD COLUMN IF NOT EXISTS b text");
}

/// The executed text is the original, so a string default keeps its inner whitespace.
#[test]
fn a_string_default_keeps_its_whitespace() {
    let got = parse("ALTER TABLE s.t ADD COLUMN IF NOT EXISTS c text DEFAULT 'a   b'").unwrap();
    assert_eq!(
        got[0].statement,
        "ALTER TABLE s.t ADD COLUMN IF NOT EXISTS c text DEFAULT 'a   b'"
    );
}

#[test]
fn accepts_each_allowlisted_type() {
    for ty in [
        "text",
        "varchar(64)",
        "VARCHAR (64)",
        "boolean",
        "smallint",
        "integer",
        "int",
        "bigint",
        "numeric",
        "numeric(10)",
        "numeric(10, 2)",
        "real",
        "double precision",
        "date",
        "timestamp",
        "timestamptz",
        "timestamp with time zone",
        "uuid",
        "jsonb",
        "bytea",
        "text[]",
        "bigint[]",
    ] {
        let text = format!("ALTER TABLE s.t ADD COLUMN IF NOT EXISTS c {ty}");
        parse(&text).unwrap_or_else(|e| panic!("{text}: {e}"));
    }
}

/// `serial` types create a sequence and fill every row from it (a table rewrite under
/// ACCESS EXCLUSIVE); every name off the allowlist is refused too.
#[test]
fn refuses_serial_and_every_unlisted_type() {
    for ty in [
        "serial",
        "bigserial",
        "smallserial",
        "SERIAL",
        "serial4",
        "serial8",
        "money",
        "xml",
        "varchar(n)",
        "numeric(10,2,3)",
        "text[][]",
        "int4range",
        "s.custom_type",
    ] {
        let why = refused(&format!("ALTER TABLE s.t ADD COLUMN IF NOT EXISTS c {ty}"));
        assert!(!why.is_empty(), "{ty}");
    }
    let why = refused("ALTER TABLE s.t ADD COLUMN IF NOT EXISTS c bigserial");
    assert!(why.contains("allowlist"), "{why}");
    // A cast in the default is held to the same list.
    refused("ALTER TABLE s.t ADD COLUMN IF NOT EXISTS c text DEFAULT 'x'::regclass");
}

/// Lengths and precisions outside Postgres' limits would pass the gate and fail at boot.
#[test]
fn refuses_out_of_range_lengths_and_precisions() {
    for ty in [
        "varchar(0)",
        "varchar(10485761)",
        "varchar(99999999999999999999999)",
        "numeric(0)",
        "numeric(1001)",
        "numeric(0,0)",
        "numeric(10,1001)",
    ] {
        let why = refused(&format!("ALTER TABLE s.t ADD COLUMN IF NOT EXISTS c {ty}"));
        assert!(why.contains("allowlist"), "{ty}: {why}");
    }
    for ty in [
        "varchar(1)",
        "varchar(10485760)",
        "numeric(1)",
        "numeric(1000,1000)",
        "numeric(5,0)",
    ] {
        assert!(
            parse(&format!("ALTER TABLE s.t ADD COLUMN IF NOT EXISTS c {ty}")).is_ok(),
            "{ty}"
        );
    }
}

#[test]
fn refuses_a_backslash_in_a_string_default() {
    refused(r"ALTER TABLE s.t ADD COLUMN IF NOT EXISTS c text DEFAULT 'a\'");
}

/// Only Postgres' lexer whitespace separates words: a no-break space stays inside
/// the word, where the grammar refuses it.
#[test]
fn a_non_ascii_space_is_not_whitespace() {
    refused("ALTER TABLE s.t ADD COLUMN IF NOT EXISTS c\u{a0}text");
}

#[test]
fn refuses_every_other_form() {
    for text in [
        "",
        " ; ",
        "ALTER TABLE s.t ADD COLUMN c int",
        "ALTER TABLE s.t ADD IF NOT EXISTS c int",
        "ALTER TABLE t ADD COLUMN IF NOT EXISTS c int",
        "ALTER TABLE \"s\".t ADD COLUMN IF NOT EXISTS c int",
        "ALTER TABLE s.t ADD COLUMN IF NOT EXISTS c int NOT NULL",
        "ALTER TABLE s.t ADD COLUMN IF NOT EXISTS c int DEFAULT 0 NOT NULL",
        "ALTER TABLE s.t ADD COLUMN IF NOT EXISTS c int DEFAULT now()",
        "ALTER TABLE s.t ADD COLUMN IF NOT EXISTS c int REFERENCES s.u (id)",
        "ALTER TABLE s.t ADD COLUMN IF NOT EXISTS c int PRIMARY KEY",
        "ALTER TABLE s.t ADD COLUMN IF NOT EXISTS c int UNIQUE",
        "ALTER TABLE s.t ADD COLUMN IF NOT EXISTS c int CHECK (c > 0)",
        "ALTER TABLE s.t ADD COLUMN IF NOT EXISTS c int GENERATED ALWAYS AS (1) STORED",
        "ALTER TABLE s.t ADD COLUMN IF NOT EXISTS c int, DROP COLUMN d",
        "ALTER TABLE s.t ADD COLUMN IF NOT EXISTS c",
        "ALTER TABLE s.t DROP COLUMN c",
        "ALTER TABLE s.t ALTER COLUMN c TYPE bigint",
        "ALTER TABLE s.t RENAME COLUMN c TO d",
        "ALTER TABLE s.t ADD CONSTRAINT k UNIQUE (c)",
        "ALTER INDEX s.i RENAME TO j",
        "ALTER TABLE s.t ADD COLUMN IF NOT EXISTS c int; DROP TABLE s.t",
        "UPDATE s.t SET c = 1",
    ] {
        refused(text);
    }
}

#[test]
fn a_refusal_names_the_offending_statement() {
    let why = refused("ALTER TABLE s.t ADD COLUMN IF NOT EXISTS c int; ALTER TABLE s.t DROP COLUMN d");
    assert!(why.contains("ALTER TABLE s.t DROP COLUMN d"), "{why}");
}

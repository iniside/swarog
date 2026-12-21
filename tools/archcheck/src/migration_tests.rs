//! Rule 22's sanctioned forward migration: the exact form is allowed only in a
//! `*_MIGRATIONS` const passed to `.migration(` on the file's own schema.

use crate::locking_ddl_violations;

const STORE: &str = "modules/store/src/lib.rs";

fn violations(rel: &str, text: &str) -> Vec<String> {
    locking_ddl_violations(rel, text)
}

/// The `ALTER TABLE` and `ADD COLUMN` refusals both fire for `text`.
fn assert_form_refused(rel: &str, text: &str) {
    let v = violations(rel, text);
    for phrase in ["`ALTER TABLE`", "`ADD COLUMN`"] {
        assert!(
            v.iter().any(|x| x.contains(phrase)),
            "no {phrase} refusal in {v:?} for {text}"
        );
    }
}

const RUN: &str = "\nfn migrate(p: &PgPool) { Ddl::new(p).sql(SCHEMA_DDL).migration(STORE_MIGRATIONS).run(); }\n";

fn with_run(item: &str) -> String {
    format!("{item}{RUN}")
}

#[test]
fn migration_const_passed_to_migration_on_the_own_schema_passes() {
    // The module directory names the schema when the file declares none.
    let text = with_run(
        r#"const STORE_MIGRATIONS: &str = "ALTER TABLE store.orders ADD COLUMN IF NOT EXISTS return_url text";"#,
    );
    assert_eq!(violations(STORE, &text), Vec::<String>::new());

    // Several statements, a literal spanning two lines, a default, and the file's own
    // CREATE SCHEMA.
    let text = with_run(concat!(
        "const SCHEMA_DDL: &str = \"CREATE SCHEMA IF NOT EXISTS store; CREATE TABLE IF NOT EXISTS store.orders (id int);\";\n",
        "const STORE_MIGRATIONS: &str = \"ALTER TABLE store.orders ADD COLUMN IF NOT EXISTS a text;\n",
        "    alter table store.orders add column if not exists n bigint default 0;\";\n",
    ));
    assert_eq!(violations(STORE, &text), Vec::<String>::new());

    // A raw string in a static typed `&'static str`.
    let text = r##"static STORE_MIGRATIONS: &'static str = r#"ALTER TABLE store.users ADD COLUMN IF NOT EXISTS seen boolean DEFAULT false"#;
fn migrate(p: &PgPool) { Ddl::new(p).migration(STORE_MIGRATIONS).run(); }
"##;
    assert_eq!(violations(STORE, text), Vec::<String>::new());
}

/// The item's value must BE its one literal: a `concat!` whose only string literal is
/// in the form, with char literals spelling a second statement on `erp.t`, compiles
/// to two statements the gate never read.
#[test]
fn a_migrations_item_that_is_not_one_bare_literal_is_refused() {
    let erp: String = "ALTER TABLE erp.t ADD COLUMN IF NOT EXISTS b2 text"
        .chars()
        .map(|c| format!("'{c}'"))
        .collect::<Vec<_>>()
        .join(", ");
    let concat = format!(
        "const B_MIGRATIONS: &str = concat!(\"ALTER TABLE store.orders ADD COLUMN IF NOT EXISTS b1 text\", ';', {erp});\n\
         fn migrate(p: &PgPool) {{ Ddl::new(p).migration(B_MIGRATIONS).run(); }}\n"
    );
    assert_form_refused(STORE, &concat);
    let v = violations(STORE, &concat);
    assert!(v.iter().any(|x| x.contains("`.migration(B_MIGRATIONS)`")), "{v:?}");
    for item in [
        // A comment inside the item.
        r#"const STORE_MIGRATIONS: &str = /* x */ "ALTER TABLE store.orders ADD COLUMN IF NOT EXISTS c text";"#,
        // A block expression.
        r#"const STORE_MIGRATIONS: &str = { "ALTER TABLE store.orders ADD COLUMN IF NOT EXISTS c text" };"#,
        // A parenthesized expression.
        r#"const STORE_MIGRATIONS: &str = ("ALTER TABLE store.orders ADD COLUMN IF NOT EXISTS c text");"#,
        r#"static mut STORE_MIGRATIONS: &str = "ALTER TABLE store.orders ADD COLUMN IF NOT EXISTS c text";"#,
    ] {
        assert_form_refused(STORE, &with_run(item));
    }
}

/// A `.migration(` argument is only the bare name of a sanctioned item of this file:
/// an inline literal whose `\x20` escapes hide the phrases from the text scan would
/// otherwise reach the runner on a foreign schema.
#[test]
fn a_migration_call_argument_other_than_a_sanctioned_bare_name_is_refused() {
    let call_refused = |rel: &str, text: &str, arg: &str| {
        let v = violations(rel, text);
        assert!(
            v.iter().any(|x| x.contains(&format!("`.migration({arg})`"))),
            "{arg}: {v:?}"
        );
    };
    let inline = r#"fn migrate(p: &PgPool) { Ddl::new(p).migration("ALTER\x20TABLE erp.t ADD\x20COLUMN IF NOT EXISTS c1 text").run(); }
"#;
    call_refused(
        STORE,
        inline,
        r#""ALTER\x20TABLE erp.t ADD\x20COLUMN IF NOT EXISTS c1 text""#,
    );
    let good = r#"const STORE_MIGRATIONS: &str = "ALTER TABLE store.orders ADD COLUMN IF NOT EXISTS c text";
"#;
    for (call, arg) in [
        ("self::STORE_MIGRATIONS", "self::STORE_MIGRATIONS"),
        ("&STORE_MIGRATIONS", "&STORE_MIGRATIONS"),
        ("OTHER_MIGRATIONS", "OTHER_MIGRATIONS"),
        ("STORE_COLUMNS", "STORE_COLUMNS"),
    ] {
        let text = format!(
            "{good}const STORE_COLUMNS: &str = \"x\";\nfn m(p: &PgPool) {{ Ddl::new(p).migration({call}).run(); }}\n"
        );
        call_refused(STORE, &text, arg);
    }
    // A same-named item elsewhere in the file that the gate does not sanction (here an
    // escaped one in another module) makes the bare name ambiguous.
    let shadowed = format!(
        "mod a {{ {good} fn m(p: &PgPool) {{ Ddl::new(p).migration(STORE_MIGRATIONS).run(); }} }}\n\
         mod b {{ const STORE_MIGRATIONS: &str = \"ALTER\\x20TABLE erp.t ADD\\x20COLUMN IF NOT EXISTS c text\"; \
         fn m(p: &PgPool) {{ Ddl::new(p).migration(STORE_MIGRATIONS).run(); }} }}\n"
    );
    call_refused(STORE, &shadowed, "STORE_MIGRATIONS");
    // The sanctioned bare name passes.
    assert_eq!(violations(STORE, &with_run(good.trim_end())), Vec::<String>::new());
}

/// Outside `modules/` no file owns a schema, so a `*_DDL` item (here an unused one)
/// cannot claim one and every forward migration is refused.
#[test]
fn no_forward_migration_is_sanctioned_outside_modules() {
    let text = concat!(
        "#[allow(dead_code)]\n",
        "const FAKE_DDL: &str = \"CREATE SCHEMA IF NOT EXISTS store;\";\n",
        "const STORE_MIGRATIONS: &str = \"ALTER TABLE store.orders ADD COLUMN IF NOT EXISTS c text\";\n",
        "fn migrate(p: &PgPool) { Ddl::new(p).migration(STORE_MIGRATIONS).run(); }\n",
    );
    for rel in [
        "cmd/server/src/main.rs",
        "core/admin/src/lib.rs",
        "core/foo/src/lib.rs",
        "tools/x/src/main.rs",
    ] {
        assert_form_refused(rel, text);
        let v = violations(rel, text);
        assert!(
            v.iter().any(|x| x.contains("`.migration(STORE_MIGRATIONS)`")),
            "{rel}: {v:?}"
        );
    }
}

#[test]
fn the_form_outside_a_migrations_const_is_refused() {
    let in_ddl = r#"const STORE_DDL: &str = "ALTER TABLE store.orders ADD COLUMN IF NOT EXISTS c text";
fn migrate(p: &PgPool) { Ddl::new(p).sql(STORE_DDL).run(); }
"#;
    assert_form_refused(STORE, in_ddl);
    let unsuffixed = r#"const STORE_COLUMNS: &str = "ALTER TABLE store.orders ADD COLUMN IF NOT EXISTS c text";
fn migrate(p: &PgPool) { Ddl::new(p).migration(STORE_COLUMNS).run(); }
"#;
    assert_form_refused(STORE, unsuffixed);
    // A sanctioned const does not excuse the same text elsewhere in the file.
    let text = with_run(concat!(
        "const STORE_MIGRATIONS: &str = \"ALTER TABLE store.orders ADD COLUMN IF NOT EXISTS c text\";\n",
        "// ALTER TABLE store.orders ADD COLUMN IF NOT EXISTS d text\n",
    ));
    let v = violations(STORE, &text);
    assert_eq!(v.len(), 2, "{v:?}");
    assert!(v.iter().all(|x| x.starts_with("modules/store/src/lib.rs:2:")), "{v:?}");
}

#[test]
fn a_migrations_const_not_passed_to_migration_alone_is_refused() {
    let to_sql = r#"const STORE_MIGRATIONS: &str = "ALTER TABLE store.orders ADD COLUMN IF NOT EXISTS c text";
fn migrate(p: &PgPool) { Ddl::new(p).sql(STORE_MIGRATIONS).run(); }
"#;
    assert_form_refused(STORE, to_sql);
    assert!(
        violations(STORE, to_sql)
            .iter()
            .any(|x| x.contains("`STORE_MIGRATIONS` is used outside a `.migration(`")),
        "{:?}",
        violations(STORE, to_sql)
    );
    let both = with_run(
        r#"const STORE_MIGRATIONS: &str = "ALTER TABLE store.orders ADD COLUMN IF NOT EXISTS c text";
fn again(p: &PgPool) { Ddl::new(p).sql(STORE_MIGRATIONS).run(); }"#,
    );
    assert_form_refused(STORE, &both);
    let unused = r#"const STORE_MIGRATIONS: &str = "ALTER TABLE store.orders ADD COLUMN IF NOT EXISTS c text";"#;
    assert_form_refused(STORE, unused);
}

#[test]
fn the_form_on_a_foreign_schema_is_refused() {
    let text =
        with_run(r#"const STORE_MIGRATIONS: &str = "ALTER TABLE accounts.users ADD COLUMN IF NOT EXISTS c text";"#);
    assert_form_refused(STORE, &text);
    // The file's declared schema wins over the module directory.
    let text = with_run(concat!(
        "const SCHEMA_DDL: &str = \"CREATE SCHEMA IF NOT EXISTS shop;\";\n",
        "const STORE_MIGRATIONS: &str = \"ALTER TABLE store.orders ADD COLUMN IF NOT EXISTS c text\";\n",
    ));
    assert_form_refused(STORE, &text);
    // No schema at all outside modules/: nothing is the file's own.
    let text =
        with_run(r#"const STORE_MIGRATIONS: &str = "ALTER TABLE store.orders ADD COLUMN IF NOT EXISTS c text";"#);
    assert_form_refused("core/foo/src/lib.rs", &text);
}

#[test]
fn every_other_statement_in_a_migrations_const_is_refused() {
    for statement in [
        "ALTER TABLE store.orders ADD COLUMN c text",
        "ALTER TABLE store.orders ADD COLUMN IF NOT EXISTS c text NOT NULL",
        "ALTER TABLE store.orders ADD COLUMN IF NOT EXISTS c text, DROP COLUMN d",
        "ALTER TABLE store.orders ADD COLUMN IF NOT EXISTS c text; ALTER TABLE store.orders DROP COLUMN d",
    ] {
        let text = with_run(&format!("const STORE_MIGRATIONS: &str = \"{statement}\";"));
        assert_form_refused(STORE, &text);
    }
    for (statement, phrase) in [
        ("ALTER TABLE store.orders DROP COLUMN d", "`ALTER TABLE`"),
        ("ALTER TABLE store.orders ALTER COLUMN d TYPE bigint", "`ALTER TABLE`"),
        ("ALTER INDEX store.orders_idx RENAME TO o_idx", "`ALTER INDEX`"),
    ] {
        let text = with_run(&format!("const STORE_MIGRATIONS: &str = \"{statement}\";"));
        let v = violations(STORE, &text);
        assert!(
            v.iter().any(|x| x.contains(phrase)),
            "no {phrase} refusal in {v:?} for {statement}"
        );
    }
}

#[test]
fn a_ddl_const_may_not_reach_migration() {
    let text = r#"const SCHEMA_DDL: &str = "CREATE SCHEMA IF NOT EXISTS store;";
fn migrate(p: &PgPool) { Ddl::new(p).migration(SCHEMA_DDL).run(); }
"#;
    let v = violations(STORE, text);
    assert!(
        v.iter().any(|x| x.contains("`SCHEMA_DDL` is used outside a `.sql(`")),
        "{v:?}"
    );
}

/// The gate reads a literal as the compiler builds it: `\x27` / `\x3b` escapes that
/// compile to `';` would otherwise hide a second statement on `erp.t` inside what the
/// source shows as one string DEFAULT.
#[test]
fn an_escape_cannot_smuggle_a_statement_past_the_gate() {
    let text = with_run(
        r#"const STORE_MIGRATIONS: &str = "ALTER TABLE store.orders ADD COLUMN IF NOT EXISTS c text DEFAULT 'x\x27\x3b ALTER TABLE erp.t ADD COLUMN IF NOT EXISTS y text DEFAULT \x27z'";"#,
    );
    assert_form_refused(STORE, &text);
}

/// A `\` line continuation is an escape too: refused even when the statement it
/// joins is in the form, so no continuation can carry text across lines unseen.
#[test]
fn a_line_continuation_in_a_migrations_literal_is_refused() {
    let text = with_run(concat!(
        "const STORE_MIGRATIONS: &str = \"ALTER TABLE store.orders ADD COLUMN IF NOT EXISTS c text DEFAULT 'x\\x27\\x3b \\\n",
        "    ALTER TABLE erp.t ADD COLUMN IF NOT EXISTS y text DEFAULT \\x27z'\";\n",
    ));
    assert_form_refused(STORE, &text);
    let text = with_run(concat!(
        "const STORE_MIGRATIONS: &str = \"ALTER TABLE store.orders \\\n",
        "    ADD COLUMN IF NOT EXISTS c text\";\n",
    ));
    assert_form_refused(STORE, &text);
    // A raw literal is read as written: its backslash reaches the grammar, which refuses
    // it in a string DEFAULT.
    let text = with_run(concat!(
        "const STORE_MIGRATIONS: &str = r#\"ALTER TABLE store.orders\n",
        "    ADD COLUMN IF NOT EXISTS c text DEFAULT 'a\\b'\"#;\n",
    ));
    assert_form_refused(STORE, &text);
}

/// The own schema comes from `*_DDL` code only: a comment, or a literal outside a
/// `*_DDL` item, claiming another schema claims nothing.
#[test]
fn a_comment_cannot_claim_the_own_schema() {
    // modules/: the comment does not override the directory.
    let text = with_run(concat!(
        "// CREATE SCHEMA IF NOT EXISTS accounts;\n",
        "const STORE_MIGRATIONS: &str = \"ALTER TABLE accounts.users ADD COLUMN IF NOT EXISTS c text\";\n",
    ));
    assert_form_refused(STORE, &text);
    // core/: a comment or a non-DDL literal gives no own schema at all.
    for claim in [
        "/* CREATE SCHEMA IF NOT EXISTS erp; */\n",
        "// CREATE SCHEMA IF NOT EXISTS erp;\n",
        "const NOTE: &str = \"CREATE SCHEMA IF NOT EXISTS erp;\";\n",
    ] {
        let text = with_run(&format!(
            "{claim}const ERP_MIGRATIONS: &str = \"ALTER TABLE erp.t ADD COLUMN IF NOT EXISTS c text\";\n"
        ))
        .replace("STORE_MIGRATIONS", "ERP_MIGRATIONS");
        assert_form_refused("core/foo/src/lib.rs", &text);
    }
}

#[test]
fn the_migration_form_owner_must_stay_dependency_free() {
    use crate::migrations::manifest_dependency_violations;
    let clean = "[package]\nname = \"migrationform\"\n\n# none\n[dependencies]\n";
    assert_eq!(
        manifest_dependency_violations("m/Cargo.toml", clean),
        Vec::<String>::new()
    );
    for manifest in [
        "[dependencies]\nsqlx = \"0.9\"\n",
        "[dependencies.sqlx]\nversion = \"0.9\"\n",
        "[build-dependencies]\ncc = \"1\"\n",
        "[target.'cfg(unix)'.dependencies]\nlibc = \"0.2\"\n",
        "[package]\nname = \"m\"\ndependencies.sqlx = \"0.9\"\n",
    ] {
        let v = manifest_dependency_violations("m/Cargo.toml", manifest);
        assert!(!v.is_empty(), "{manifest}: {v:?}");
    }
    // The real crate holds.
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    assert_eq!(
        crate::migrations::migration_form_dependency_violations(&root),
        Vec::<String>::new()
    );
}

use lifecycle::Ddl;
use sqlx::PgPool;

/// `pg_trgm` lives in schema `tracker`, so `DROP SCHEMA tracker CASCADE` drops it with the
/// tables. An extension exists once per database: a `pg_trgm` another schema created first
/// would satisfy `IF NOT EXISTS` from there.
///
/// A project row is inserted before its creator grant: `granted` false is a pending
/// registration of `registered_by`. The CHECKs repeat `trackerapi`'s key rule and limits.
/// Plain `uuid` user columns, no cross-module FK.
const SCHEMA_DDL: &str = r#"
CREATE SCHEMA IF NOT EXISTS tracker;
CREATE EXTENSION IF NOT EXISTS pg_trgm WITH SCHEMA tracker;

CREATE TABLE IF NOT EXISTS tracker.projects (
    id            uuid        CONSTRAINT projects_pkey PRIMARY KEY,
    key           text        NOT NULL CONSTRAINT projects_key_check CHECK (key ~ '^[A-Z]{2,10}$'),
    name          text        NOT NULL
                              CONSTRAINT projects_name_check CHECK (octet_length(name) BETWEEN 1 AND 255),
    description   text        NOT NULL DEFAULT ''
                              CONSTRAINT projects_description_check CHECK (octet_length(description) <= 4096),
    public        boolean     NOT NULL DEFAULT false,
    registered_by uuid        NOT NULL,
    granted       boolean     NOT NULL DEFAULT false,
    created_at    timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS tracker.areas (
    id         uuid        CONSTRAINT areas_pkey PRIMARY KEY,
    project_id uuid        NOT NULL REFERENCES tracker.projects (id) ON DELETE CASCADE,
    name       text        NOT NULL CONSTRAINT areas_name_check CHECK (octet_length(name) BETWEEN 1 AND 255),
    archived   boolean     NOT NULL DEFAULT false,
    created_at timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS tracker.types (
    name        text     CONSTRAINT types_pkey PRIMARY KEY,
    description text     NOT NULL DEFAULT '',
    position    smallint NOT NULL,
    archived    boolean  NOT NULL DEFAULT false
);

CREATE TABLE IF NOT EXISTS tracker.flags (
    name        text     CONSTRAINT flags_pkey PRIMARY KEY,
    description text     NOT NULL DEFAULT '',
    position    smallint NOT NULL,
    archived    boolean  NOT NULL DEFAULT false
);

CREATE TABLE IF NOT EXISTS tracker.priorities (
    name        text     CONSTRAINT priorities_pkey PRIMARY KEY,
    description text     NOT NULL DEFAULT '',
    position    smallint NOT NULL,
    archived    boolean  NOT NULL DEFAULT false
);"#;

/// The default vocabulary of `docs/research/2026-12-06-1533-agent-tracker-vocabulary-summary.md`.
/// Insert-if-absent, so an operator's edit or archive survives every boot.
pub(crate) const VOCABULARY_SEED_DDL: &str = r#"
INSERT INTO tracker.types (name, description, position) VALUES
    ('feature', 'The capability does not exist at all.', 1),
    ('bug', 'The code contradicts its contract, documentation or intent: a wrong result, a wrong status, or orphaned data. Silent loss or misreporting of data is always a bug, even when a cap causes it.', 2),
    ('limit', 'The behaviour is as designed and visible (an error, a truncated flag, a log), and changing it needs a design decision.', 3),
    ('perf', 'The result is correct but too costly. The item should carry a measurement or a run as evidence.', 4),
    ('test-gap', 'Production behaviour is presumed right, but no test would fail if it broke.', 5),
    ('debt', 'No user-visible effect. Duplication, wording, stale docs and hand-kept lists.', 6),
    ('chore', 'Release, site, store page, repository housekeeping.', 7),
    ('content', 'Game data and authoring.', 8)
ON CONFLICT (name) DO NOTHING;

INSERT INTO tracker.flags (name, description, position) VALUES
    ('security', 'A security aspect; cuts across types.', 1),
    ('unconfirmed', 'An unconfirmed lead; replaces investigation.', 2)
ON CONFLICT (name) DO NOTHING;

INSERT INTO tracker.priorities (name, description, position) VALUES
    ('now', '', 1),
    ('next', '', 2),
    ('later', 'With a decision record, replaces Deferred.', 3)
ON CONFLICT (name) DO NOTHING;"#;

pub(crate) async fn migrate(pool: &PgPool) -> anyhow::Result<()> {
    Ddl::new(pool)
        .sql(SCHEMA_DDL)
        .index(
            "tracker.projects_key_idx",
            "CREATE UNIQUE INDEX projects_key_idx ON tracker.projects (key)",
        )
        .index(
            "tracker.areas_project_name_idx",
            "CREATE UNIQUE INDEX areas_project_name_idx ON tracker.areas (project_id, name)",
        )
        .sql(VOCABULARY_SEED_DDL)
        .run()
        .await?;
    Ok(())
}

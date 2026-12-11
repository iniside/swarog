use lifecycle::Ddl;
use sqlx::PgPool;

/// `pg_trgm` lives in schema `tracker`, so `DROP SCHEMA tracker CASCADE` drops it with the
/// tables. An extension exists once per database: a `pg_trgm` another schema created first
/// would satisfy `IF NOT EXISTS` from there.
///
/// A project row is inserted before its creator grant: `granted` false is a pending
/// registration of `registered_by`. The CHECKs repeat `trackerapi`'s key rule and limits.
/// Plain `uuid` user columns, no cross-module FK.
///
/// A deleted user's tombstone stays for good. A user's lock is `pg_advisory_xact_lock(1953655669,
/// hashtext(user_id::text))` (`0x74726b75`, "trku"). `insert_project` takes the user's lock and checks
/// the tombstone in one transaction, as the sweep deletes under the same lock, so a row inserted
/// without seeing the tombstone commits before the sweep reads the user's rows. Each statement of
/// a VOLATILE function reads a fresh snapshot, so the sweep's delete sees what committed while it
/// waited for a lock.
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
);

CREATE TABLE IF NOT EXISTS tracker.purged_users (
    user_id    uuid        CONSTRAINT purged_users_pkey PRIMARY KEY,
    created_at timestamptz NOT NULL DEFAULT now(),
    swept_at   timestamptz
);

CREATE OR REPLACE FUNCTION tracker.insert_project(
    p_key text, p_name text, p_description text, p_public boolean, p_by uuid)
RETURNS TABLE(out_id text, out_key text, out_name text, out_description text, out_public boolean,
              out_registered_by text, out_granted boolean, out_purged boolean)
LANGUAGE plpgsql VOLATILE AS $$
BEGIN
    PERFORM pg_advisory_xact_lock(1953655669, hashtext(p_by::text));
    IF EXISTS (SELECT 1 FROM tracker.purged_users WHERE user_id = p_by) THEN
        RETURN QUERY SELECT NULL::text, NULL::text, NULL::text, NULL::text, NULL::boolean, NULL::text, NULL::boolean, true;
        RETURN;
    END IF;
    RETURN QUERY WITH inserted AS (
        INSERT INTO tracker.projects AS p (id, key, name, description, public, registered_by)
        VALUES (gen_random_uuid(), p_key, p_name, p_description, p_public, p_by)
        ON CONFLICT (key) DO NOTHING
        RETURNING p.id::text, p.key, p.name, p.description, p.public, p.registered_by::text, p.granted
    )
    SELECT inserted.*, false FROM inserted;
END;
$$;

CREATE OR REPLACE FUNCTION tracker.sweep_purged_users(p_per_fire bigint)
RETURNS bigint
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
    v_users uuid[];
    v_key integer;
    v_deleted bigint;
BEGIN
    SELECT coalesce(array_agg(user_id ORDER BY user_id), '{}') INTO v_users
    FROM (SELECT user_id FROM tracker.purged_users WHERE swept_at IS NULL ORDER BY user_id LIMIT p_per_fire) pending;
    FOR v_key IN SELECT DISTINCT hashtext(u::text) FROM unnest(v_users) AS u ORDER BY 1 LOOP
        PERFORM pg_advisory_xact_lock(1953655669, v_key);
    END LOOP;
    WITH gone AS (
        DELETE FROM tracker.projects WHERE id IN (
            SELECT id FROM tracker.projects WHERE NOT granted AND registered_by = ANY(v_users)
            ORDER BY id LIMIT p_per_fire)
        RETURNING 1
    )
    SELECT count(*) INTO v_deleted FROM gone;
    UPDATE tracker.purged_users u SET swept_at = now()
    WHERE u.user_id = ANY(v_users)
      AND NOT EXISTS (SELECT 1 FROM tracker.projects p WHERE NOT p.granted AND p.registered_by = u.user_id);
    RETURN v_deleted;
END;
$$;"#;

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

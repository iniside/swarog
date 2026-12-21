use lifecycle::Ddl;
use sqlx::PgPool;

use crate::claim_schema::CLAIM_DDL;
use crate::close_schema::CLOSE_DDL;
use crate::commit_schema::COMMIT_DDL;
use crate::decision_schema::DECISION_DDL;
use crate::dedupe_schema::DEDUPE_DDL;
use crate::document_schema::{DOCUMENT_DDL, DOCUMENT_SEED_DDL, DOCUMENT_STATUS_DDL};
use crate::document_store::DOCUMENT_STORE_DDL;
use crate::item_schema::ITEM_DDL;
use crate::item_write_schema::ITEM_WRITE_DDL;
use crate::link_schema::LINK_DDL;
use crate::list_schema::LIST_DDL;
use crate::milestone_schema::{MILESTONE_DDL, MILESTONE_ITEM_DDL, MILESTONE_READ_DDL, MILESTONE_WRITE_DDL};
use crate::plan_edit_schema::PLAN_EDIT_DDL;
use crate::plan_schema::PLAN_DDL;
use crate::purge_schema::PURGE_DDL;
use crate::roadmap_schema::{ROADMAP_DDL, ROADMAP_WRITE_DDL};
use crate::saved_view_schema::{SAVED_VIEW_DDL, SAVED_VIEW_WRITE_DDL};
use crate::scope_schema::{AREA_PATHS_DDL, PROJECT_SCOPE_DDL};
use crate::step_event_schema::STEP_EVENT_DDL;
use crate::vocabulary_schema::VOCABULARY_DDL;

/// `pg_trgm` lives in schema `tracker`, so `DROP SCHEMA tracker CASCADE` drops it with the
/// tables. An extension exists once per database: a `pg_trgm` another schema created first
/// satisfies `IF NOT EXISTS` from there, so the `DO` block refuses the boot naming that schema.
///
/// A project row is inserted before its creator grant: `granted` false is a pending
/// registration of `registered_by`. The CHECKs repeat `trackerapi`'s key rule and limits.
/// Plain `uuid` user columns, no cross-module FK.
///
/// A deleted user's tombstone stays for good. A user's lock is `pg_advisory_xact_lock(1953655669,
/// hashtext(user_id::text))` (`0x74726b75`, "trku"). `insert_project` and every item write take the users' locks and
/// check the tombstones in one transaction, as the sweep deletes under the same lock, so a row inserted
/// without seeing the tombstone commits before the sweep reads the user's rows. Each statement of
/// a VOLATILE function reads a fresh snapshot, so the sweep's delete sees what committed while it
/// waited for a lock.
///
/// A vocabulary row's `version` is bumped by every edit of that row, the compare-and-set of the
/// operator's vocabulary page. Its name and description CHECKs repeat the caps of
/// `vocabulary_store.rs`.
///
/// A project's delete is `tracker.delete_project`, so whatever refers to its items and documents goes in that one
/// transaction: their comments, closing intents, revisions and steps by cascade, and every link from or to one of
/// them, which has no foreign key. Its `FOR UPDATE` waits for every write holding the row `FOR KEY SHARE` or
/// `FOR NO KEY UPDATE`; it then locks the project's roadmaps, milestones, documents, items and links, each in id
/// order. Roadmaps before milestones before documents before items is the system order that `tracker.sync_document`
/// and the purge sweep follow too.
pub(crate) const SCHEMA_DDL: &str = r#"
CREATE SCHEMA IF NOT EXISTS tracker;
CREATE EXTENSION IF NOT EXISTS pg_trgm WITH SCHEMA tracker;
DO $$
DECLARE
    v_schema text;
BEGIN
    SELECT n.nspname INTO v_schema FROM pg_catalog.pg_extension e
    JOIN pg_catalog.pg_namespace n ON n.oid = e.extnamespace WHERE e.extname = 'pg_trgm';
    IF v_schema IS DISTINCT FROM 'tracker' THEN
        RAISE EXCEPTION 'tracker: extension pg_trgm is installed in schema %, and tracker needs it in schema tracker. Remedy: ALTER EXTENSION pg_trgm SET SCHEMA tracker; (or DROP EXTENSION pg_trgm;) and reboot.', v_schema;
    END IF;
END;
$$;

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
    next_n        bigint      NOT NULL DEFAULT 0,
    created_at    timestamptz NOT NULL DEFAULT now(),
    repository    text        CONSTRAINT projects_repository_check CHECK (repository ~ '^[0-9a-f]{32}$')
);

CREATE TABLE IF NOT EXISTS tracker.areas (
    id         uuid        CONSTRAINT areas_pkey PRIMARY KEY,
    project_id uuid        NOT NULL REFERENCES tracker.projects (id) ON DELETE CASCADE,
    name       text        NOT NULL CONSTRAINT areas_name_check CHECK (octet_length(name) BETWEEN 1 AND 255),
    archived   boolean     NOT NULL DEFAULT false,
    created_at timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS tracker.types (
    name        text     CONSTRAINT types_pkey PRIMARY KEY
                         CONSTRAINT types_name_check CHECK (name ~ '^[a-z0-9][a-z0-9-]{0,63}$'),
    description text     NOT NULL DEFAULT ''
                         CONSTRAINT types_description_check CHECK (octet_length(description) <= 512),
    position    smallint NOT NULL,
    archived    boolean  NOT NULL DEFAULT false,
    version     integer  NOT NULL DEFAULT 1
);

CREATE TABLE IF NOT EXISTS tracker.flags (
    name        text     CONSTRAINT flags_pkey PRIMARY KEY
                         CONSTRAINT flags_name_check CHECK (name ~ '^[a-z0-9][a-z0-9-]{0,63}$'),
    description text     NOT NULL DEFAULT ''
                         CONSTRAINT flags_description_check CHECK (octet_length(description) <= 512),
    position    smallint NOT NULL,
    archived    boolean  NOT NULL DEFAULT false,
    version     integer  NOT NULL DEFAULT 1
);

CREATE TABLE IF NOT EXISTS tracker.priorities (
    name        text     CONSTRAINT priorities_pkey PRIMARY KEY
                         CONSTRAINT priorities_name_check CHECK (name ~ '^[a-z0-9][a-z0-9-]{0,63}$'),
    description text     NOT NULL DEFAULT ''
                         CONSTRAINT priorities_description_check CHECK (octet_length(description) <= 512),
    position    smallint NOT NULL,
    archived    boolean  NOT NULL DEFAULT false,
    version     integer  NOT NULL DEFAULT 1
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

CREATE OR REPLACE FUNCTION tracker.delete_project(p_id uuid)
RETURNS boolean
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
    v_items text[];
    v_documents text[];
BEGIN
    PERFORM 1 FROM tracker.projects WHERE id = p_id FOR UPDATE;
    -- The system order: roadmaps before milestones before documents before items, each in id order, as the purge
    -- sweep locks them up front, a document sync locks its document, then its step items, and a vocabulary remap
    -- items in id order, so any of them and this delete wait for each other instead of deadlocking. The
    -- roadmaps, the milestones, their history, the duplicate pairs, the dedupe run and the saved views go by ON DELETE
    -- CASCADE, after every lock above.
    PERFORM 1 FROM tracker.roadmaps WHERE project_id = p_id ORDER BY id FOR UPDATE;
    PERFORM 1 FROM tracker.milestones WHERE project_id = p_id ORDER BY id FOR UPDATE;
    PERFORM 1 FROM tracker.documents WHERE project_id = p_id ORDER BY id FOR UPDATE;
    SELECT coalesce(array_agg(id::text), '{}') INTO v_documents FROM tracker.documents WHERE project_id = p_id;
    PERFORM 1 FROM tracker.items WHERE project_id = p_id ORDER BY id FOR UPDATE;
    SELECT coalesce(array_agg(id::text), '{}') INTO v_items FROM tracker.items WHERE project_id = p_id;
    -- In id order, so two deletes of projects linked to each other lock their shared links in one
    -- order and the second waits instead of deadlocking.
    PERFORM 1 FROM tracker.links
    WHERE (from_kind = 'item' AND from_id = ANY(v_items)) OR (to_kind = 'item' AND to_id = ANY(v_items))
       OR (from_kind = 'document' AND from_id = ANY(v_documents)) OR (to_kind = 'document' AND to_id = ANY(v_documents))
    ORDER BY id FOR UPDATE;
    DELETE FROM tracker.links
    WHERE (from_kind = 'item' AND from_id = ANY(v_items)) OR (to_kind = 'item' AND to_id = ANY(v_items))
       OR (from_kind = 'document' AND from_id = ANY(v_documents)) OR (to_kind = 'document' AND to_id = ANY(v_documents));
    DELETE FROM tracker.documents WHERE project_id = p_id;
    DELETE FROM tracker.items WHERE project_id = p_id;
    DELETE FROM tracker.projects WHERE id = p_id;
    RETURN FOUND;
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
    ('content', 'Game data and authoring.', 8),
    ('task', 'A unit of planned work; a plan step.', 9)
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

/// Columns added to a table after its first release; `migrate` refuses a table without one. A column a
/// `Ddl::migration` adds never goes here: the refusal runs before the migration could add it.
pub(crate) const ADDED_COLUMNS: [(&str, &str); 17] = [
    ("projects", "next_n"),
    ("items", "on_behalf_of_deleted"),
    ("items", "decision_subject"),
    ("items", "search"),
    ("items", "claimed_by"),
    ("items", "claimed_for"),
    ("items", "claim_model"),
    ("items", "claim_token"),
    ("items", "claim_expires_at"),
    ("item_history", "on_behalf_of_deleted"),
    ("decisions", "n"),
    ("types", "version"),
    ("flags", "version"),
    ("priorities", "version"),
    ("item_history", "operator"),
    ("projects", "repository"),
    ("decisions", "document_id"),
];

// Not in ADDED_COLUMNS: refuse_stale_tables runs before this and would refuse the live table without the column.
const MILESTONE_MIGRATIONS: &str = "ALTER TABLE tracker.milestones ADD COLUMN IF NOT EXISTS roadmap_id uuid";

/// Values a CHECK admits since after its table's first release, as (table, constraint, value);
/// `migrate` refuses a table whose constraint does not name one.
pub(crate) const ADDED_CHECK_VALUES: [(&str, &str, &str); 3] = [
    ("links", "links_source_check", "commit"),
    ("links", "links_source_check", "review"),
    ("links", "links_source_check", "sync"),
];

/// Columns a key holds since after its table's first release, as (table, constraint, column);
/// `migrate` refuses a table whose constraint lacks one, a missing constraint included.
pub(crate) const ADDED_KEY_COLUMNS: [(&str, &str, &str); 1] = [("close_intents", "close_intents_pkey", "branch")];

/// Constraints a table holds since after its first release, as (table, constraint); `migrate` refuses
/// a table without one.
pub(crate) const ADDED_CONSTRAINTS: [(&str, &str); 2] = [
    ("links", "links_lore_revision_check"),
    ("decisions", "decisions_target_check"),
];

/// Refuses an existing `tracker` table without one of [`ADDED_COLUMNS`], whose CHECK does not
/// admit one of [`ADDED_CHECK_VALUES`], whose key lacks one of [`ADDED_KEY_COLUMNS`], or without one of
/// [`ADDED_CONSTRAINTS`]. An absent table passes; the DDL creates it.
async fn refuse_stale_tables(pool: &PgPool) -> anyhow::Result<()> {
    for (table, column) in ADDED_COLUMNS {
        let stale: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM information_schema.tables \
                             WHERE table_schema = 'tracker' AND table_name = $1) \
                AND NOT EXISTS (SELECT 1 FROM information_schema.columns \
                                 WHERE table_schema = 'tracker' AND table_name = $1 \
                                   AND column_name = $2)",
        )
        .bind(table)
        .bind(column)
        .fetch_one(pool)
        .await?;
        if stale {
            anyhow::bail!(
                "tracker: tracker.{table} has no {column} column. \
                 Remedy: DROP SCHEMA tracker CASCADE; and reboot."
            );
        }
    }
    for (table, constraint, value) in ADDED_CHECK_VALUES {
        // A missing constraint is stale too: CREATE TABLE IF NOT EXISTS would not add it.
        let stale: bool = sqlx::query_scalar(
            "SELECT to_regclass('tracker.' || $1) IS NOT NULL \
                AND NOT EXISTS (SELECT 1 FROM pg_catalog.pg_constraint c \
                                 WHERE c.conrelid = to_regclass('tracker.' || $1) AND c.conname = $2 \
                                   AND pg_catalog.pg_get_constraintdef(c.oid) LIKE '%''' || $3 || '''%')",
        )
        .bind(table)
        .bind(constraint)
        .bind(value)
        .fetch_one(pool)
        .await?;
        if stale {
            anyhow::bail!(
                "tracker: tracker.{table} has a {constraint} that does not admit '{value}'. \
                 Remedy: DROP SCHEMA tracker CASCADE; and reboot."
            );
        }
    }
    for (table, constraint, column) in ADDED_KEY_COLUMNS {
        let stale: bool = sqlx::query_scalar(
            "SELECT to_regclass('tracker.' || $1) IS NOT NULL \
                AND NOT EXISTS (SELECT 1 FROM pg_catalog.pg_constraint c \
                                 JOIN pg_catalog.pg_attribute a \
                                   ON a.attrelid = c.conrelid AND a.attnum = ANY (c.conkey) \
                                 WHERE c.conrelid = to_regclass('tracker.' || $1) AND c.conname = $2 \
                                   AND a.attname = $3)",
        )
        .bind(table)
        .bind(constraint)
        .bind(column)
        .fetch_one(pool)
        .await?;
        if stale {
            anyhow::bail!(
                "tracker: tracker.{table} has a {constraint} without {column}. \
                 Remedy: DROP SCHEMA tracker CASCADE; and reboot."
            );
        }
    }
    for (table, constraint) in ADDED_CONSTRAINTS {
        let stale: bool = sqlx::query_scalar(
            "SELECT to_regclass('tracker.' || $1) IS NOT NULL \
                AND NOT EXISTS (SELECT 1 FROM pg_catalog.pg_constraint c \
                                 WHERE c.conrelid = to_regclass('tracker.' || $1) AND c.conname = $2)",
        )
        .bind(table)
        .bind(constraint)
        .fetch_one(pool)
        .await?;
        if stale {
            anyhow::bail!(
                "tracker: tracker.{table} has no {constraint}. \
                 Remedy: DROP SCHEMA tracker CASCADE; and reboot."
            );
        }
    }
    Ok(())
}

pub(crate) async fn migrate(pool: &PgPool) -> anyhow::Result<()> {
    refuse_stale_tables(pool).await?;
    Ddl::new(pool)
        .sql(SCHEMA_DDL)
        .sql(AREA_PATHS_DDL)
        .sql(PROJECT_SCOPE_DDL)
        .sql(ITEM_DDL)
        .sql(DOCUMENT_DDL)
        .sql(DOCUMENT_STATUS_DDL)
        .sql(PLAN_DDL)
        .sql(STEP_EVENT_DDL)
        .sql(LINK_DDL)
        .sql(DECISION_DDL)
        .sql(ITEM_WRITE_DDL)
        .sql(LIST_DDL)
        .sql(CLAIM_DDL)
        .sql(CLOSE_DDL)
        .sql(DOCUMENT_STORE_DDL)
        .sql(PLAN_EDIT_DDL)
        .sql(COMMIT_DDL)
        .sql(PURGE_DDL)
        .sql(VOCABULARY_DDL)
        .sql(MILESTONE_DDL)
        .migration(MILESTONE_MIGRATIONS)
        .index(
            "tracker.milestones_roadmap_id_idx",
            "CREATE INDEX milestones_roadmap_id_idx ON tracker.milestones (roadmap_id)",
        )
        .sql(ROADMAP_DDL)
        .sql(MILESTONE_ITEM_DDL)
        .sql(MILESTONE_WRITE_DDL)
        .sql(ROADMAP_WRITE_DDL)
        .sql(MILESTONE_READ_DDL)
        .sql(DEDUPE_DDL)
        .sql(SAVED_VIEW_DDL)
        .sql(SAVED_VIEW_WRITE_DDL)
        .index(
            "tracker.saved_views_shared_name_idx",
            "CREATE UNIQUE INDEX saved_views_shared_name_idx ON tracker.saved_views (project_id, lower(name)) \
             WHERE owner_user_id IS NULL",
        )
        .index(
            "tracker.saved_views_private_name_idx",
            "CREATE UNIQUE INDEX saved_views_private_name_idx ON tracker.saved_views \
             (project_id, owner_user_id, lower(name)) WHERE owner_user_id IS NOT NULL",
        )
        .index(
            "tracker.saved_views_owner_user_id_idx",
            "CREATE INDEX saved_views_owner_user_id_idx ON tracker.saved_views (owner_user_id)",
        )
        .index(
            "tracker.saved_views_created_by_idx",
            "CREATE INDEX saved_views_created_by_idx ON tracker.saved_views (created_by)",
        )
        .index(
            "tracker.milestones_project_title_idx",
            "CREATE UNIQUE INDEX milestones_project_title_idx ON tracker.milestones (project_id, lower(title))",
        )
        .index("tracker.milestones_created_by_idx", "CREATE INDEX milestones_created_by_idx ON tracker.milestones (created_by)")
        .index(
            "tracker.milestone_history_actor_idx",
            "CREATE INDEX milestone_history_actor_idx ON tracker.milestone_history (actor)",
        )
        .index(
            "tracker.milestone_history_on_behalf_of_idx",
            "CREATE INDEX milestone_history_on_behalf_of_idx ON tracker.milestone_history (on_behalf_of)",
        )
        .index(
            "tracker.roadmaps_project_name_idx",
            "CREATE UNIQUE INDEX roadmaps_project_name_idx ON tracker.roadmaps (project_id, lower(name))",
        )
        .index("tracker.roadmaps_created_by_idx", "CREATE INDEX roadmaps_created_by_idx ON tracker.roadmaps (created_by)")
        .index(
            "tracker.roadmap_history_actor_idx",
            "CREATE INDEX roadmap_history_actor_idx ON tracker.roadmap_history (actor)",
        )
        .index(
            "tracker.roadmap_history_on_behalf_of_idx",
            "CREATE INDEX roadmap_history_on_behalf_of_idx ON tracker.roadmap_history (on_behalf_of)",
        )
        .index(
            "tracker.duplicate_pairs_project_state_idx",
            "CREATE INDEX duplicate_pairs_project_state_idx ON tracker.duplicate_pairs (project_id, state)",
        )
        .index(
            "tracker.duplicate_pairs_lower_item_idx",
            "CREATE INDEX duplicate_pairs_lower_item_idx ON tracker.duplicate_pairs (lower_item)",
        )
        .index(
            "tracker.duplicate_pairs_higher_item_idx",
            "CREATE INDEX duplicate_pairs_higher_item_idx ON tracker.duplicate_pairs (higher_item)",
        )
        .index(
            "tracker.duplicate_pairs_resolved_by_idx",
            "CREATE INDEX duplicate_pairs_resolved_by_idx ON tracker.duplicate_pairs (resolved_by)",
        )
        .index(
            "tracker.projects_key_idx",
            "CREATE UNIQUE INDEX projects_key_idx ON tracker.projects (key)",
        )
        .index(
            "tracker.projects_repository",
            "CREATE UNIQUE INDEX projects_repository ON tracker.projects (repository)",
        )
        .index(
            "tracker.areas_project_name_idx",
            "CREATE UNIQUE INDEX areas_project_name_idx ON tracker.areas (project_id, name)",
        )
        .index(
            "tracker.items_project_n_idx",
            "CREATE UNIQUE INDEX items_project_n_idx ON tracker.items (project_id, n)",
        )
        .index("tracker.items_search_idx", "CREATE INDEX items_search_idx ON tracker.items USING gin (search)")
        .index(
            "tracker.items_title_trgm_idx",
            "CREATE INDEX items_title_trgm_idx ON tracker.items USING gin (title tracker.gin_trgm_ops)",
        )
        .index("tracker.items_area_idx", "CREATE INDEX items_area_idx ON tracker.items (area_id)")
        .index("tracker.items_owner_idx", "CREATE INDEX items_owner_idx ON tracker.items (owner)")
        .index("tracker.items_delegate_idx", "CREATE INDEX items_delegate_idx ON tracker.items (delegate)")
        .index("tracker.items_created_by_idx", "CREATE INDEX items_created_by_idx ON tracker.items (created_by)")
        .index("tracker.items_on_behalf_of_idx", "CREATE INDEX items_on_behalf_of_idx ON tracker.items (on_behalf_of)")
        .index("tracker.items_claimed_by_idx", "CREATE INDEX items_claimed_by_idx ON tracker.items (claimed_by)")
        .index("tracker.items_claimed_for_idx", "CREATE INDEX items_claimed_for_idx ON tracker.items (claimed_for)")
        .index(
            "tracker.items_claim_token_idx",
            "CREATE UNIQUE INDEX items_claim_token_idx ON tracker.items (claim_token) WHERE claim_token IS NOT NULL",
        )
        .index("tracker.item_history_actor_idx", "CREATE INDEX item_history_actor_idx ON tracker.item_history (actor)")
        .index(
            "tracker.item_history_on_behalf_of_idx",
            "CREATE INDEX item_history_on_behalf_of_idx ON tracker.item_history (on_behalf_of)",
        )
        .index(
            "tracker.item_history_owner_idx",
            "CREATE INDEX item_history_owner_idx ON tracker.item_history USING gin ((changes -> 'owner'))",
        )
        .index(
            "tracker.item_history_delegate_idx",
            "CREATE INDEX item_history_delegate_idx ON tracker.item_history USING gin ((changes -> 'delegate'))",
        )
        .index(
            "tracker.item_history_claimed_by_idx",
            "CREATE INDEX item_history_claimed_by_idx ON tracker.item_history USING gin ((changes -> 'claimed_by'))",
        )
        .index(
            "tracker.item_history_claimed_for_idx",
            "CREATE INDEX item_history_claimed_for_idx ON tracker.item_history USING gin ((changes -> 'claimed_for'))",
        )
        .index(
            "tracker.links_edge_idx",
            "CREATE UNIQUE INDEX links_edge_idx ON tracker.links (from_kind, from_id, kind, to_kind, to_id)",
        )
        .index("tracker.links_to_idx", "CREATE INDEX links_to_idx ON tracker.links (to_kind, to_id)")
        .index("tracker.links_created_by_idx", "CREATE INDEX links_created_by_idx ON tracker.links (created_by)")
        .index("tracker.links_on_behalf_of_idx", "CREATE INDEX links_on_behalf_of_idx ON tracker.links (on_behalf_of)")
        .index(
            "tracker.comments_item_idx",
            "CREATE INDEX comments_item_idx ON tracker.comments (item_id, created_at, id)",
        )
        .index("tracker.comments_author_idx", "CREATE INDEX comments_author_idx ON tracker.comments (author)")
        .index(
            "tracker.comments_on_behalf_of_idx",
            "CREATE INDEX comments_on_behalf_of_idx ON tracker.comments (on_behalf_of)",
        )
        .index(
            "tracker.document_status_changes_document_idx",
            "CREATE INDEX document_status_changes_document_idx ON tracker.document_status_changes (document_id, id)",
        )
        .index(
            "tracker.document_status_changes_actor_idx",
            "CREATE INDEX document_status_changes_actor_idx ON tracker.document_status_changes (actor)",
        )
        .index(
            "tracker.document_status_changes_on_behalf_of_idx",
            "CREATE INDEX document_status_changes_on_behalf_of_idx ON tracker.document_status_changes (on_behalf_of)",
        )
        .index(
            "tracker.step_events_item_idx",
            "CREATE INDEX step_events_item_idx ON tracker.step_events (item_id, id)",
        )
        .index("tracker.step_events_actor_idx", "CREATE INDEX step_events_actor_idx ON tracker.step_events (actor)")
        .index(
            "tracker.step_events_on_behalf_of_idx",
            "CREATE INDEX step_events_on_behalf_of_idx ON tracker.step_events (on_behalf_of)",
        )
        .index(
            "tracker.step_extensions_event_idx",
            "CREATE INDEX step_extensions_event_idx ON tracker.step_extensions (event_id, id)",
        )
        .index(
            "tracker.step_extensions_item_idx",
            "CREATE INDEX step_extensions_item_idx ON tracker.step_extensions (item_id)",
        )
        .index(
            "tracker.decisions_item_idx",
            "CREATE INDEX decisions_item_idx ON tracker.decisions (item_id, n)",
        )
        .index(
            "tracker.decisions_project_idx",
            "CREATE INDEX decisions_project_idx ON tracker.decisions (project_id, n)",
        )
        .index("tracker.decisions_recorded_by_idx", "CREATE INDEX decisions_recorded_by_idx ON tracker.decisions (recorded_by)")
        .index(
            "tracker.decisions_on_behalf_of_idx",
            "CREATE INDEX decisions_on_behalf_of_idx ON tracker.decisions (on_behalf_of)",
        )
        .index(
            "tracker.decisions_document_idx",
            "CREATE INDEX decisions_document_idx ON tracker.decisions (document_id, n)",
        )
        .index("tracker.documents_search_idx", "CREATE INDEX documents_search_idx ON tracker.documents USING gin (search)")
        .index(
            "tracker.documents_title_trgm_idx",
            "CREATE INDEX documents_title_trgm_idx ON tracker.documents USING gin (title tracker.gin_trgm_ops)",
        )
        .index("tracker.documents_created_by_idx", "CREATE INDEX documents_created_by_idx ON tracker.documents (created_by)")
        .index("tracker.documents_updated_by_idx", "CREATE INDEX documents_updated_by_idx ON tracker.documents (updated_by)")
        .index(
            "tracker.documents_on_behalf_of_idx",
            "CREATE INDEX documents_on_behalf_of_idx ON tracker.documents (on_behalf_of)",
        )
        .index(
            "tracker.document_revisions_author_idx",
            "CREATE INDEX document_revisions_author_idx ON tracker.document_revisions (author)",
        )
        .index(
            "tracker.document_revisions_on_behalf_of_idx",
            "CREATE INDEX document_revisions_on_behalf_of_idx ON tracker.document_revisions (on_behalf_of)",
        )
        .index("tracker.decisions_decided_by_idx", "CREATE INDEX decisions_decided_by_idx ON tracker.decisions (decided_by)")
        // A merge's lookup of its source branch's unapplied intents (`review_links.rs`).
        .index(
            "tracker.close_intents_branch_idx",
            "CREATE INDEX close_intents_branch_idx ON tracker.close_intents (repository, branch) WHERE applied_at IS NULL",
        )
        // The newest-first paging of the commits read (`seq`, `commits.rs`) and its filters.
        .index(
            "tracker.commits_project_seq_idx",
            "CREATE INDEX commits_project_seq_idx ON tracker.commits (project_id, seq DESC)",
        )
        // A plan's commits, newest first.
        .index(
            "tracker.commits_project_plan_seq_idx",
            "CREATE INDEX commits_project_plan_seq_idx ON tracker.commits (project_id, plan, seq DESC)",
        )
        .index("tracker.commits_model_idx", "CREATE INDEX commits_model_idx ON tracker.commits (model)")
        .index("tracker.commits_agent_type_idx", "CREATE INDEX commits_agent_type_idx ON tracker.commits (agent_type)")
        .index("tracker.commits_task_item_idx", "CREATE INDEX commits_task_item_idx ON tracker.commits (task_item)")
        .index("tracker.commits_pushed_by_idx", "CREATE INDEX commits_pushed_by_idx ON tracker.commits (pushed_by)")
        .index("tracker.commits_ref_idx", "CREATE INDEX commits_ref_idx ON tracker.commits (ref)")
        .sql(VOCABULARY_SEED_DDL)
        .sql(DOCUMENT_SEED_DDL)
        .run()
        .await?;
    Ok(())
}

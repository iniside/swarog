//! A plan's structure (structured-plans decision 2): `plan_prose` holds the header and the `##` sections of a plan
//! stored structured (one row makes the plan structured), `plan_steps` the position and tags of each step the plan
//! holds (a removed step keeps its `document_steps` row, so its id is never reused, and loses this one), and
//! `plan_revisions` the structure of each plan version beside its `document_revisions` row. All are written by
//! `tracker.sync_document` (`document_store.rs`) and `tracker.edit_plan` (`plan_edit_schema.rs`). The CHECKs repeat `trackerapi`'s caps.

pub(crate) const PLAN_DDL: &str = r#"
-- A jsonb array whose section bodies are at most 524288 bytes together.
CREATE OR REPLACE FUNCTION tracker.plan_sections_ok(p_sections jsonb) RETURNS boolean
LANGUAGE sql IMMUTABLE AS $$
    SELECT CASE WHEN jsonb_typeof(p_sections) = 'array' THEN
        coalesce((SELECT sum(octet_length(coalesce(s->>'body', ''))) FROM jsonb_array_elements(p_sections) AS s), 0) <= 524288
    ELSE false END
$$;

-- At most 8 tags of 1 to 32 bytes.
CREATE OR REPLACE FUNCTION tracker.plan_tags_ok(p_tags text[]) RETURNS boolean
LANGUAGE sql IMMUTABLE AS $$
    SELECT coalesce(cardinality(p_tags), 0) <= 8
       AND NOT EXISTS (SELECT 1 FROM unnest(p_tags) AS t WHERE t IS NULL OR octet_length(t) NOT BETWEEN 1 AND 32)
$$;

CREATE TABLE IF NOT EXISTS tracker.plan_prose (
    document_id  uuid        CONSTRAINT plan_prose_pkey PRIMARY KEY
                             REFERENCES tracker.documents (id) ON DELETE CASCADE,
    priority     text        NOT NULL DEFAULT ''
                             CONSTRAINT plan_prose_priority_check CHECK (octet_length(priority) <= 255),
    area         text        NOT NULL DEFAULT ''
                             CONSTRAINT plan_prose_area_check CHECK (octet_length(area) <= 255),
    sections     jsonb       NOT NULL CONSTRAINT plan_prose_sections_check CHECK (tracker.plan_sections_ok(sections)),
    updated_at   timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS tracker.plan_steps (
    document_id  uuid        NOT NULL,
    step_id      text        NOT NULL,
    position     integer     NOT NULL CONSTRAINT plan_steps_position_check CHECK (position >= 1),
    tags         text[]      NOT NULL DEFAULT '{}' CONSTRAINT plan_steps_tags_check CHECK (tracker.plan_tags_ok(tags)),
    CONSTRAINT plan_steps_pkey PRIMARY KEY (document_id, step_id),
    CONSTRAINT plan_steps_step_fkey FOREIGN KEY (document_id, step_id)
        REFERENCES tracker.document_steps (document_id, step_id) ON DELETE CASCADE,
    CONSTRAINT plan_steps_position_key UNIQUE (document_id, position) DEFERRABLE INITIALLY DEFERRED
);

CREATE TABLE IF NOT EXISTS tracker.plan_revisions (
    document_id  uuid        NOT NULL,
    version      bigint      NOT NULL,
    snapshot     jsonb       NOT NULL CONSTRAINT plan_revisions_snapshot_check CHECK (jsonb_typeof(snapshot) = 'object'),
    CONSTRAINT plan_revisions_pkey PRIMARY KEY (document_id, version),
    CONSTRAINT plan_revisions_revision_fkey FOREIGN KEY (document_id, version)
        REFERENCES tracker.document_revisions (document_id, version) ON DELETE CASCADE
);"#;

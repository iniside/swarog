//! The documents: plans, research and reference text of a project, each stored whole in every revision. A
//! document's type is a row of `tracker.doc_types`, its slug the plan slug of a commit subject. A step row
//! ties a plan step id to its `task` item for good: an id whose task went obsolete is not reused. A NULL
//! `created_by`, `updated_by`, revision `author` or status change `actor` is a purged user. The CHECKs repeat `trackerapi`'s caps.
//!
//! `search` indexes the title and the first 262144 characters of the body (the search bound, half the 512 KiB
//! cap): a tsvector holds less than 1 MiB, and a body at the cap of hyphenated 4-letter words needs 1.35 MB of
//! lexemes and positions, so indexing the whole body would fail the insert of a body `documents_body_check`
//! allows. Under the bound that body needs about 0.9 MB. A word past the bound is not found by `search`.

pub(crate) const DOCUMENT_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS tracker.doc_types (
    name        text     CONSTRAINT doc_types_pkey PRIMARY KEY
                         CONSTRAINT doc_types_name_check CHECK (name ~ '^[a-z0-9][a-z0-9-]{0,63}$'),
    description text     NOT NULL DEFAULT ''
                         CONSTRAINT doc_types_description_check CHECK (octet_length(description) <= 512),
    position    smallint NOT NULL,
    archived    boolean  NOT NULL DEFAULT false,
    version     integer  NOT NULL DEFAULT 1
);

CREATE TABLE IF NOT EXISTS tracker.documents (
    id           uuid        CONSTRAINT documents_pkey PRIMARY KEY,
    project_id   uuid        NOT NULL REFERENCES tracker.projects (id) ON DELETE CASCADE,
    slug         text        NOT NULL CONSTRAINT documents_slug_check CHECK (slug ~ '^[a-z0-9][a-z0-9-]{0,255}$'),
    doc_type     text        NOT NULL REFERENCES tracker.doc_types (name),
    status       text        NOT NULL DEFAULT 'draft'
                             CONSTRAINT documents_status_check CHECK (status IN ('draft', 'waiting for approval',
                                 'in progress', 'done')),
    title        text        NOT NULL CONSTRAINT documents_title_check CHECK (octet_length(title) BETWEEN 1 AND 255),
    body         text        NOT NULL DEFAULT ''
                             CONSTRAINT documents_body_check CHECK (octet_length(body) <= 524288),
    version      bigint      NOT NULL DEFAULT 1,
    created_by   uuid,
    updated_by   uuid,
    on_behalf_of uuid,
    on_behalf_of_deleted boolean NOT NULL DEFAULT false,
    model        text        NOT NULL DEFAULT '' CONSTRAINT documents_model_check CHECK (octet_length(model) <= 64),
    created_at   timestamptz NOT NULL DEFAULT now(),
    updated_at   timestamptz NOT NULL DEFAULT now(),
    search       tsvector    GENERATED ALWAYS AS (to_tsvector('simple'::regconfig, title || ' ' || left(body, 262144))) STORED,
    CONSTRAINT documents_project_slug_key UNIQUE (project_id, slug)
);

CREATE TABLE IF NOT EXISTS tracker.document_revisions (
    document_id  uuid        NOT NULL REFERENCES tracker.documents (id) ON DELETE CASCADE,
    version      bigint      NOT NULL,
    title        text        NOT NULL
                             CONSTRAINT document_revisions_title_check CHECK (octet_length(title) BETWEEN 1 AND 255),
    body         text        NOT NULL
                             CONSTRAINT document_revisions_body_check CHECK (octet_length(body) <= 524288),
    author       uuid,
    on_behalf_of uuid,
    on_behalf_of_deleted boolean NOT NULL DEFAULT false,
    model        text        NOT NULL DEFAULT ''
                             CONSTRAINT document_revisions_model_check CHECK (octet_length(model) <= 64),
    at           timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT document_revisions_pkey PRIMARY KEY (document_id, version)
);

CREATE TABLE IF NOT EXISTS tracker.document_steps (
    document_id  uuid        NOT NULL REFERENCES tracker.documents (id) ON DELETE CASCADE,
    step_id      text        NOT NULL CONSTRAINT document_steps_step_id_check CHECK (step_id ~ '^[0-9]+[a-z]?$'),
    item_id      uuid        NOT NULL REFERENCES tracker.items (id) ON DELETE CASCADE
                             CONSTRAINT document_steps_item_key UNIQUE,
    CONSTRAINT document_steps_pkey PRIMARY KEY (document_id, step_id)
);"#;

/// The status changes of `trackerapi::Items::set_document_status`, one row each; the status itself stays on
/// `tracker.documents`.
pub(crate) const DOCUMENT_STATUS_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS tracker.document_status_changes (
    id           bigint      GENERATED ALWAYS AS IDENTITY CONSTRAINT document_status_changes_pkey PRIMARY KEY,
    document_id  uuid        NOT NULL REFERENCES tracker.documents (id) ON DELETE CASCADE,
    from_status  text        NOT NULL CONSTRAINT document_status_changes_from_status_check CHECK (from_status IN
                                 ('draft', 'waiting for approval', 'in progress', 'done')),
    to_status    text        NOT NULL CONSTRAINT document_status_changes_to_status_check CHECK (to_status IN
                                 ('draft', 'waiting for approval', 'in progress', 'done')),
    actor        uuid,
    on_behalf_of uuid,
    on_behalf_of_deleted boolean NOT NULL DEFAULT false,
    model        text        NOT NULL DEFAULT ''
                             CONSTRAINT document_status_changes_model_check CHECK (octet_length(model) <= 64),
    at           timestamptz NOT NULL DEFAULT now()
);

-- The users, then the document row FOR UPDATE (the system order: documents before items); 'gone' for no such
-- document, 'conflict' with the stored status when it is not p_from. The row lock orders a document's changes, so
-- a higher id is a later change.
CREATE OR REPLACE FUNCTION tracker.set_document_status(
    p_project uuid, p_slug text, p_from text, p_to text, p_actor uuid, p_on_behalf_of uuid, p_model text)
RETURNS TABLE(out_status text, out_detail text, out_at text)
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
    v_user uuid;
    v_doc uuid;
    v_current text;
    v_at timestamptz := now();
BEGIN
    v_user := tracker.lock_users(ARRAY[p_actor, p_on_behalf_of]);
    IF v_user IS NOT NULL THEN
        RETURN QUERY SELECT 'purged'::text, v_user::text, NULL::text;
        RETURN;
    END IF;
    SELECT id, status INTO v_doc, v_current FROM tracker.documents WHERE project_id = p_project AND slug = p_slug FOR UPDATE;
    IF v_doc IS NULL THEN
        RETURN QUERY SELECT 'gone'::text, NULL::text, NULL::text;
        RETURN;
    END IF;
    IF v_current <> p_from THEN
        RETURN QUERY SELECT 'conflict'::text, v_current, NULL::text;
        RETURN;
    END IF;
    UPDATE tracker.documents SET status = p_to WHERE id = v_doc;
    INSERT INTO tracker.document_status_changes (document_id, from_status, to_status, actor, on_behalf_of, model, at)
    VALUES (v_doc, p_from, p_to, p_actor, p_on_behalf_of, p_model, v_at);
    RETURN QUERY SELECT 'ok'::text, NULL::text, tracker.utc_text(v_at);
END;
$$;"#;

/// Insert-if-absent, so an operator's edit or archive survives every boot; the names are `trackerapi::DOC_TYPES`.
pub(crate) const DOCUMENT_SEED_DDL: &str = r#"
INSERT INTO tracker.doc_types (name, description, position) VALUES
    ('plan', 'A plan: steps an agent claims as task items.', 1),
    ('research', 'Research that a plan or a decision rests on.', 2),
    ('reference', 'Durable technical reference.', 3)
ON CONFLICT (name) DO NOTHING;"#;

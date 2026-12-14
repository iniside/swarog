//! The decision records and their writes. A decision is written under `tracker.lock_item_write`'s
//! lock order, by `tracker.record_decision` alone or by `tracker.set_item_state` in the transaction
//! that moves its item out of `needs-decision`. Both hold the project row FOR NO KEY UPDATE, so a
//! project's decisions commit in `n` order (a reader paging by `n` never misses a lower one committed
//! later) and serialise with its item creates. A NULL `recorded_by` or `decided_by` is a purged user.

pub(crate) const DECISION_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS tracker.decisions (
    id           uuid        CONSTRAINT decisions_pkey PRIMARY KEY,
    n            bigint      NOT NULL GENERATED ALWAYS AS IDENTITY,
    project_id   uuid        NOT NULL REFERENCES tracker.projects (id) ON DELETE CASCADE,
    item_id      uuid        REFERENCES tracker.items (id) ON DELETE CASCADE,
    document_id  uuid        REFERENCES tracker.documents (id) ON DELETE CASCADE,
    recorded_by  uuid,
    on_behalf_of uuid,
    on_behalf_of_deleted boolean NOT NULL DEFAULT false,
    model        text        NOT NULL DEFAULT '' CONSTRAINT decisions_model_check CHECK (octet_length(model) <= 64),
    decided_by   uuid,
    decided_at   timestamptz NOT NULL,
    what         text        NOT NULL CONSTRAINT decisions_what_check CHECK (octet_length(what) BETWEEN 1 AND 4096),
    quote        text        NOT NULL DEFAULT '' CONSTRAINT decisions_quote_check CHECK (octet_length(quote) <= 4096),
    CONSTRAINT decisions_target_check CHECK (num_nonnulls(item_id, document_id) = 1)
);

-- The caller holds the item's write lock; answers the new decision's id.
CREATE OR REPLACE FUNCTION tracker.insert_decision(
    p_item uuid, p_project uuid, p_actor uuid, p_on_behalf_of uuid, p_model text, p_decided_by uuid, p_what text,
    p_quote text, p_at timestamptz)
RETURNS uuid
LANGUAGE sql VOLATILE AS $$
    INSERT INTO tracker.decisions (id, project_id, item_id, recorded_by, on_behalf_of, model, decided_by, decided_at,
                                   what, quote)
    VALUES (gen_random_uuid(), p_project, p_item, p_actor, p_on_behalf_of, p_model, p_decided_by, p_at, p_what, p_quote)
    RETURNING id;
$$;

CREATE OR REPLACE FUNCTION tracker.record_decision(
    p_item uuid, p_project uuid, p_actor uuid, p_on_behalf_of uuid, p_model text, p_decided_by uuid, p_what text,
    p_quote text)
RETURNS TABLE(out_status text, out_detail text, out_id text, out_at text)
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
    v_status text;
    v_detail text;
    v_at timestamptz := now();
    v_id uuid;
BEGIN
    SELECT l.out_status, l.out_detail INTO v_status, v_detail
    FROM tracker.lock_item_write(p_item, p_project, ARRAY[p_actor, p_on_behalf_of, p_decided_by], true) l;
    IF v_status IS NOT NULL THEN
        RETURN QUERY SELECT v_status, v_detail, NULL::text, NULL::text;
        RETURN;
    END IF;
    v_id := tracker.insert_decision(p_item, p_project, p_actor, p_on_behalf_of, p_model, p_decided_by, p_what, p_quote, v_at);
    RETURN QUERY SELECT 'ok'::text, NULL::text, v_id::text, tracker.utc_text(v_at);
END;
$$;

-- A decision on the document p_slug: the users, the project row FOR NO KEY UPDATE (the numbering, as
-- record_decision) and the document row FOR UPDATE, in that order; 'gone' for no such document.
CREATE OR REPLACE FUNCTION tracker.record_document_decision(
    p_project uuid, p_slug text, p_actor uuid, p_on_behalf_of uuid, p_model text, p_decided_by uuid, p_what text,
    p_quote text)
RETURNS TABLE(out_status text, out_detail text, out_id text, out_at text)
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
    v_user uuid;
    v_doc uuid;
    v_at timestamptz := now();
    v_id uuid := gen_random_uuid();
BEGIN
    v_user := tracker.lock_users(ARRAY[p_actor, p_on_behalf_of, p_decided_by]);
    IF v_user IS NOT NULL THEN
        RETURN QUERY SELECT 'purged'::text, v_user::text, NULL::text, NULL::text;
        RETURN;
    END IF;
    PERFORM 1 FROM tracker.projects WHERE id = p_project FOR NO KEY UPDATE;
    SELECT id INTO v_doc FROM tracker.documents WHERE project_id = p_project AND slug = p_slug FOR UPDATE;
    IF v_doc IS NULL THEN
        RETURN QUERY SELECT 'gone'::text, NULL::text, NULL::text, NULL::text;
        RETURN;
    END IF;
    INSERT INTO tracker.decisions (id, project_id, document_id, recorded_by, on_behalf_of, model, decided_by,
                                   decided_at, what, quote)
    VALUES (v_id, p_project, v_doc, p_actor, p_on_behalf_of, p_model, p_decided_by, v_at, p_what, p_quote);
    RETURN QUERY SELECT 'ok'::text, NULL::text, v_id::text, tracker.utc_text(v_at);
END;
$$;"#;

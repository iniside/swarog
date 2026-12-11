//! The item tables and the item create. An item belongs to one project and its `n` comes from the
//! project row's `next_n`, bumped under that row's lock only after every check passed, so a refused
//! create takes no number. `on_behalf_of_deleted` marks an `on_behalf_of` the purge sweep cleared. `item_history` keeps one row per version: the writer (NULL for a
//! deleted user or the purge sweep), the reason and the field changes as `{"field": [old, new]}`,
//! a user only as an id under `owner`, `delegate`, `claimed_by` or `claimed_for`.

pub(crate) const ITEM_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS tracker.items (
    id           uuid        CONSTRAINT items_pkey PRIMARY KEY,
    project_id   uuid        NOT NULL REFERENCES tracker.projects (id) ON DELETE CASCADE,
    n            bigint      NOT NULL CONSTRAINT items_n_check CHECK (n > 0),
    title        text        NOT NULL CONSTRAINT items_title_check CHECK (octet_length(title) BETWEEN 1 AND 255),
    body         text        NOT NULL DEFAULT ''
                             CONSTRAINT items_body_check CHECK (octet_length(body) <= 65536),
    type         text        NOT NULL REFERENCES tracker.types (name),
    priority     text        REFERENCES tracker.priorities (name),
    flags        text[]      NOT NULL DEFAULT '{}' CONSTRAINT items_flags_check CHECK (cardinality(flags) <= 16),
    area_id      uuid        REFERENCES tracker.areas (id),
    state        text        NOT NULL DEFAULT 'open'
                             CONSTRAINT items_state_check CHECK (state IN ('open', 'in-progress', 'needs-decision',
                                 'needs-check', 'blocked', 'done', 'obsolete', 'duplicate')),
    owner        uuid,
    delegate     uuid,
    created_by   uuid,
    on_behalf_of uuid,
    on_behalf_of_deleted boolean NOT NULL DEFAULT false,
    model        text        NOT NULL DEFAULT '' CONSTRAINT items_model_check CHECK (octet_length(model) <= 64),
    version      bigint      NOT NULL DEFAULT 1,
    created_at   timestamptz NOT NULL DEFAULT now(),
    updated_at   timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS tracker.item_history (
    item_id      uuid        NOT NULL REFERENCES tracker.items (id) ON DELETE CASCADE,
    version      bigint      NOT NULL,
    actor        uuid,
    on_behalf_of uuid,
    model        text        NOT NULL DEFAULT '',
    at           timestamptz NOT NULL DEFAULT now(),
    reason       text        NOT NULL,
    changes      jsonb       NOT NULL,
    CONSTRAINT item_history_pkey PRIMARY KEY (item_id, version)
);

CREATE OR REPLACE FUNCTION tracker.utc_text(p_at timestamptz) RETURNS text
LANGUAGE sql STABLE AS $$
    SELECT to_char(p_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.US"Z"')
$$;

CREATE OR REPLACE FUNCTION tracker.create_item(
    p_project uuid, p_title text, p_body text, p_type text, p_priority text, p_flags text[], p_area uuid,
    p_owner uuid, p_delegate uuid, p_actor uuid, p_on_behalf_of uuid, p_model text)
RETURNS TABLE(out_status text, out_detail text, out_id text, out_key text, out_at text)
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
    v_user uuid;
    v_key text;
    v_granted boolean;
    v_archived boolean;
    v_n bigint;
    v_id uuid := gen_random_uuid();
    v_at timestamptz;
BEGIN
    FOR v_user IN
        SELECT u FROM (SELECT DISTINCT u FROM unnest(ARRAY[p_actor, p_on_behalf_of, p_owner, p_delegate]) AS u
                       WHERE u IS NOT NULL) stored
        ORDER BY hashtext(u::text), u
    LOOP
        PERFORM pg_advisory_xact_lock(1953655669, hashtext(v_user::text));
    END LOOP;
    -- The actor is checked first, so a deleted caller is answered as such whoever else is deleted.
    SELECT u INTO v_user FROM unnest(ARRAY[p_actor, p_on_behalf_of, p_owner, p_delegate]) WITH ORDINALITY AS a(u, o)
    WHERE EXISTS (SELECT 1 FROM tracker.purged_users WHERE user_id = a.u) ORDER BY o LIMIT 1;
    IF FOUND THEN
        RETURN QUERY SELECT 'purged'::text, v_user::text, NULL::text, NULL::text, NULL::text;
        RETURN;
    END IF;

    SELECT p.key, p.granted INTO v_key, v_granted FROM tracker.projects p WHERE p.id = p_project FOR UPDATE;
    IF NOT FOUND THEN
        RETURN QUERY SELECT 'gone'::text, NULL::text, NULL::text, NULL::text, NULL::text;
        RETURN;
    END IF;
    IF NOT v_granted THEN
        RETURN QUERY SELECT 'pending'::text, NULL::text, NULL::text, NULL::text, NULL::text;
        RETURN;
    END IF;

    PERFORM 1 FROM tracker.types WHERE name = p_type AND NOT archived FOR SHARE;
    IF NOT FOUND THEN
        RETURN QUERY SELECT 'type'::text,
            (SELECT string_agg(name, ', ' ORDER BY position, name) FROM tracker.types WHERE NOT archived),
            NULL::text, NULL::text, NULL::text;
        RETURN;
    END IF;
    IF p_priority IS NOT NULL THEN
        PERFORM 1 FROM tracker.priorities WHERE name = p_priority AND NOT archived FOR SHARE;
        IF NOT FOUND THEN
            RETURN QUERY SELECT 'priority'::text,
                (SELECT string_agg(name, ', ' ORDER BY position, name) FROM tracker.priorities WHERE NOT archived),
                NULL::text, NULL::text, NULL::text;
            RETURN;
        END IF;
    END IF;
    IF (SELECT count(*) FROM (SELECT 1 FROM tracker.flags WHERE name = ANY(p_flags) AND NOT archived FOR SHARE) live)
        <> cardinality(p_flags) THEN
        RETURN QUERY SELECT 'flags'::text,
            (SELECT string_agg(name, ', ' ORDER BY position, name) FROM tracker.flags WHERE NOT archived),
            NULL::text, NULL::text, NULL::text;
        RETURN;
    END IF;
    IF p_area IS NOT NULL THEN
        SELECT a.archived INTO v_archived FROM tracker.areas a WHERE a.id = p_area AND a.project_id = p_project FOR SHARE;
        IF NOT FOUND OR v_archived THEN
            RETURN QUERY SELECT CASE WHEN v_archived THEN 'area-archived' ELSE 'area' END,
                (SELECT string_agg(a.id::text || ' (' || a.name || ')', ', ' ORDER BY a.name COLLATE "C")
                 FROM tracker.areas a WHERE a.project_id = p_project AND NOT a.archived),
                NULL::text, NULL::text, NULL::text;
            RETURN;
        END IF;
    END IF;

    UPDATE tracker.projects SET next_n = next_n + 1 WHERE id = p_project RETURNING next_n INTO v_n;
    INSERT INTO tracker.items (id, project_id, n, title, body, type, priority, flags, area_id, owner, delegate,
                               created_by, on_behalf_of, model)
    VALUES (v_id, p_project, v_n, p_title, p_body, p_type, p_priority, p_flags, p_area, p_owner, p_delegate,
            p_actor, p_on_behalf_of, p_model)
    RETURNING created_at INTO v_at;
    INSERT INTO tracker.item_history (item_id, version, actor, on_behalf_of, model, at, reason, changes)
    VALUES (v_id, 1, p_actor, p_on_behalf_of, p_model, v_at, 'create', jsonb_build_object(
        'title', jsonb_build_array(NULL::text, p_title),
        'body', jsonb_build_array(NULL::text, p_body),
        'type', jsonb_build_array(NULL::text, p_type),
        'priority', jsonb_build_array(NULL::text, p_priority),
        'flags', jsonb_build_array(NULL::text, to_jsonb(p_flags)),
        'area', jsonb_build_array(NULL::text, p_area::text),
        'state', jsonb_build_array(NULL::text, 'open'),
        'owner', jsonb_build_array(NULL::text, p_owner::text),
        'delegate', jsonb_build_array(NULL::text, p_delegate::text)));
    RETURN QUERY SELECT 'ok'::text, NULL::text, v_id::text, v_key || '-' || v_n, tracker.utc_text(v_at);
END;
$$;"#;

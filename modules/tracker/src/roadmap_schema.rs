pub(crate) const ROADMAP_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS tracker.roadmaps (
    id          uuid        CONSTRAINT roadmaps_pkey PRIMARY KEY,
    project_id  uuid        NOT NULL REFERENCES tracker.projects (id) ON DELETE CASCADE,
    name        text        NOT NULL CONSTRAINT roadmaps_name_check CHECK (octet_length(name) BETWEEN 1 AND 255),
    description text        NOT NULL DEFAULT ''
                            CONSTRAINT roadmaps_description_check CHECK (octet_length(description) <= 4096),
    state       text        NOT NULL DEFAULT 'open' CONSTRAINT roadmaps_state_check CHECK (state IN ('open', 'archived')),
    version     bigint      NOT NULL DEFAULT 1,
    created_by  uuid,
    created_at  timestamptz NOT NULL DEFAULT now(),
    updated_at  timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS tracker.roadmap_history (
    roadmap_id   uuid        NOT NULL REFERENCES tracker.roadmaps (id) ON DELETE CASCADE,
    version      bigint      NOT NULL,
    actor        uuid,
    on_behalf_of uuid,
    on_behalf_of_deleted boolean NOT NULL DEFAULT false,
    model        text        NOT NULL DEFAULT '' CONSTRAINT roadmap_history_model_check CHECK (octet_length(model) <= 64),
    at           timestamptz NOT NULL DEFAULT now(),
    reason       text        NOT NULL,
    changes      jsonb       NOT NULL CONSTRAINT roadmap_history_changes_check CHECK (jsonb_typeof(changes) = 'object'),
    CONSTRAINT roadmap_history_pkey PRIMARY KEY (roadmap_id, version)
);"#;

/// The roadmap writes, one transaction each, in the D6 lock order (tracker-roadmaps plan): the users, the project row
/// (`FOR NO KEY UPDATE` for a create, so concurrent creates queue on the cap, else `FOR KEY SHARE`), the roadmap row
/// `FOR UPDATE`, then its milestones in id order. Each write records a `tracker.roadmap_history` row as a milestone
/// write records its `milestone_history` row; a delete moves its milestones to no roadmap, each with a version bump
/// and a `milestone_history` row `{"roadmap": [{id, name}, null]}` (D3, D4).
pub(crate) const ROADMAP_WRITE_DDL: &str = r#"
CREATE OR REPLACE FUNCTION tracker.roadmap_columns(p_id uuid)
RETURNS TABLE(out_id text, out_project text, out_name text, out_description text, out_state text, out_version bigint,
              out_created_by text, out_created_at text, out_updated_at text)
LANGUAGE sql STABLE AS $$
    SELECT r.id::text, r.project_id::text, r.name, r.description, r.state, r.version, r.created_by::text,
           tracker.utc_text(r.created_at), tracker.utc_text(r.updated_at)
    FROM tracker.roadmaps r WHERE r.id = p_id
$$;

-- {id, name} of the roadmap, as history names it (D4).
CREATE OR REPLACE FUNCTION tracker.roadmap_ref(p_id uuid)
RETURNS jsonb
LANGUAGE sql STABLE AS $$
    SELECT jsonb_build_object('id', r.id::text, 'name', r.name) FROM tracker.roadmaps r WHERE r.id = p_id
$$;

-- {"field": [old, new]} for each field that differs; a NULL p_old is a new roadmap.
CREATE OR REPLACE FUNCTION tracker.roadmap_changes(p_old tracker.roadmaps, p_new tracker.roadmaps)
RETURNS jsonb
LANGUAGE sql IMMUTABLE AS $$
    SELECT coalesce(jsonb_object_agg(c.field, jsonb_build_array(c.old, c.new)), '{}')
    FROM (VALUES
        ('name', to_jsonb(p_old.name), to_jsonb(p_new.name)),
        ('description', to_jsonb(p_old.description), to_jsonb(p_new.description)),
        ('state', to_jsonb(p_old.state), to_jsonb(p_new.state))
    ) AS c(field, old, new)
    WHERE c.old IS DISTINCT FROM c.new
$$;

-- Locks the users, the project row FOR KEY SHARE and the roadmap row FOR UPDATE; answers 'purged' with the user,
-- 'gone' when the project lacks the roadmap, or NULL when the write may go on.
CREATE OR REPLACE FUNCTION tracker.lock_roadmap_write(p_project uuid, p_roadmap uuid, p_users uuid[])
RETURNS TABLE(out_status text, out_detail text)
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
    v_user uuid;
BEGIN
    v_user := tracker.lock_users(p_users);
    IF v_user IS NOT NULL THEN
        RETURN QUERY SELECT 'purged'::text, v_user::text;
        RETURN;
    END IF;
    PERFORM 1 FROM tracker.projects WHERE id = p_project FOR KEY SHARE;
    PERFORM 1 FROM tracker.roadmaps WHERE id = p_roadmap AND project_id = p_project FOR UPDATE;
    IF NOT FOUND THEN
        RETURN QUERY SELECT 'gone'::text, NULL::text;
        RETURN;
    END IF;
    RETURN QUERY SELECT NULL::text, NULL::text;
END;
$$;

-- 'cap' when the project already holds p_cap roadmaps. A name the project holds is the unique violation of
-- roadmaps_project_name_idx.
CREATE OR REPLACE FUNCTION tracker.create_roadmap(
    p_project uuid, p_name text, p_description text, p_actor uuid, p_on_behalf_of uuid, p_model text, p_cap integer)
RETURNS TABLE(out_status text, out_detail text, out_id text, out_project text, out_name text, out_description text,
              out_state text, out_version bigint, out_created_by text, out_created_at text, out_updated_at text)
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
    v_user uuid;
    v_new tracker.roadmaps;
    v_changes jsonb;
BEGIN
    v_user := tracker.lock_users(ARRAY[p_actor, p_on_behalf_of]);
    IF v_user IS NOT NULL THEN
        out_status := 'purged'; out_detail := v_user::text; RETURN NEXT; RETURN;
    END IF;
    -- FOR NO KEY UPDATE queues the project's creates, so the count holds until this one commits; the other writes
    -- take FOR KEY SHARE and do not wait for it.
    PERFORM 1 FROM tracker.projects WHERE id = p_project AND granted FOR NO KEY UPDATE;
    IF NOT FOUND THEN
        out_status := 'gone'; RETURN NEXT; RETURN;
    END IF;
    IF (SELECT count(*) FROM tracker.roadmaps WHERE project_id = p_project) >= p_cap THEN
        out_status := 'cap'; RETURN NEXT; RETURN;
    END IF;
    INSERT INTO tracker.roadmaps (id, project_id, name, description, created_by)
    VALUES (gen_random_uuid(), p_project, p_name, p_description, p_actor)
    RETURNING * INTO v_new;
    v_changes := tracker.roadmap_changes(NULL, v_new);
    IF v_new.description = '' THEN
        v_changes := v_changes - 'description';
    END IF;
    INSERT INTO tracker.roadmap_history (roadmap_id, version, actor, on_behalf_of, model, at, reason, changes)
    VALUES (v_new.id, v_new.version, p_actor, p_on_behalf_of, p_model, v_new.created_at, 'create', v_changes);
    RETURN QUERY SELECT 'ok'::text, NULL::text, c.* FROM tracker.roadmap_columns(v_new.id) c;
END;
$$;

-- NULL is a field not given; p_clear names the fields to clear.
CREATE OR REPLACE FUNCTION tracker.edit_roadmap(
    p_project uuid, p_roadmap uuid, p_expected bigint, p_name text, p_description text, p_clear text[],
    p_actor uuid, p_on_behalf_of uuid, p_model text)
RETURNS TABLE(out_status text, out_detail text, out_id text, out_project text, out_name text, out_description text,
              out_state text, out_version bigint, out_created_by text, out_created_at text, out_updated_at text)
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
    v_status text;
    v_detail text;
    v_old tracker.roadmaps;
    v_new tracker.roadmaps;
    v_changes jsonb;
BEGIN
    SELECT l.out_status, l.out_detail INTO v_status, v_detail
    FROM tracker.lock_roadmap_write(p_project, p_roadmap, ARRAY[p_actor, p_on_behalf_of]) l;
    IF v_status IS NOT NULL THEN
        out_status := v_status; out_detail := v_detail; RETURN NEXT; RETURN;
    END IF;
    SELECT * INTO v_old FROM tracker.roadmaps WHERE id = p_roadmap;
    IF v_old.version <> p_expected THEN
        out_status := 'stale'; out_detail := v_old.version::text; RETURN NEXT; RETURN;
    END IF;
    v_new := v_old;
    v_new.name := coalesce(p_name, v_old.name);
    v_new.description := CASE WHEN 'description' = ANY(p_clear) THEN '' ELSE coalesce(p_description, v_old.description) END;
    v_changes := tracker.roadmap_changes(v_old, v_new);
    IF v_changes = '{}' THEN
        out_status := 'unchanged'; RETURN NEXT; RETURN;
    END IF;
    UPDATE tracker.roadmaps SET name = v_new.name, description = v_new.description, version = version + 1,
        updated_at = now()
    WHERE id = p_roadmap RETURNING * INTO v_new;
    INSERT INTO tracker.roadmap_history (roadmap_id, version, actor, on_behalf_of, model, at, reason, changes)
    VALUES (p_roadmap, v_new.version, p_actor, p_on_behalf_of, p_model, v_new.updated_at, 'edit', v_changes);
    RETURN QUERY SELECT 'ok'::text, NULL::text, c.* FROM tracker.roadmap_columns(p_roadmap) c;
END;
$$;

-- 'unchanged' when the roadmap is already in p_state. Its milestones stay on it either way (D3).
CREATE OR REPLACE FUNCTION tracker.set_roadmap_state(
    p_project uuid, p_roadmap uuid, p_expected bigint, p_state text, p_actor uuid, p_on_behalf_of uuid, p_model text)
RETURNS TABLE(out_status text, out_detail text, out_id text, out_project text, out_name text, out_description text,
              out_state text, out_version bigint, out_created_by text, out_created_at text, out_updated_at text)
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
    v_status text;
    v_detail text;
    v_old tracker.roadmaps;
    v_new tracker.roadmaps;
BEGIN
    SELECT l.out_status, l.out_detail INTO v_status, v_detail
    FROM tracker.lock_roadmap_write(p_project, p_roadmap, ARRAY[p_actor, p_on_behalf_of]) l;
    IF v_status IS NOT NULL THEN
        out_status := v_status; out_detail := v_detail; RETURN NEXT; RETURN;
    END IF;
    SELECT * INTO v_old FROM tracker.roadmaps WHERE id = p_roadmap;
    IF v_old.version <> p_expected THEN
        out_status := 'stale'; out_detail := v_old.version::text; RETURN NEXT; RETURN;
    END IF;
    IF v_old.state = p_state THEN
        out_status := 'unchanged'; RETURN NEXT; RETURN;
    END IF;
    UPDATE tracker.roadmaps SET state = p_state, version = version + 1, updated_at = now()
    WHERE id = p_roadmap RETURNING * INTO v_new;
    INSERT INTO tracker.roadmap_history (roadmap_id, version, actor, on_behalf_of, model, at, reason, changes)
    VALUES (p_roadmap, v_new.version, p_actor, p_on_behalf_of, p_model, v_new.updated_at, 'set-state',
            tracker.roadmap_changes(v_old, v_new));
    RETURN QUERY SELECT 'ok'::text, NULL::text, c.* FROM tracker.roadmap_columns(p_roadmap) c;
END;
$$;

-- Deletes the roadmap and moves each of its milestones to no roadmap: each gets a version bump and a
-- milestone_history row 'roadmap-deleted' {"roadmap": [tracker.roadmap_ref of the roadmap, null]}. The roadmap's
-- history goes by ON DELETE CASCADE.
CREATE OR REPLACE FUNCTION tracker.delete_roadmap(
    p_project uuid, p_roadmap uuid, p_expected bigint, p_actor uuid, p_on_behalf_of uuid, p_model text)
RETURNS TABLE(out_status text, out_detail text)
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
    v_status text;
    v_detail text;
    v_version bigint;
    v_changes jsonb;
BEGIN
    SELECT l.out_status, l.out_detail INTO v_status, v_detail
    FROM tracker.lock_roadmap_write(p_project, p_roadmap, ARRAY[p_actor, p_on_behalf_of]) l;
    IF v_status IS NOT NULL THEN
        RETURN QUERY SELECT v_status, v_detail;
        RETURN;
    END IF;
    SELECT version INTO v_version FROM tracker.roadmaps WHERE id = p_roadmap;
    IF v_version <> p_expected THEN
        RETURN QUERY SELECT 'stale'::text, v_version::text;
        RETURN;
    END IF;
    -- A milestone write that puts a milestone on a roadmap holds that roadmap FOR SHARE (D6), so none lands on this
    -- one after the roadmap lock; one moving a milestone off it commits first and the re-check skips that row.
    PERFORM 1 FROM tracker.milestones WHERE roadmap_id = p_roadmap ORDER BY id FOR UPDATE;
    v_changes := jsonb_build_object('roadmap', jsonb_build_array(tracker.roadmap_ref(p_roadmap), NULL::jsonb));
    WITH moved AS (
        UPDATE tracker.milestones SET roadmap_id = NULL, version = version + 1, updated_at = now()
        WHERE roadmap_id = p_roadmap
        RETURNING id, version, updated_at
    )
    INSERT INTO tracker.milestone_history (milestone_id, version, actor, on_behalf_of, model, at, reason, changes)
    SELECT m.id, m.version, p_actor, p_on_behalf_of, p_model, m.updated_at, 'roadmap-deleted', v_changes FROM moved m;
    DELETE FROM tracker.roadmaps WHERE id = p_roadmap;
    RETURN QUERY SELECT 'ok'::text, NULL::text;
END;
$$;"#;

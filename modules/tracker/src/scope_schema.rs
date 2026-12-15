pub(crate) const AREA_PATHS_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS tracker.area_paths (
    area_id  uuid     NOT NULL REFERENCES tracker.areas (id) ON DELETE CASCADE,
    pattern  text     NOT NULL CONSTRAINT area_paths_pattern_check CHECK (octet_length(pattern) BETWEEN 1 AND 256),
    position smallint NOT NULL CONSTRAINT area_paths_position_check CHECK (position BETWEEN 0 AND 63),
    CONSTRAINT area_paths_pkey PRIMARY KEY (area_id, pattern)
);

-- The area row FOR NO KEY UPDATE orders replace-sets of one area and lets item writes' foreign-key checks pass.
CREATE OR REPLACE FUNCTION tracker.set_area_paths(p_project uuid, p_area uuid, p_patterns text[])
RETURNS text
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
    v_archived boolean;
BEGIN
    SELECT archived INTO v_archived FROM tracker.areas WHERE id = p_area AND project_id = p_project FOR NO KEY UPDATE;
    IF NOT FOUND THEN
        RETURN 'gone';
    END IF;
    IF v_archived THEN
        RETURN 'archived';
    END IF;
    DELETE FROM tracker.area_paths WHERE area_id = p_area;
    INSERT INTO tracker.area_paths (area_id, pattern, position)
    SELECT p_area, p.pattern, (p.ord - 1)::smallint FROM unnest(p_patterns) WITH ORDINALITY AS p(pattern, ord);
    RETURN 'ok';
END;
$$;"#;


/// No row is `trackerapi::DEFAULT_SCOPE_MODE`; a NULL `updated_by` is a purged user.
pub(crate) const PROJECT_SCOPE_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS tracker.project_scope (
    project_id uuid        NOT NULL REFERENCES tracker.projects (id) ON DELETE CASCADE
                           CONSTRAINT project_scope_pkey PRIMARY KEY,
    mode       text        NOT NULL CONSTRAINT project_scope_mode_check CHECK (mode IN ('off', 'warn', 'enforce')),
    updated_by uuid,
    updated_at timestamptz NOT NULL DEFAULT now()
);

-- The actor's lock, then the project row FOR KEY SHARE (a project delete waits) and the scope row FOR UPDATE;
-- 'gone' for no such project, 'conflict' with the current mode (p_default without a row) when it is not p_from.
-- A first write racing another inserts nothing and reads the winner's mode.
CREATE OR REPLACE FUNCTION tracker.set_scope_mode(p_project uuid, p_from text, p_to text, p_actor uuid, p_default text)
RETURNS TABLE(out_status text, out_detail text, out_at text)
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
    v_user uuid;
    v_current text;
    v_at timestamptz := now();
BEGIN
    v_user := tracker.lock_users(ARRAY[p_actor]);
    IF v_user IS NOT NULL THEN
        RETURN QUERY SELECT 'purged'::text, v_user::text, NULL::text;
        RETURN;
    END IF;
    PERFORM 1 FROM tracker.projects WHERE id = p_project FOR KEY SHARE;
    IF NOT FOUND THEN
        RETURN QUERY SELECT 'gone'::text, NULL::text, NULL::text;
        RETURN;
    END IF;
    SELECT mode INTO v_current FROM tracker.project_scope WHERE project_id = p_project FOR UPDATE;
    IF NOT FOUND THEN
        IF p_from <> p_default THEN
            RETURN QUERY SELECT 'conflict'::text, p_default, NULL::text;
            RETURN;
        END IF;
        INSERT INTO tracker.project_scope (project_id, mode, updated_by, updated_at)
        VALUES (p_project, p_to, p_actor, v_at) ON CONFLICT (project_id) DO NOTHING;
        IF NOT FOUND THEN
            SELECT mode INTO v_current FROM tracker.project_scope WHERE project_id = p_project;
            RETURN QUERY SELECT 'conflict'::text, v_current, NULL::text;
            RETURN;
        END IF;
    ELSIF v_current <> p_from THEN
        RETURN QUERY SELECT 'conflict'::text, v_current, NULL::text;
        RETURN;
    ELSE
        UPDATE tracker.project_scope SET mode = p_to, updated_by = p_actor, updated_at = v_at WHERE project_id = p_project;
    END IF;
    RETURN QUERY SELECT 'ok'::text, NULL::text, tracker.utc_text(v_at);
END;
$$;"#;

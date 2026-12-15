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

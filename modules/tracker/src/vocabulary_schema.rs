//! The vocabulary writes, one function and one transaction each, every one answering a status and,
//! for `ok`, `noop` and `stale`, the row's version. A kind's table comes from
//! `tracker.vocabulary_table`, never from the caller's text.

pub(crate) const VOCABULARY_DDL: &str = r#"
CREATE OR REPLACE FUNCTION tracker.vocabulary_table(p_kind text) RETURNS text
LANGUAGE plpgsql IMMUTABLE AS $$
DECLARE
    v_table text := CASE p_kind WHEN 'type' THEN 'tracker.types' WHEN 'flag' THEN 'tracker.flags'
                                WHEN 'priority' THEN 'tracker.priorities' END;
BEGIN
    IF v_table IS NULL THEN
        RAISE EXCEPTION 'tracker: no vocabulary kind %', p_kind;
    END IF;
    RETURN v_table;
END;
$$;

-- The table lock comes before any row write, so two adds cannot both pass the count cap.
CREATE OR REPLACE FUNCTION tracker.add_value(p_kind text, p_name text, p_description text, p_position smallint,
                                             p_cap integer)
RETURNS TABLE(out_status text, out_version integer)
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
    v_table text := tracker.vocabulary_table(p_kind);
    v_count bigint;
BEGIN
    EXECUTE format('LOCK TABLE %s IN SHARE ROW EXCLUSIVE MODE', v_table);
    EXECUTE format('SELECT count(*) FROM %s', v_table) INTO v_count;
    IF v_count >= p_cap THEN
        out_status := 'cap'; RETURN NEXT; RETURN;
    END IF;
    EXECUTE format('INSERT INTO %s (name, description, position) VALUES ($1, $2, $3) '
                   || 'ON CONFLICT (name) DO NOTHING RETURNING version', v_table)
        INTO out_version USING p_name, p_description, p_position;
    out_status := CASE WHEN out_version IS NULL THEN 'taken' ELSE 'ok' END;
    RETURN NEXT;
END;
$$;

CREATE OR REPLACE FUNCTION tracker.edit_value(p_kind text, p_name text, p_version integer, p_description text,
                                              p_position smallint)
RETURNS TABLE(out_status text, out_version integer)
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
    v_table text := tracker.vocabulary_table(p_kind);
    v_description text;
    v_position smallint;
BEGIN
    EXECUTE format('SELECT version, description, position FROM %s WHERE name = $1 FOR UPDATE', v_table)
        INTO out_version, v_description, v_position USING p_name;
    IF out_version IS NULL THEN
        out_status := 'gone';
    ELSIF v_description = p_description AND v_position = p_position THEN
        out_status := 'noop';
    ELSIF out_version <> p_version THEN
        out_status := 'stale';
    ELSE
        EXECUTE format('UPDATE %s SET description = $2, position = $3, version = version + 1 WHERE name = $1 '
                       || 'RETURNING version', v_table)
            INTO out_version USING p_name, p_description, p_position;
        out_status := 'ok';
    END IF;
    RETURN NEXT;
END;
$$;

-- FOR UPDATE waits out the item writes holding the row FOR SHARE (tracker.check_vocabulary), and
-- every later one sees it archived and is refused.
CREATE OR REPLACE FUNCTION tracker.set_value_archived(p_kind text, p_name text, p_version integer, p_archived boolean)
RETURNS TABLE(out_status text, out_version integer)
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
    v_table text := tracker.vocabulary_table(p_kind);
    v_archived boolean;
BEGIN
    EXECUTE format('SELECT version, archived FROM %s WHERE name = $1 FOR UPDATE', v_table)
        INTO out_version, v_archived USING p_name;
    IF out_version IS NULL THEN
        out_status := 'gone';
    ELSIF v_archived = p_archived THEN
        out_status := 'noop';
    ELSIF out_version <> p_version THEN
        out_status := 'stale';
    ELSE
        EXECUTE format('UPDATE %s SET archived = $2, version = version + 1 WHERE name = $1 RETURNING version', v_table)
            INTO out_version USING p_name, p_archived;
        out_status := 'ok';
    END IF;
    RETURN NEXT;
END;
$$;

-- Only an archived value no item holds. No item lock is needed: no writer can give an item an
-- archived value, so the items holding it can only drop it while this runs.
CREATE OR REPLACE FUNCTION tracker.delete_value(p_kind text, p_name text, p_version integer)
RETURNS TABLE(out_status text, out_version integer)
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
    v_table text := tracker.vocabulary_table(p_kind);
    v_archived boolean;
BEGIN
    EXECUTE format('SELECT version, archived FROM %s WHERE name = $1 FOR UPDATE', v_table)
        INTO out_version, v_archived USING p_name;
    IF out_version IS NULL THEN
        out_status := 'gone';
    ELSIF out_version <> p_version THEN
        out_status := 'stale';
    ELSIF NOT v_archived THEN
        out_status := 'live';
    ELSIF (CASE p_kind
              WHEN 'type' THEN EXISTS (SELECT 1 FROM tracker.items WHERE type = p_name)
              WHEN 'priority' THEN EXISTS (SELECT 1 FROM tracker.items WHERE priority = p_name)
              ELSE EXISTS (SELECT 1 FROM tracker.items WHERE flags @> ARRAY[p_name])
          END) THEN
        out_status := 'in-use';
    ELSE
        EXECUTE format('DELETE FROM %s WHERE name = $1', v_table) USING p_name;
        out_status := 'ok';
        out_version := NULL;
    END IF;
    RETURN NEXT;
END;
$$;"#;

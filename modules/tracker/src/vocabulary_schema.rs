//! The vocabulary writes, one function and one transaction each, every one answering a status and,
//! for `ok`, `noop` and `stale`, the row's version; a remap's `ok` also answers the count of items it
//! rewrote. A rename is three of them (`begin_rename`, `remap_value`, `delete_value`), run in order by
//! `vocabulary_store::rename`. A kind's table comes from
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
$$;

-- A remap of an archived value onto a live one, or onto nothing for a flag or a priority. Lock order:
-- the source row FOR SHARE (its archive committed before, so no writer gives an item the source), the
-- target row FOR SHARE (an archive of it waits for this commit), then the items holding the source
-- ORDER BY id FOR UPDATE, as the purge sweep and tracker.delete_project lock them, never the project
-- row. Each item gets version + 1, the new value (flags replaced, deduped and sorted bytewise as
-- items.rs stores them) and one history row by the operator with no actor.
CREATE OR REPLACE FUNCTION tracker.remap_value(p_kind text, p_from text, p_to text, p_from_version integer,
                                               p_operator text, p_reason text)
RETURNS TABLE(out_status text, out_version integer, out_count bigint)
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
    v_table text := tracker.vocabulary_table(p_kind);
    v_to text := nullif(p_to, '');
    v_archived boolean;
    v_target_archived boolean;
    v_old tracker.items;
    v_new tracker.items;
BEGIN
    IF p_reason NOT IN ('remap', 'rename') THEN
        RAISE EXCEPTION 'tracker: no remap reason %', p_reason;
    END IF;
    EXECUTE format('SELECT version, archived FROM %s WHERE name = $1 FOR SHARE', v_table)
        INTO out_version, v_archived USING p_from;
    IF p_from = p_to THEN
        out_status := 'same';
    ELSIF out_version IS NULL THEN
        out_status := 'gone';
    ELSIF out_version <> p_from_version THEN
        out_status := 'stale';
    ELSIF NOT v_archived THEN
        out_status := 'not-archived';
    ELSIF v_to IS NULL AND p_kind = 'type' THEN
        out_status := 'target';
    ELSIF v_to IS NOT NULL THEN
        EXECUTE format('SELECT archived FROM %s WHERE name = $1 FOR SHARE', v_table)
            INTO v_target_archived USING v_to;
        IF v_target_archived IS DISTINCT FROM false THEN
            out_status := 'target';
        END IF;
    END IF;
    IF out_status IS NOT NULL THEN
        RETURN NEXT;
        RETURN;
    END IF;
    PERFORM 1 FROM tracker.items i
    WHERE (CASE p_kind WHEN 'type' THEN i.type = p_from WHEN 'priority' THEN i.priority = p_from
                       ELSE i.flags @> ARRAY[p_from] END)
    ORDER BY i.id FOR UPDATE;
    out_count := 0;
    FOR v_old IN
        SELECT * FROM tracker.items i
        WHERE (CASE p_kind WHEN 'type' THEN i.type = p_from WHEN 'priority' THEN i.priority = p_from
                           ELSE i.flags @> ARRAY[p_from] END)
        ORDER BY i.id
    LOOP
        UPDATE tracker.items i SET
            type = CASE WHEN p_kind = 'type' THEN v_to ELSE i.type END,
            priority = CASE WHEN p_kind = 'priority' THEN v_to ELSE i.priority END,
            flags = CASE WHEN p_kind = 'flag'
                         THEN ARRAY(SELECT DISTINCT f COLLATE "C" FROM unnest(array_replace(i.flags, p_from, v_to)) f
                                    WHERE f IS NOT NULL ORDER BY 1)
                         ELSE i.flags END,
            version = i.version + 1,
            updated_at = now()
        WHERE i.id = v_old.id
        RETURNING i.* INTO v_new;
        INSERT INTO tracker.item_history (item_id, version, actor, at, reason, changes, operator)
        VALUES (v_new.id, v_new.version, NULL, v_new.updated_at, p_reason, tracker.item_changes(v_old, v_new), p_operator);
        out_count := out_count + 1;
    END LOOP;
    out_status := 'ok';
    RETURN NEXT;
END;
$$;

-- The first transaction of a rename. The table lock comes before any row write, as in add_value, and
-- the count cap counts the old row, so a full table refuses a rename. The new name copies the old
-- one's description and position, live at version 1, and the old row is archived on the version the
-- operator saw. Its version after the archive answers, for the remap and the delete that follow.
CREATE OR REPLACE FUNCTION tracker.begin_rename(p_kind text, p_from text, p_to text, p_version integer,
                                                p_cap integer)
RETURNS TABLE(out_status text, out_version integer)
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
    v_table text := tracker.vocabulary_table(p_kind);
    v_archived boolean;
    v_description text;
    v_position smallint;
    v_taken boolean;
    v_count bigint;
BEGIN
    EXECUTE format('LOCK TABLE %s IN SHARE ROW EXCLUSIVE MODE', v_table);
    EXECUTE format('SELECT version, archived, description, position FROM %s WHERE name = $1 FOR UPDATE', v_table)
        INTO out_version, v_archived, v_description, v_position USING p_from;
    EXECUTE format('SELECT EXISTS (SELECT 1 FROM %s WHERE name = $1)', v_table) INTO v_taken USING p_to;
    EXECUTE format('SELECT count(*) FROM %s', v_table) INTO v_count;
    IF p_from = p_to THEN
        out_status := 'same';
    ELSIF out_version IS NULL THEN
        out_status := 'gone';
    ELSIF out_version <> p_version THEN
        out_status := 'stale';
    ELSIF v_archived THEN
        out_status := 'archived';
    ELSIF v_taken THEN
        out_status := 'taken';
    ELSIF v_count >= p_cap THEN
        out_status := 'cap';
    ELSE
        EXECUTE format('INSERT INTO %s (name, description, position) VALUES ($1, $2, $3)', v_table)
            USING p_to, v_description, v_position;
        EXECUTE format('UPDATE %s SET archived = true, version = version + 1 WHERE name = $1 RETURNING version', v_table)
            INTO out_version USING p_from;
        out_status := 'ok';
    END IF;
    RETURN NEXT;
END;
$$;"#;

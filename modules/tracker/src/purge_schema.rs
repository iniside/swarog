//! The purge sweep. `tracker.purge_entries` lists every (table, column, action) that holds a user,
//! one entry each; a fire takes at most `p_per_fire` tombstones and clears at most `p_per_fire`
//! user references over the entries in order, and stamps a tombstone `swept_at` only once no entry has a row
//! of that user left, so a user with more rows is finished by later fires. An item change bumps the
//! item's `version` and writes a `purge` history row with a NULL actor that names the field
//! cleared, never the id; `clear-item-deleted` and `clear-history-deleted` also set the column's
//! `<col>_deleted` mark. `clear-row` and `clear-row-deleted` clear a comment's, link's, decision's, commit's, document's,
//! revision's, status change's, project scope's, step event's, milestone's, milestone history row's, roadmap's, roadmap history row's, pair's or shared view's column (and the mark) with no item version or history,
//! picking rows by `ctid` since `tracker.commits` has no `id`: a NULL author, link creator, decision recorder, decider,
//! pusher, status changer, scope mode setter, step event actor, milestone creator, roadmap creator, view creator or pair resolver already reads as deleted. A row a concurrent write moved between the pick and the
//! update is left to a later fire.
//! `delete-row` deletes the rows whole: a private saved view, whose cleared owner would make it a shared one.
//! `release-claim` releases a claim held by or for the user whole (no `claimed_for_deleted` mark):
//! it clears every claim column and reopens the item, its history row naming the state, the claim
//! users and the claim model it cleared with their previous values as `unclaim`'s `item_changes` does,
//! a purged user's id written as JSON null (the deleted mark `null-history-key` leaves) and never the id.
//!
//! The sweep takes each user's lock (`schema.rs`) before any row, so a write that stored the user
//! without seeing the tombstone commits before the sweep reads that user's rows, then, before the
//! first entry and in the system order (roadmaps, then milestones, then documents, then items, each in id order),
//! every roadmap, milestone and document holding one of the fire's users in a purged column, and the items the fire's
//! item entries may change: under each item entry's predicate its `p_per_fire` lowest ids. An item entry changes only
//! items so locked; a roadmap, milestone or document entry's `ctid` pick lies in the rows so locked.

pub(crate) const PURGE_DDL: &str = r#"
CREATE OR REPLACE FUNCTION tracker.purge_entries()
RETURNS TABLE(pos integer, tbl text, col text, action text)
LANGUAGE sql IMMUTABLE AS $$
    VALUES (1, 'projects', 'registered_by', 'delete-pending'),
           (2, 'items', 'owner', 'clear-item'),
           (3, 'items', 'delegate', 'clear-item'),
           (4, 'items', 'created_by', 'clear-item'),
           (5, 'items', 'on_behalf_of', 'clear-item-deleted'),
           (6, 'item_history', 'actor', 'clear-history'),
           (7, 'item_history', 'on_behalf_of', 'clear-history-deleted'),
           (8, 'item_history', 'owner', 'null-history-key'),
           (9, 'item_history', 'delegate', 'null-history-key'),
           (10, 'comments', 'author', 'clear-row'),
           (11, 'comments', 'on_behalf_of', 'clear-row-deleted'),
           (12, 'links', 'created_by', 'clear-row'),
           (13, 'links', 'on_behalf_of', 'clear-row-deleted'),
           (14, 'items', 'claimed_by', 'release-claim'),
           (15, 'items', 'claimed_for', 'release-claim'),
           (16, 'item_history', 'claimed_by', 'null-history-key'),
           (17, 'item_history', 'claimed_for', 'null-history-key'),
           (18, 'decisions', 'recorded_by', 'clear-row'),
           (19, 'decisions', 'on_behalf_of', 'clear-row-deleted'),
           (20, 'decisions', 'decided_by', 'clear-row'),
           (21, 'commits', 'pushed_by', 'clear-row'),
           (22, 'documents', 'created_by', 'clear-row'),
           (23, 'documents', 'updated_by', 'clear-row'),
           (24, 'documents', 'on_behalf_of', 'clear-row-deleted'),
           (25, 'document_revisions', 'author', 'clear-row'),
           (26, 'document_revisions', 'on_behalf_of', 'clear-row-deleted'),
           (27, 'document_status_changes', 'actor', 'clear-row'),
           (28, 'document_status_changes', 'on_behalf_of', 'clear-row-deleted'),
           (29, 'project_scope', 'updated_by', 'clear-row'),
           (30, 'step_events', 'actor', 'clear-row'),
           (31, 'step_events', 'on_behalf_of', 'clear-row-deleted'),
           (32, 'milestones', 'created_by', 'clear-row'),
           (33, 'milestone_history', 'actor', 'clear-row'),
           (34, 'milestone_history', 'on_behalf_of', 'clear-row-deleted'),
           (35, 'duplicate_pairs', 'resolved_by', 'clear-row'),
           (36, 'duplicate_pairs', 'on_behalf_of', 'clear-row-deleted'),
           (37, 'roadmaps', 'created_by', 'clear-row'),
           (38, 'roadmap_history', 'actor', 'clear-row'),
           (39, 'roadmap_history', 'on_behalf_of', 'clear-row-deleted'),
           (40, 'saved_views', 'owner_user_id', 'delete-row'),
           (41, 'saved_views', 'created_by', 'clear-row')
$$;

-- The rows of an entry holding a user of $1 (uuid[]), $2 the same users as text[].
CREATE OR REPLACE FUNCTION tracker.purge_predicate(p_col text, p_action text) RETURNS text
LANGUAGE plpgsql IMMUTABLE AS $$
BEGIN
    RETURN CASE p_action
        WHEN 'delete-pending' THEN format('NOT granted AND %I = ANY($1)', p_col)
        WHEN 'null-history-key' THEN format('(changes -> %L) ?| $2', p_col)
        ELSE format('%I = ANY($1)', p_col)
    END;
END;
$$;

-- p_items: the items an item entry may change (locked by the sweep); other entries ignore it.
CREATE OR REPLACE FUNCTION tracker.purge_entry(p_tbl text, p_col text, p_action text, p_users uuid[], p_limit bigint,
                                               p_items uuid[])
RETURNS bigint
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
    v_where text := tracker.purge_predicate(p_col, p_action);
    v_done bigint;
BEGIN
    IF p_action = 'delete-pending' THEN
        EXECUTE format('DELETE FROM tracker.%I WHERE id IN (SELECT id FROM tracker.%I WHERE %s ORDER BY id LIMIT $3)',
                       p_tbl, p_tbl, v_where)
            USING p_users, p_users::text[], p_limit;
    ELSIF p_action IN ('clear-item', 'clear-item-deleted') THEN
        EXECUTE format(
            'WITH picked AS (SELECT id FROM tracker.items WHERE %s AND id = ANY($4) ORDER BY id LIMIT $3 FOR UPDATE), '
            || 'changed AS (UPDATE tracker.items i SET %I = NULL%s, version = i.version + 1, updated_at = now() '
            || 'FROM picked WHERE i.id = picked.id RETURNING i.id, i.version, i.updated_at) '
            || 'INSERT INTO tracker.item_history (item_id, version, at, reason, changes) '
            || 'SELECT id, version, updated_at, ''purge'', jsonb_build_object(%L, jsonb_build_array(NULL::text, NULL::text)) '
            || 'FROM changed',
            v_where, p_col,
            CASE WHEN p_action = 'clear-item-deleted' THEN format(', %I = true', p_col || '_deleted') ELSE '' END,
            p_col)
            USING p_users, p_users::text[], p_limit, p_items;
    ELSIF p_action = 'release-claim' THEN
        EXECUTE format(
            'WITH picked AS (SELECT id, claimed_by, claimed_for, claim_model FROM tracker.items WHERE %s '
            || 'AND id = ANY($4) ORDER BY id LIMIT $3 FOR UPDATE), '
            || 'changed AS (UPDATE tracker.items i SET state = ''open'', claimed_by = NULL, claimed_for = NULL, '
            || 'claim_model = '''', claim_token = NULL, claim_expires_at = NULL, version = i.version + 1, '
            || 'updated_at = now() FROM picked WHERE i.id = picked.id '
            || 'RETURNING i.id, i.version, i.updated_at, picked.claimed_by, picked.claimed_for, picked.claim_model) '
            || 'INSERT INTO tracker.item_history (item_id, version, at, reason, changes) '
            || 'SELECT id, version, updated_at, ''purge'', jsonb_build_object('
            || '''state'', jsonb_build_array(''in-progress'', ''open''), '
            || '''claimed_by'', jsonb_build_array(CASE WHEN claimed_by = ANY($1) THEN NULL ELSE claimed_by::text END, '
            || 'NULL::text)) '
            || '|| CASE WHEN claimed_for IS NULL THEN ''{}''::jsonb '
            || 'ELSE jsonb_build_object(''claimed_for'', jsonb_build_array('
            || 'CASE WHEN claimed_for = ANY($1) THEN NULL ELSE claimed_for::text END, NULL::text)) END '
            || '|| CASE WHEN claim_model = '''' THEN ''{}''::jsonb '
            || 'ELSE jsonb_build_object(''claim_model'', jsonb_build_array(claim_model, '''')) END '
            || 'FROM changed',
            v_where)
            USING p_users, p_users::text[], p_limit, p_items;
    ELSIF p_action IN ('clear-history', 'clear-history-deleted') THEN
        EXECUTE format(
            'UPDATE tracker.item_history SET %I = NULL%s WHERE (item_id, version) IN '
            || '(SELECT item_id, version FROM tracker.item_history WHERE %s ORDER BY item_id, version LIMIT $3)',
            p_col,
            CASE WHEN p_action = 'clear-history-deleted' THEN format(', %I = true', p_col || '_deleted') ELSE '' END,
            v_where)
            USING p_users, p_users::text[], p_limit;
    ELSIF p_action IN ('clear-row', 'clear-row-deleted') THEN
        EXECUTE format(
            'UPDATE tracker.%I SET %I = NULL%s WHERE ctid = ANY (ARRAY(SELECT ctid FROM tracker.%I WHERE %s ORDER BY ctid LIMIT $3))',
            p_tbl, p_col,
            CASE WHEN p_action = 'clear-row-deleted' THEN format(', %I = true', p_col || '_deleted') ELSE '' END,
            p_tbl, v_where)
            USING p_users, p_users::text[], p_limit;
    ELSIF p_action = 'delete-row' THEN
        EXECUTE format(
            'DELETE FROM tracker.%I WHERE ctid = ANY (ARRAY(SELECT ctid FROM tracker.%I WHERE %s ORDER BY ctid LIMIT $3))',
            p_tbl, p_tbl, v_where)
            USING p_users, p_users::text[], p_limit;
    ELSIF p_action = 'null-history-key' THEN
        EXECUTE format(
            'UPDATE tracker.item_history SET changes = jsonb_set(changes, ARRAY[%L], '
            || '(SELECT jsonb_agg(CASE WHEN e #>> ''{}'' = ANY($2) THEN ''null''::jsonb ELSE e END ORDER BY o) '
            || 'FROM jsonb_array_elements(changes -> %L) WITH ORDINALITY AS a(e, o))) '
            || 'WHERE (item_id, version) IN '
            || '(SELECT item_id, version FROM tracker.item_history WHERE %s ORDER BY item_id, version LIMIT $3)',
            p_col, p_col, v_where)
            USING p_users, p_users::text[], p_limit;
    ELSE
        RAISE EXCEPTION 'tracker: unknown purge action %', p_action;
    END IF;
    GET DIAGNOSTICS v_done = ROW_COUNT;
    RETURN v_done;
END;
$$;

CREATE OR REPLACE FUNCTION tracker.purge_rows_left(p_tbl text, p_col text, p_action text, p_user uuid)
RETURNS boolean
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
    v_left boolean;
BEGIN
    EXECUTE format('SELECT EXISTS (SELECT 1 FROM tracker.%I WHERE %s)', p_tbl, tracker.purge_predicate(p_col, p_action))
        INTO v_left
        USING ARRAY[p_user], ARRAY[p_user::text];
    RETURN v_left;
END;
$$;

CREATE OR REPLACE FUNCTION tracker.sweep_purged_users(p_per_fire bigint)
RETURNS bigint
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
    v_users uuid[];
    v_key integer;
    v_entry record;
    v_left bigint := p_per_fire;
    v_done bigint;
    v_total bigint := 0;
    v_items_where text;
    v_items uuid[] := '{}';
    v_documents_where text;
    v_milestones_where text;
    v_roadmaps_where text;
BEGIN
    SELECT coalesce(array_agg(user_id ORDER BY user_id), '{}') INTO v_users
    FROM (SELECT user_id FROM tracker.purged_users WHERE swept_at IS NULL ORDER BY user_id LIMIT p_per_fire) pending;
    FOR v_key IN SELECT DISTINCT hashtext(u::text) FROM unnest(v_users) AS u ORDER BY 1 LOOP
        PERFORM pg_advisory_xact_lock(1953655669, v_key);
    END LOOP;
    -- The system order puts roadmaps (id order) before milestones (id order) before documents, as a milestone op
    -- and tracker.delete_project lock them. The roadmap and milestone entries' clear-row picks by ctid, so every
    -- roadmap, then every milestone, holding one of these users in a purged column is locked here, ORDER BY id FOR
    -- UPDATE, before any document or item, as the documents below. Roadmap history, milestone history and
    -- duplicate pair and saved view rows come last in the system order: the entries clear or delete them after these roadmaps, milestones,
    -- documents and items, so an op that locks one locks it after those rows.
    SELECT string_agg(format('(%s)', tracker.purge_predicate(e.col, e.action)), ' OR ' ORDER BY e.pos)
        INTO v_roadmaps_where
    FROM tracker.purge_entries() e WHERE e.tbl = 'roadmaps';
    IF cardinality(v_users) > 0 THEN
        EXECUTE format('SELECT 1 FROM tracker.roadmaps WHERE %s ORDER BY id FOR UPDATE', v_roadmaps_where)
            USING v_users, v_users::text[];
    END IF;
    SELECT string_agg(format('(%s)', tracker.purge_predicate(e.col, e.action)), ' OR ' ORDER BY e.pos)
        INTO v_milestones_where
    FROM tracker.purge_entries() e WHERE e.tbl = 'milestones';
    IF cardinality(v_users) > 0 THEN
        EXECUTE format('SELECT 1 FROM tracker.milestones WHERE %s ORDER BY id FOR UPDATE', v_milestones_where)
            USING v_users, v_users::text[];
    END IF;
    -- The system order is documents (id order) before items (id order), as tracker.sync_document (its
    -- document, then its step items) and tracker.delete_project lock them. The document entries' clear-row
    -- picks by ctid, so every document holding one of these users in a purged column is locked here,
    -- ORDER BY id FOR UPDATE, before any item: the users' locks keep a row from entering a predicate, so
    -- each entry's pick lies in these rows and its update waits for no document.
    SELECT string_agg(format('(%s)', tracker.purge_predicate(e.col, e.action)), ' OR ' ORDER BY e.pos)
        INTO v_documents_where
    FROM tracker.purge_entries() e WHERE e.tbl = 'documents';
    IF cardinality(v_users) > 0 THEN
        EXECUTE format('SELECT 1 FROM tracker.documents WHERE %s ORDER BY id FOR UPDATE', v_documents_where)
            USING v_users, v_users::text[];
    END IF;
    -- The items the item entries may change, locked once ORDER BY id FOR UPDATE before any entry
    -- runs, as a vocabulary remap and tracker.delete_project lock items. Locking per entry would
    -- restart the id order at each entry, and a remap holding a lower id than one entry locked would
    -- deadlock with the next entry. An entry picks its v_left <= p_per_fire lowest ids, and an earlier
    -- entry only takes rows out of its predicate, each such row counted in v_left, so its pick lies in
    -- the p_per_fire lowest ids of its predicate taken here; the users' locks keep new rows from
    -- matching. A row a concurrent write takes out of a predicate before it is locked here can still
    -- let an entry reach past these ids, so the entries change only items in v_items.
    SELECT string_agg(format('(SELECT id FROM tracker.items WHERE %s ORDER BY id LIMIT $3)',
                             tracker.purge_predicate(e.col, e.action)), ' UNION ALL ' ORDER BY e.pos)
        INTO v_items_where
    FROM tracker.purge_entries() e WHERE e.tbl = 'items';
    IF cardinality(v_users) > 0 THEN
        EXECUTE format('SELECT coalesce(array_agg(id ORDER BY id), ''{}'') FROM '
                       || '(SELECT id FROM tracker.items WHERE id IN (%s) ORDER BY id FOR UPDATE) locked',
                       v_items_where)
            INTO v_items
            USING v_users, v_users::text[], p_per_fire;
    END IF;
    FOR v_entry IN SELECT * FROM tracker.purge_entries() ORDER BY pos LOOP
        EXIT WHEN v_left <= 0;
        v_done := tracker.purge_entry(v_entry.tbl, v_entry.col, v_entry.action, v_users, v_left, v_items);
        v_left := v_left - v_done;
        v_total := v_total + v_done;
    END LOOP;
    UPDATE tracker.purged_users u SET swept_at = now()
    WHERE u.user_id = ANY(v_users)
      AND NOT EXISTS (SELECT 1 FROM tracker.purge_entries() e
                      WHERE tracker.purge_rows_left(e.tbl, e.col, e.action, u.user_id));
    RETURN v_total;
END;
$$;"#;

/// A view's `owner_user_id` is NULL for a shared view and the owner for a private one, so a purge deletes a private view
/// and never clears its owner. `created_by` is kept by a share and NULL once its user is purged. Plain `uuid` user
/// columns, no cross-module FK.
pub(crate) const SAVED_VIEW_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS tracker.saved_views (
    id            uuid        CONSTRAINT saved_views_pkey PRIMARY KEY,
    project_id    uuid        NOT NULL CONSTRAINT saved_views_project_fkey
                              REFERENCES tracker.projects (id) ON DELETE CASCADE,
    owner_user_id uuid,
    name          text        NOT NULL
                              CONSTRAINT saved_views_name_check CHECK (octet_length(name) BETWEEN 1 AND 64)
                              CONSTRAINT saved_views_name_control_check CHECK (name !~ '[\x01-\x1f\x7f-\x9f]'),
    query         text        NOT NULL CONSTRAINT saved_views_query_check CHECK (octet_length(query) <= 512),
    columns       text[]      NOT NULL CONSTRAINT saved_views_columns_check CHECK (cardinality(columns) <= 16),
    created_by    uuid,
    version       bigint      NOT NULL DEFAULT 1,
    created_at    timestamptz NOT NULL DEFAULT now(),
    updated_at    timestamptz NOT NULL DEFAULT now()
);"#;

/// The view writes, one transaction each, in the lock order: the user, the project row (`FOR NO KEY UPDATE` for a
/// shared create and a share, so they queue on the shared cap, else `FOR KEY SHARE`), then the view row. A view row
/// comes last in the module's order, after every roadmap, milestone, document, item and link. The user's lock holds the
/// count of the user's private views.
pub(crate) const SAVED_VIEW_WRITE_DDL: &str = r#"
CREATE OR REPLACE FUNCTION tracker.saved_view_columns(p_id uuid)
RETURNS TABLE(out_id text, out_project text, out_name text, out_query text, out_columns text[], out_shared boolean,
              out_created_by text, out_version bigint, out_created_at text, out_updated_at text)
LANGUAGE sql STABLE AS $$
    SELECT v.id::text, v.project_id::text, v.name, v.query, v.columns, v.owner_user_id IS NULL, v.created_by::text,
           v.version, tracker.utc_text(v.created_at), tracker.utc_text(v.updated_at)
    FROM tracker.saved_views v WHERE v.id = p_id
$$;

-- Locks the user, the project row and the view row; answers 'purged' for a deleted user, 'gone' when the project lacks
-- the view or it is another user's private one, 'forbidden' for a shared view (or a share) without p_may_write, 'stale'
-- with the stored version, or NULL when the write may go on.
CREATE OR REPLACE FUNCTION tracker.lock_saved_view(
    p_project uuid, p_view uuid, p_expected bigint, p_user uuid, p_may_write boolean, p_share boolean)
RETURNS TABLE(out_status text, out_detail text)
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
    v_view tracker.saved_views;
BEGIN
    IF tracker.lock_users(ARRAY[p_user]) IS NOT NULL THEN
        RETURN QUERY SELECT 'purged'::text, NULL::text;
        RETURN;
    END IF;
    IF p_share THEN
        PERFORM 1 FROM tracker.projects WHERE id = p_project FOR NO KEY UPDATE;
    ELSE
        PERFORM 1 FROM tracker.projects WHERE id = p_project FOR KEY SHARE;
    END IF;
    SELECT * INTO v_view FROM tracker.saved_views
    WHERE id = p_view AND project_id = p_project AND (owner_user_id IS NULL OR owner_user_id = p_user) FOR UPDATE;
    IF NOT FOUND THEN
        RETURN QUERY SELECT 'gone'::text, NULL::text;
    ELSIF NOT p_may_write AND (p_share OR v_view.owner_user_id IS NULL) THEN
        RETURN QUERY SELECT 'forbidden'::text, NULL::text;
    ELSIF v_view.version <> p_expected THEN
        RETURN QUERY SELECT 'stale'::text, v_view.version::text;
    ELSE
        RETURN QUERY SELECT NULL::text, NULL::text;
    END IF;
END;
$$;

-- 'cap' when the project's shared views, or the user's private ones there, already number p_cap. A name taken is the
-- unique violation of saved_views_shared_name_idx or saved_views_private_name_idx, here and in the other writes.
CREATE OR REPLACE FUNCTION tracker.create_saved_view(
    p_project uuid, p_user uuid, p_shared boolean, p_name text, p_query text, p_columns text[], p_cap integer)
RETURNS TABLE(out_status text, out_detail text, out_id text, out_project text, out_name text, out_query text,
              out_columns text[], out_shared boolean, out_created_by text, out_version bigint, out_created_at text,
              out_updated_at text)
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
    v_owner uuid := CASE WHEN p_shared THEN NULL ELSE p_user END;
    v_id uuid := gen_random_uuid();
BEGIN
    IF tracker.lock_users(ARRAY[p_user]) IS NOT NULL THEN
        out_status := 'purged'; RETURN NEXT; RETURN;
    END IF;
    IF p_shared THEN
        PERFORM 1 FROM tracker.projects WHERE id = p_project AND granted FOR NO KEY UPDATE;
    ELSE
        PERFORM 1 FROM tracker.projects WHERE id = p_project AND granted FOR KEY SHARE;
    END IF;
    IF NOT FOUND THEN
        out_status := 'gone'; RETURN NEXT; RETURN;
    END IF;
    IF (SELECT count(*) FROM tracker.saved_views v
        WHERE v.project_id = p_project AND v.owner_user_id IS NOT DISTINCT FROM v_owner) >= p_cap THEN
        out_status := 'cap'; RETURN NEXT; RETURN;
    END IF;
    INSERT INTO tracker.saved_views (id, project_id, owner_user_id, name, query, columns, created_by)
    VALUES (v_id, p_project, v_owner, p_name, p_query, p_columns, p_user);
    RETURN QUERY SELECT 'ok'::text, NULL::text, c.* FROM tracker.saved_view_columns(v_id) c;
END;
$$;

CREATE OR REPLACE FUNCTION tracker.edit_saved_view(
    p_project uuid, p_view uuid, p_expected bigint, p_user uuid, p_may_write boolean, p_name text, p_query text,
    p_columns text[])
RETURNS TABLE(out_status text, out_detail text, out_id text, out_project text, out_name text, out_query text,
              out_columns text[], out_shared boolean, out_created_by text, out_version bigint, out_created_at text,
              out_updated_at text)
LANGUAGE plpgsql VOLATILE AS $$
BEGIN
    SELECT l.out_status, l.out_detail INTO out_status, out_detail
    FROM tracker.lock_saved_view(p_project, p_view, p_expected, p_user, p_may_write, false) l;
    IF out_status IS NOT NULL THEN
        RETURN NEXT; RETURN;
    END IF;
    UPDATE tracker.saved_views v SET name = p_name, query = p_query, columns = p_columns, version = v.version + 1,
        updated_at = now()
    WHERE v.id = p_view AND (v.name, v.query, v.columns) IS DISTINCT FROM (p_name, p_query, p_columns);
    IF NOT FOUND THEN
        out_status := 'unchanged'; RETURN NEXT; RETURN;
    END IF;
    RETURN QUERY SELECT 'ok'::text, NULL::text, c.* FROM tracker.saved_view_columns(p_view) c;
END;
$$;

CREATE OR REPLACE FUNCTION tracker.delete_saved_view(
    p_project uuid, p_view uuid, p_expected bigint, p_user uuid, p_may_write boolean)
RETURNS TABLE(out_status text, out_detail text)
LANGUAGE plpgsql VOLATILE AS $$
BEGIN
    SELECT l.out_status, l.out_detail INTO out_status, out_detail
    FROM tracker.lock_saved_view(p_project, p_view, p_expected, p_user, p_may_write, false) l;
    IF out_status IS NULL THEN
        DELETE FROM tracker.saved_views WHERE id = p_view;
        out_status := 'ok';
    END IF;
    RETURN NEXT;
END;
$$;

-- 'unchanged' for a view already shared, 'cap' when the project already holds p_cap shared views.
CREATE OR REPLACE FUNCTION tracker.share_saved_view(
    p_project uuid, p_view uuid, p_expected bigint, p_user uuid, p_may_write boolean, p_cap integer)
RETURNS TABLE(out_status text, out_detail text, out_id text, out_project text, out_name text, out_query text,
              out_columns text[], out_shared boolean, out_created_by text, out_version bigint, out_created_at text,
              out_updated_at text)
LANGUAGE plpgsql VOLATILE AS $$
BEGIN
    SELECT l.out_status, l.out_detail INTO out_status, out_detail
    FROM tracker.lock_saved_view(p_project, p_view, p_expected, p_user, p_may_write, true) l;
    IF out_status IS NOT NULL THEN
        RETURN NEXT; RETURN;
    END IF;
    IF EXISTS (SELECT 1 FROM tracker.saved_views v WHERE v.id = p_view AND v.owner_user_id IS NULL) THEN
        out_status := 'unchanged'; RETURN NEXT; RETURN;
    END IF;
    IF (SELECT count(*) FROM tracker.saved_views v
        WHERE v.project_id = p_project AND v.owner_user_id IS NULL) >= p_cap THEN
        out_status := 'cap'; RETURN NEXT; RETURN;
    END IF;
    UPDATE tracker.saved_views v SET owner_user_id = NULL, version = v.version + 1, updated_at = now()
    WHERE v.id = p_view;
    RETURN QUERY SELECT 'ok'::text, NULL::text, c.* FROM tracker.saved_view_columns(p_view) c;
END;
$$;"#;

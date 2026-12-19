//! The comment and link tables and their writes. A link goes from an item to an item or to an
//! external value (`to_id` an item's uuid as text, or the value as given); `trackerapi::LINK_PAIRS` in
//! `links.rs` decides which pairs exist. A link with a document end (`id` the document's uuid as text) is one
//! of `trackerapi::DOC_LINK_PAIRS`, written by a document sync only. One row per (from, kind, to), whatever
//! wrote it: an automatic mention onto a row already there leaves that row. Every link change of an item
//! bumps the from item's version and writes a history row whose `changes` hold `{"links": [removed, added]}`,
//! each a list of `tracker.link_entry` objects or null; a document's `addresses` links
//! (`tracker.add_doc_mentions`) touch no item, nor does a merge that re-points a third item's link from the merged
//! item to the survivor: that third item gets no history row and no version bump, as the merge locks only the two
//! items it merges (`tracker.merge_items`, `dedupe_schema.rs`).
//!
//! Lock order of a write: the users, its item's project row `FOR KEY SHARE`, the item row, then the
//! project rows of the items it links to `FOR KEY SHARE` in id order. `tracker.delete_project` takes its
//! row `FOR UPDATE`, which waits for every such write, so no link outlives the items it joins. A
//! delivery then writes its commit rows (`commit_schema.rs`) in the same order: the pusher, the project
//! `FOR KEY SHARE`, the task items `FOR KEY SHARE` in id order, then the rows.

pub(crate) const LINK_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS tracker.comments (
    id           uuid        CONSTRAINT comments_pkey PRIMARY KEY,
    item_id      uuid        NOT NULL REFERENCES tracker.items (id) ON DELETE CASCADE,
    author       uuid,
    on_behalf_of uuid,
    on_behalf_of_deleted boolean NOT NULL DEFAULT false,
    model        text        NOT NULL DEFAULT '' CONSTRAINT comments_model_check CHECK (octet_length(model) <= 64),
    body         text        NOT NULL CONSTRAINT comments_body_check CHECK (octet_length(body) BETWEEN 1 AND 16384),
    created_at   timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS tracker.links (
    id           uuid        CONSTRAINT links_pkey PRIMARY KEY,
    from_kind    text        NOT NULL,
    from_id      text        NOT NULL,
    kind         text        NOT NULL,
    to_kind      text        NOT NULL,
    to_id        text        NOT NULL CONSTRAINT links_to_id_check CHECK (octet_length(to_id) BETWEEN 1 AND 128),
    source       text        NOT NULL CONSTRAINT links_source_check CHECK (source IN ('manual', 'mention', 'discovered', 'commit', 'review', 'sync')),
    source_ref   text,
    created_by   uuid,
    on_behalf_of uuid,
    on_behalf_of_deleted boolean NOT NULL DEFAULT false,
    model        text        NOT NULL DEFAULT '' CONSTRAINT links_model_check CHECK (octet_length(model) <= 64),
    created_at   timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT links_lore_revision_check CHECK (to_kind <> 'lore-revision' OR to_id ~ '^[0-9a-f]{32}:[0-9a-f]{64}$')
);

-- A link as a history entry names it, users never.
CREATE OR REPLACE FUNCTION tracker.link_entry(p_kind text, p_to_kind text, p_to text, p_source text, p_ref text)
RETURNS jsonb
LANGUAGE sql IMMUTABLE AS $$
    SELECT jsonb_build_object('kind', p_kind, 'to_kind', p_to_kind, 'to', p_to, 'source', p_source, 'source_ref', p_ref)
$$;

-- Links p_item as a mention to every item keyed (p_keys[i], p_ns[i]) that is not p_item and whose
-- project is readable (`tracker.project_readable`). Locks those projects FOR KEY SHARE.
-- Answers the entries of the links it added, NULL when none.
CREATE OR REPLACE FUNCTION tracker.add_mentions(
    p_item uuid, p_keys text[], p_ns bigint[], p_all boolean, p_readable uuid[], p_ref text, p_actor uuid,
    p_on_behalf_of uuid, p_model text)
RETURNS jsonb
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
    v_targets uuid[];
    v_added jsonb;
BEGIN
    IF coalesce(cardinality(p_keys), 0) = 0 THEN
        RETURN NULL;
    END IF;
    PERFORM 1 FROM tracker.projects p
    WHERE p.key = ANY(p_keys) AND tracker.project_readable(p.granted, p.public, p.id, p_all, p_readable)
    ORDER BY p.id FOR KEY SHARE;
    SELECT coalesce(array_agg(i.id ORDER BY i.id), '{}') INTO v_targets
    FROM unnest(p_keys, p_ns) AS k(key, n)
    JOIN tracker.projects p ON p.key = k.key
    JOIN tracker.items i ON i.project_id = p.id AND i.n = k.n
    WHERE i.id <> p_item AND tracker.project_readable(p.granted, p.public, p.id, p_all, p_readable);
    WITH added AS (
        INSERT INTO tracker.links (id, from_kind, from_id, kind, to_kind, to_id, source, source_ref, created_by,
                                   on_behalf_of, model)
        SELECT gen_random_uuid(), 'item', p_item::text, 'mentions', 'item', t::text, 'mention', p_ref, p_actor,
               p_on_behalf_of, p_model
        FROM unnest(v_targets) AS t
        ON CONFLICT (from_kind, from_id, kind, to_kind, to_id) DO NOTHING
        RETURNING to_id
    )
    SELECT jsonb_agg(tracker.link_entry('mentions', 'item', a.to_id, 'mention', p_ref) ORDER BY a.to_id) INTO v_added
    FROM added a;
    RETURN v_added;
END;
$$;

-- Replaces the 'addresses' links of the document p_document that its body wrote (source 'mention') with one
-- to every item keyed (p_keys[i], p_ns[i]) whose project is readable (`tracker.project_readable`); a link with
-- another source stays. A mention link to an item this writer cannot read is dropped, even when an earlier writer
-- who could read it wrote it. Precondition: the caller holds the document's project FOR NO KEY UPDATE, then the
-- document row FOR UPDATE (as tracker.sync_document does); documents lock before items, and this
-- takes no item row lock, only the target projects FOR KEY SHARE in id order (as add_mentions does), then the
-- document's addresses links FOR UPDATE in id order (as delete_project locks links). It writes no item_history
-- and bumps no item's version. Answers the number of links added plus removed.
CREATE OR REPLACE FUNCTION tracker.add_doc_mentions(
    p_document uuid, p_keys text[], p_ns bigint[], p_all boolean, p_readable uuid[], p_actor uuid,
    p_on_behalf_of uuid, p_model text)
RETURNS integer
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
    v_targets text[];
    v_removed integer;
    v_added integer;
BEGIN
    PERFORM 1 FROM tracker.projects p
    WHERE p.key = ANY(coalesce(p_keys, '{}')) AND tracker.project_readable(p.granted, p.public, p.id, p_all, p_readable)
    ORDER BY p.id FOR KEY SHARE;
    SELECT coalesce(array_agg(i.id::text ORDER BY i.id), '{}') INTO v_targets
    FROM unnest(p_keys, p_ns) AS k(key, n)
    JOIN tracker.projects p ON p.key = k.key
    JOIN tracker.items i ON i.project_id = p.id AND i.n = k.n
    WHERE tracker.project_readable(p.granted, p.public, p.id, p_all, p_readable);
    PERFORM 1 FROM tracker.links
    WHERE from_kind = 'document' AND from_id = p_document::text AND kind = 'addresses'
    ORDER BY id FOR UPDATE;
    DELETE FROM tracker.links
    WHERE from_kind = 'document' AND from_id = p_document::text AND kind = 'addresses' AND source = 'mention'
      AND NOT (to_kind = 'item' AND to_id = ANY(v_targets));
    GET DIAGNOSTICS v_removed = ROW_COUNT;
    INSERT INTO tracker.links (id, from_kind, from_id, kind, to_kind, to_id, source, created_by, on_behalf_of, model)
    SELECT gen_random_uuid(), 'document', p_document::text, 'addresses', 'item', t, 'mention', p_actor,
           p_on_behalf_of, p_model
    FROM unnest(v_targets) AS t
    ON CONFLICT (from_kind, from_id, kind, to_kind, to_id) DO NOTHING;
    GET DIAGNOSTICS v_added = ROW_COUNT;
    RETURN v_added + v_removed;
END;
$$;

-- Links the items of the project linked to p_repository that the pushed revisions name: the triples
-- (p_refs[i], p_keys[i], p_ns[i]) are a revision signature or a merge request id and an item key it
-- names; a key of another project names nothing. Each new edge is an implemented-by link to the
-- p_to_kind object p_refs[i] (source p_source, 'commit' or 'review', source_ref p_refs[i]) and one
-- link_history row with reason p_source; an edge already there is left as it is, with no version bump.
-- p_by is the pusher, author or actor: a user uuid as text, else created_by is NULL, as it is for a
-- purged user. Answers the edges it added.
DROP FUNCTION IF EXISTS tracker.add_commit_links(text, text[], text[], bigint[], text);
CREATE OR REPLACE FUNCTION tracker.add_ref_links(p_repository text, p_to_kind text, p_source text, p_refs text[],
                                                 p_keys text[], p_ns bigint[], p_by text)
RETURNS integer
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
    v_actor uuid;
    v_project uuid;
    v_key text;
    v_item uuid;
    v_refs text[];
    v_ref text;
    v_status text;
    v_added integer := 0;
BEGIN
    IF p_source NOT IN ('commit', 'review') THEN
        RAISE EXCEPTION 'tracker: add_ref_links source %', p_source;
    END IF;
    IF coalesce(cardinality(p_refs), 0) = 0 THEN
        RETURN 0;
    END IF;
    IF p_by ~* '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$' THEN
        v_actor := p_by::uuid;
        IF tracker.lock_users(ARRAY[v_actor]) IS NOT NULL THEN
            v_actor := NULL;
        END IF;
    END IF;
    SELECT p.id, p.key INTO v_project, v_key FROM tracker.projects p WHERE p.repository = p_repository FOR KEY SHARE;
    IF NOT FOUND THEN
        RETURN 0;
    END IF;
    FOR v_item, v_refs IN
        SELECT i.id, array_agg(DISTINCT m.ref ORDER BY m.ref)
        FROM unnest(p_refs, p_keys, p_ns) AS m(ref, key, n)
        JOIN tracker.items i ON i.project_id = v_project AND i.n = m.n
        WHERE m.key = v_key
        GROUP BY i.id
        ORDER BY i.id
    LOOP
        SELECT l.out_status INTO v_status FROM tracker.lock_item_write(v_item, v_project, ARRAY[]::uuid[]) l;
        CONTINUE WHEN v_status IS NOT NULL;
        FOREACH v_ref IN ARRAY v_refs LOOP
            INSERT INTO tracker.links (id, from_kind, from_id, kind, to_kind, to_id, source, source_ref, created_by)
            VALUES (gen_random_uuid(), 'item', v_item::text, 'implemented-by', p_to_kind, v_ref, p_source, v_ref,
                    v_actor)
            ON CONFLICT (from_kind, from_id, kind, to_kind, to_id) DO NOTHING;
            IF FOUND THEN
                PERFORM tracker.link_history(v_item, v_actor, NULL, '', p_source,
                    jsonb_build_object('links', jsonb_build_array(NULL::jsonb,
                        jsonb_build_array(tracker.link_entry('implemented-by', p_to_kind, v_ref, p_source, v_ref)))));
                v_added := v_added + 1;
            END IF;
        END LOOP;
    END LOOP;
    RETURN v_added;
END;
$$;

-- Bumps the item's version and writes its history row; answers the new version and its time.
CREATE OR REPLACE FUNCTION tracker.link_history(p_item uuid, p_actor uuid, p_on_behalf_of uuid, p_model text,
                                                p_reason text, p_changes jsonb)
RETURNS TABLE(out_version bigint, out_at timestamptz)
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
    v_version bigint;
    v_at timestamptz;
BEGIN
    UPDATE tracker.items SET version = version + 1, updated_at = now() WHERE id = p_item
    RETURNING version, updated_at INTO v_version, v_at;
    INSERT INTO tracker.item_history (item_id, version, actor, on_behalf_of, model, at, reason, changes)
    VALUES (p_item, v_version, p_actor, p_on_behalf_of, p_model, v_at, p_reason, p_changes);
    RETURN QUERY SELECT v_version, v_at;
END;
$$;

-- Locks the users, the project row and the item row of a write on p_item, in that order; answers
-- 'purged' with the user, 'gone', or NULL when the write may go on. p_numbers: the write numbers a
-- row of the project (a decision), so the project row is held FOR NO KEY UPDATE, as create_item
-- holds it, and the project's numbered writes commit in number order; else FOR KEY SHARE.
CREATE OR REPLACE FUNCTION tracker.lock_item_write(p_item uuid, p_project uuid, p_users uuid[], p_numbers boolean)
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
    IF p_numbers THEN
        PERFORM 1 FROM tracker.projects WHERE id = p_project FOR NO KEY UPDATE;
    ELSE
        PERFORM 1 FROM tracker.projects WHERE id = p_project FOR KEY SHARE;
    END IF;
    PERFORM 1 FROM tracker.items WHERE id = p_item AND project_id = p_project FOR UPDATE;
    IF NOT FOUND THEN
        RETURN QUERY SELECT 'gone'::text, NULL::text;
        RETURN;
    END IF;
    RETURN QUERY SELECT NULL::text, NULL::text;
END;
$$;

CREATE OR REPLACE FUNCTION tracker.lock_item_write(p_item uuid, p_project uuid, p_users uuid[])
RETURNS TABLE(out_status text, out_detail text)
LANGUAGE sql VOLATILE AS $$
    SELECT * FROM tracker.lock_item_write(p_item, p_project, p_users, false);
$$;

CREATE OR REPLACE FUNCTION tracker.add_comment(
    p_item uuid, p_project uuid, p_body text, p_actor uuid, p_on_behalf_of uuid, p_model text, p_keys text[],
    p_ns bigint[], p_all boolean, p_readable uuid[])
RETURNS TABLE(out_status text, out_detail text, out_id text, out_at text)
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
    v_status text;
    v_detail text;
    v_id uuid := gen_random_uuid();
    v_at timestamptz;
    v_links jsonb;
BEGIN
    SELECT l.out_status, l.out_detail INTO v_status, v_detail
    FROM tracker.lock_item_write(p_item, p_project, ARRAY[p_actor, p_on_behalf_of]) l;
    IF v_status IS NOT NULL THEN
        RETURN QUERY SELECT v_status, v_detail, NULL::text, NULL::text;
        RETURN;
    END IF;
    INSERT INTO tracker.comments (id, item_id, author, on_behalf_of, model, body)
    VALUES (v_id, p_item, p_actor, p_on_behalf_of, p_model, p_body) RETURNING created_at INTO v_at;
    v_links := tracker.add_mentions(p_item, p_keys, p_ns, p_all, p_readable, v_id::text, p_actor, p_on_behalf_of, p_model);
    IF v_links IS NOT NULL THEN
        PERFORM tracker.link_history(p_item, p_actor, p_on_behalf_of, p_model, 'mention',
                                     jsonb_build_object('links', jsonb_build_array(NULL::jsonb, v_links)));
    END IF;
    RETURN QUERY SELECT 'ok'::text, NULL::text, v_id::text, tracker.utc_text(v_at);
END;
$$;

-- p_to_project: the project of an item p_to, else NULL.
CREATE OR REPLACE FUNCTION tracker.add_link(
    p_item uuid, p_project uuid, p_kind text, p_to_kind text, p_to text, p_to_project uuid, p_actor uuid,
    p_on_behalf_of uuid, p_model text)
RETURNS TABLE(out_status text, out_detail text, out_at text)
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
    v_status text;
    v_detail text;
    v_at timestamptz;
BEGIN
    SELECT l.out_status, l.out_detail INTO v_status, v_detail
    FROM tracker.lock_item_write(p_item, p_project, ARRAY[p_actor, p_on_behalf_of]) l;
    IF v_status IS NOT NULL THEN
        RETURN QUERY SELECT v_status, v_detail, NULL::text;
        RETURN;
    END IF;
    IF p_to_project IS NOT NULL THEN
        PERFORM 1 FROM tracker.projects WHERE id = p_to_project FOR KEY SHARE;
        PERFORM 1 FROM tracker.items WHERE id = p_to::uuid AND project_id = p_to_project;
        IF NOT FOUND THEN
            RETURN QUERY SELECT 'gone-to'::text, NULL::text, NULL::text;
            RETURN;
        END IF;
    END IF;
    INSERT INTO tracker.links (id, from_kind, from_id, kind, to_kind, to_id, source, created_by, on_behalf_of, model)
    VALUES (gen_random_uuid(), 'item', p_item::text, p_kind, p_to_kind, p_to, 'manual', p_actor, p_on_behalf_of, p_model)
    ON CONFLICT (from_kind, from_id, kind, to_kind, to_id) DO NOTHING;
    IF NOT FOUND THEN
        RETURN QUERY SELECT 'exists'::text, NULL::text, NULL::text;
        RETURN;
    END IF;
    SELECT h.out_at INTO v_at FROM tracker.link_history(p_item, p_actor, p_on_behalf_of, p_model, 'link',
        jsonb_build_object('links', jsonb_build_array(NULL::jsonb,
            jsonb_build_array(tracker.link_entry(p_kind, p_to_kind, p_to, 'manual', NULL))))) h;
    RETURN QUERY SELECT 'ok'::text, NULL::text, tracker.utc_text(v_at);
END;
$$;

CREATE OR REPLACE FUNCTION tracker.remove_link(
    p_item uuid, p_project uuid, p_kind text, p_to_kind text, p_to text, p_actor uuid, p_on_behalf_of uuid,
    p_model text)
RETURNS TABLE(out_status text, out_detail text)
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
    v_status text;
    v_detail text;
    v_source text;
    v_ref text;
BEGIN
    SELECT l.out_status, l.out_detail INTO v_status, v_detail
    FROM tracker.lock_item_write(p_item, p_project, ARRAY[p_actor, p_on_behalf_of]) l;
    IF v_status IS NOT NULL THEN
        RETURN QUERY SELECT v_status, v_detail;
        RETURN;
    END IF;
    DELETE FROM tracker.links
    WHERE from_kind = 'item' AND from_id = p_item::text AND kind = p_kind AND to_kind = p_to_kind AND to_id = p_to
    RETURNING source, source_ref INTO v_source, v_ref;
    IF NOT FOUND THEN
        RETURN QUERY SELECT 'no-link'::text, NULL::text;
        RETURN;
    END IF;
    PERFORM tracker.link_history(p_item, p_actor, p_on_behalf_of, p_model, 'unlink',
        jsonb_build_object('links', jsonb_build_array(
            jsonb_build_array(tracker.link_entry(p_kind, p_to_kind, p_to, v_source, v_ref)), NULL::jsonb)));
    RETURN QUERY SELECT 'ok'::text, NULL::text;
END;
$$;
"#;

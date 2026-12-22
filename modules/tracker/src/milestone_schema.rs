//! The milestones and duplicate pairs of F2. `tracker.milestones` holds a project's milestones, a title unique per
//! project case-insensitively (`milestones_project_title_idx`), with `version` bumped by every edit and one
//! `tracker.milestone_history` row per change (`{"field": [old, new]}`, as an item's history). An item is on a
//! milestone through a `milestone` link in `tracker.links` (`link_schema.rs`), not a column. `tracker.duplicate_pairs`
//! holds the pairs the duplicate scan found, the ordered pair unique per project, and `tracker.dedupe_runs` the last scan
//! of each project. A NULL `created_by`, `actor` or `resolved_by` is a purged user. A project delete takes its
//! milestones, their history, its pairs and its run by `ON DELETE CASCADE`, a pair also with either of its items;
//! `tracker.delete_project` deletes the milestone links with the item ends. The CHECKs repeat `trackerapi`'s caps.

pub(crate) const MILESTONE_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS tracker.milestones (
    id          uuid        CONSTRAINT milestones_pkey PRIMARY KEY,
    project_id  uuid        NOT NULL REFERENCES tracker.projects (id) ON DELETE CASCADE,
    title       text        NOT NULL CONSTRAINT milestones_title_check CHECK (octet_length(title) BETWEEN 1 AND 255),
    description text        NOT NULL DEFAULT ''
                            CONSTRAINT milestones_description_check CHECK (octet_length(description) <= 4096),
    due_date    date,
    state       text        NOT NULL DEFAULT 'open' CONSTRAINT milestones_state_check CHECK (state IN ('open', 'closed')),
    version     bigint      NOT NULL DEFAULT 1,
    created_by  uuid,
    created_at  timestamptz NOT NULL DEFAULT now(),
    updated_at  timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS tracker.milestone_history (
    milestone_id uuid        NOT NULL REFERENCES tracker.milestones (id) ON DELETE CASCADE,
    version      bigint      NOT NULL,
    actor        uuid,
    on_behalf_of uuid,
    on_behalf_of_deleted boolean NOT NULL DEFAULT false,
    model        text        NOT NULL DEFAULT '' CONSTRAINT milestone_history_model_check CHECK (octet_length(model) <= 64),
    at           timestamptz NOT NULL DEFAULT now(),
    reason       text        NOT NULL,
    changes      jsonb       NOT NULL CONSTRAINT milestone_history_changes_check CHECK (jsonb_typeof(changes) = 'object'),
    CONSTRAINT milestone_history_pkey PRIMARY KEY (milestone_id, version)
);

-- lower_item is the lower id of the two (duplicate_pairs_order_check), so a pair has one row; trackerapi's
-- DuplicatePair names its lower and higher item by key number, decided when read.
CREATE TABLE IF NOT EXISTS tracker.duplicate_pairs (
    id          uuid        CONSTRAINT duplicate_pairs_pkey PRIMARY KEY,
    project_id  uuid        NOT NULL REFERENCES tracker.projects (id) ON DELETE CASCADE,
    lower_item  uuid        NOT NULL REFERENCES tracker.items (id) ON DELETE CASCADE,
    higher_item uuid        NOT NULL REFERENCES tracker.items (id) ON DELETE CASCADE,
    similarity  real        NOT NULL CONSTRAINT duplicate_pairs_similarity_check CHECK (similarity BETWEEN 0 AND 1),
    state       text        NOT NULL DEFAULT 'pending'
                            CONSTRAINT duplicate_pairs_state_check CHECK (state IN ('pending', 'dismissed', 'later', 'merged')),
    resolved_by uuid,
    on_behalf_of uuid,
    on_behalf_of_deleted boolean NOT NULL DEFAULT false,
    model       text,
    resolved_at timestamptz,
    found_at    timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT duplicate_pairs_distinct_check CHECK (lower_item <> higher_item),
    CONSTRAINT duplicate_pairs_order_check CHECK (lower_item < higher_item),
    CONSTRAINT duplicate_pairs_pair_key UNIQUE (project_id, lower_item, higher_item)
);

CREATE TABLE IF NOT EXISTS tracker.dedupe_runs (
    project_id uuid        CONSTRAINT dedupe_runs_pkey PRIMARY KEY REFERENCES tracker.projects (id) ON DELETE CASCADE,
    scanned_at timestamptz NOT NULL
);"#;

/// An item's milestone: `tracker.item_milestone` reads it beside the item's `tracker.item_columns`,
/// `tracker.link_milestone` writes its link for `tracker.create_item` and `tracker.set_item_milestone`, and the latter
/// moves or clears it. A history row of an item's milestone change names each side as
/// `tracker.milestone_ref` reads it, so the title still reads once the milestone is deleted.
pub(crate) const MILESTONE_ITEM_DDL: &str = r#"
-- VOLATILE, so a write's answer that joins it reads the links as of after the write's locks, not as of the
-- statement's start (https://www.postgresql.org/docs/current/xfunc-volatility.html).
CREATE OR REPLACE FUNCTION tracker.item_milestone(p_item uuid)
RETURNS TABLE(out_milestone text, out_milestone_title text)
LANGUAGE sql VOLATILE AS $$
    SELECT m.id::text, m.title
    FROM tracker.links l
    JOIN tracker.milestones m ON m.id = CASE WHEN l.to_kind = 'milestone' THEN l.to_id::uuid END
    WHERE l.from_kind = 'item' AND l.from_id = p_item::text AND l.kind = 'milestone' AND l.to_kind = 'milestone'
$$;

-- {"id", "title"} of the milestone p_id, NULL for none.
CREATE OR REPLACE FUNCTION tracker.milestone_ref(p_id uuid)
RETURNS jsonb
LANGUAGE sql STABLE AS $$
    SELECT jsonb_build_object('id', m.id::text, 'title', m.title) FROM tracker.milestones m WHERE m.id = p_id
$$;

-- Writes the link of p_item, which is on no milestone, to p_milestone and answers its tracker.milestone_ref. The caller
-- holds the milestone's row at least FOR SHARE and has checked its project and state.
CREATE OR REPLACE FUNCTION tracker.link_milestone(
    p_item uuid, p_milestone uuid, p_source text, p_actor uuid, p_on_behalf_of uuid, p_model text)
RETURNS jsonb
LANGUAGE plpgsql VOLATILE AS $$
BEGIN
    INSERT INTO tracker.links (id, from_kind, from_id, kind, to_kind, to_id, source, created_by, on_behalf_of, model)
    VALUES (gen_random_uuid(), 'item', p_item::text, 'milestone', 'milestone', p_milestone::text, p_source, p_actor,
            p_on_behalf_of, p_model);
    RETURN tracker.milestone_ref(p_milestone);
END;
$$;

-- Puts p_item on p_milestone, NULL taking it off its milestone, in the D12 lock order: the users, the project row
-- FOR KEY SHARE, the item's milestone and p_milestone FOR SHARE in id order, then the item. 'gone' when the
-- project lacks the item, 'gone-milestone' when it lacks p_milestone, 'stale' with the item's version (also when
-- its milestone moved between the read and the item lock), 'closed-milestone', or 'unchanged'.
CREATE OR REPLACE FUNCTION tracker.set_item_milestone(
    p_item uuid, p_project uuid, p_expected bigint, p_milestone uuid, p_actor uuid, p_on_behalf_of uuid, p_model text)
RETURNS TABLE(out_status text, out_detail text, out_id text, out_title text, out_body text, out_type text,
              out_priority text, out_flags text[], out_area text, out_state text, out_owner text, out_delegate text,
              out_created_by text, out_on_behalf_of text, out_on_behalf_of_deleted boolean, out_model text,
              out_version bigint, out_created_at text, out_updated_at text, out_decision_subject text,
              out_claimed_by text, out_claimed_for text, out_claim_model text, out_claim_expires_at text,
              out_milestone text, out_milestone_title text)
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
    v_user uuid;
    v_old uuid;
    v_now uuid;
    v_version bigint;
    v_state text;
    v_ref jsonb;
BEGIN
    v_user := tracker.lock_users(ARRAY[p_actor, p_on_behalf_of]);
    IF v_user IS NOT NULL THEN
        out_status := 'purged'; out_detail := v_user::text; RETURN NEXT; RETURN;
    END IF;
    PERFORM 1 FROM tracker.projects WHERE id = p_project FOR KEY SHARE;
    SELECT l.to_id::uuid INTO v_old FROM tracker.links l
    WHERE l.from_kind = 'item' AND l.from_id = p_item::text AND l.kind = 'milestone' AND l.to_kind = 'milestone';
    -- tracker.delete_milestone lists a milestone's items under its FOR UPDATE, so the share lock on the item's
    -- milestone keeps that list true.
    PERFORM 1 FROM tracker.milestones WHERE id IN (v_old, p_milestone) ORDER BY id FOR SHARE;
    SELECT version INTO v_version FROM tracker.items WHERE id = p_item AND project_id = p_project FOR UPDATE;
    IF NOT FOUND THEN
        out_status := 'gone'; RETURN NEXT; RETURN;
    END IF;
    IF p_milestone IS NOT NULL THEN
        SELECT state INTO v_state FROM tracker.milestones WHERE id = p_milestone AND project_id = p_project;
        IF NOT FOUND THEN
            out_status := 'gone-milestone'; RETURN NEXT; RETURN;
        END IF;
    END IF;
    SELECT l.to_id::uuid INTO v_now FROM tracker.links l
    WHERE l.from_kind = 'item' AND l.from_id = p_item::text AND l.kind = 'milestone' AND l.to_kind = 'milestone';
    IF v_version <> p_expected OR v_now IS DISTINCT FROM v_old THEN
        out_status := 'stale'; out_detail := v_version::text; RETURN NEXT; RETURN;
    END IF;
    IF v_state = 'closed' THEN
        out_status := 'closed-milestone'; RETURN NEXT; RETURN;
    END IF;
    IF v_old IS NOT DISTINCT FROM p_milestone THEN
        out_status := 'unchanged'; RETURN NEXT; RETURN;
    END IF;
    DELETE FROM tracker.links
    WHERE from_kind = 'item' AND from_id = p_item::text AND kind = 'milestone' AND to_kind = 'milestone';
    IF p_milestone IS NOT NULL THEN
        v_ref := tracker.link_milestone(p_item, p_milestone, 'manual', p_actor, p_on_behalf_of, p_model);
    END IF;
    PERFORM tracker.link_history(p_item, p_actor, p_on_behalf_of, p_model, 'set-milestone',
        jsonb_build_object('milestone', jsonb_build_array(tracker.milestone_ref(v_old), v_ref)));
    RETURN QUERY SELECT 'ok'::text, NULL::text, c.*, m.* FROM tracker.item_columns(p_item) c
                 LEFT JOIN LATERAL tracker.item_milestone(p_item) m ON true;
END;
$$;"#;

/// The milestone writes, each one transaction in the D12 lock order with the roadmaps' D6 (tracker-roadmaps plan): the
/// users (`tracker.lock_users`), the project row, the roadmap a create or edit puts the milestone on `FOR SHARE`, the
/// milestone row `FOR UPDATE`, then the items and links a delete touches by id. Each answers a status, a detail and,
/// for `ok`, the milestone as `tracker.milestone_columns` reads it after the change, its roadmap by id and name.
pub(crate) const MILESTONE_WRITE_DDL: &str = r#"
-- CREATE OR REPLACE refuses a changed result and a new argument makes an overload, so the signatures before the
-- milestone's roadmap go first; those that kept their arguments go only while their result lacks out_roadmap.
DROP FUNCTION IF EXISTS tracker.lock_milestone_write(uuid, uuid, uuid[]);
DROP FUNCTION IF EXISTS tracker.create_milestone(uuid, text, text, date, uuid, uuid, text, integer);
DROP FUNCTION IF EXISTS tracker.edit_milestone(uuid, uuid, bigint, text, text, date, text[], uuid, uuid, text);
DO $$
DECLARE
    v_fn regprocedure;
BEGIN
    FOR v_fn IN
        SELECT p.oid::regprocedure FROM pg_proc p
        WHERE p.pronamespace = 'tracker'::regnamespace
          AND p.proname IN ('milestone_columns', 'set_milestone_state', 'milestone_rows')
          AND NOT ('out_roadmap' = ANY(coalesce(p.proargnames, '{}')))
    LOOP
        EXECUTE format('DROP FUNCTION %s', v_fn);
    END LOOP;
END;
$$;

CREATE OR REPLACE FUNCTION tracker.milestone_columns(p_id uuid)
RETURNS TABLE(out_id text, out_project text, out_title text, out_description text, out_due_date text, out_state text,
              out_version bigint, out_created_by text, out_created_at text, out_updated_at text, out_roadmap text,
              out_roadmap_name text)
LANGUAGE sql STABLE AS $$
    SELECT m.id::text, m.project_id::text, m.title, m.description, coalesce(to_char(m.due_date, 'YYYY-MM-DD'), ''),
           m.state, m.version, m.created_by::text, tracker.utc_text(m.created_at), tracker.utc_text(m.updated_at),
           r.id::text, r.name
    FROM tracker.milestones m LEFT JOIN tracker.roadmaps r ON r.id = m.roadmap_id WHERE m.id = p_id
$$;

-- {"field": [old, new]} for each field that differs, the roadmap by id; a NULL p_old is a new milestone.
CREATE OR REPLACE FUNCTION tracker.milestone_changes(p_old tracker.milestones, p_new tracker.milestones)
RETURNS jsonb
LANGUAGE sql IMMUTABLE AS $$
    SELECT coalesce(jsonb_object_agg(c.field, jsonb_build_array(c.old, c.new)), '{}')
    FROM (VALUES
        ('title', to_jsonb(p_old.title), to_jsonb(p_new.title)),
        ('description', to_jsonb(p_old.description), to_jsonb(p_new.description)),
        ('due_date', to_jsonb(to_char(p_old.due_date, 'YYYY-MM-DD')), to_jsonb(to_char(p_new.due_date, 'YYYY-MM-DD'))),
        ('state', to_jsonb(p_old.state), to_jsonb(p_new.state)),
        ('roadmap', to_jsonb(p_old.roadmap_id), to_jsonb(p_new.roadmap_id))
    ) AS c(field, old, new)
    WHERE c.old IS DISTINCT FROM c.new
$$;

-- Locks the users, the project row FOR KEY SHARE, the project's roadmap p_roadmap FOR SHARE (none for NULL) and the
-- milestone row FOR UPDATE; answers 'purged' with the user, 'gone' when the project lacks the milestone, or NULL when
-- the write may go on.
CREATE OR REPLACE FUNCTION tracker.lock_milestone_write(p_project uuid, p_milestone uuid, p_roadmap uuid, p_users uuid[])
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
    PERFORM 1 FROM tracker.roadmaps WHERE id = p_roadmap AND project_id = p_project FOR SHARE;
    PERFORM 1 FROM tracker.milestones WHERE id = p_milestone AND project_id = p_project FOR UPDATE;
    IF NOT FOUND THEN
        RETURN QUERY SELECT 'gone'::text, NULL::text;
        RETURN;
    END IF;
    RETURN QUERY SELECT NULL::text, NULL::text;
END;
$$;

-- 'gone-roadmap' when the project lacks p_roadmap, 'archived-roadmap' when it is archived, 'cap' when the project
-- already holds p_cap milestones. A title the project holds is the unique violation of milestones_project_title_idx.
CREATE OR REPLACE FUNCTION tracker.create_milestone(
    p_project uuid, p_title text, p_description text, p_due date, p_roadmap uuid, p_actor uuid, p_on_behalf_of uuid,
    p_model text, p_cap integer)
RETURNS TABLE(out_status text, out_detail text, out_id text, out_project text, out_title text, out_description text,
              out_due_date text, out_state text, out_version bigint, out_created_by text, out_created_at text,
              out_updated_at text, out_roadmap text, out_roadmap_name text)
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
    v_user uuid;
    v_new tracker.milestones;
    v_changes jsonb;
    v_roadmap_state text;
BEGIN
    v_user := tracker.lock_users(ARRAY[p_actor, p_on_behalf_of]);
    IF v_user IS NOT NULL THEN
        out_status := 'purged'; out_detail := v_user::text; RETURN NEXT; RETURN;
    END IF;
    -- FOR NO KEY UPDATE queues the project's creates, so the count holds until this one commits; item writes take
    -- FOR KEY SHARE and do not wait for it.
    PERFORM 1 FROM tracker.projects WHERE id = p_project AND granted FOR NO KEY UPDATE;
    IF NOT FOUND THEN
        out_status := 'gone'; RETURN NEXT; RETURN;
    END IF;
    IF p_roadmap IS NOT NULL THEN
        SELECT state INTO v_roadmap_state FROM tracker.roadmaps WHERE id = p_roadmap AND project_id = p_project FOR SHARE;
        IF NOT FOUND THEN
            out_status := 'gone-roadmap'; RETURN NEXT; RETURN;
        END IF;
        IF v_roadmap_state = 'archived' THEN
            out_status := 'archived-roadmap'; RETURN NEXT; RETURN;
        END IF;
    END IF;
    IF (SELECT count(*) FROM tracker.milestones WHERE project_id = p_project) >= p_cap THEN
        out_status := 'cap'; RETURN NEXT; RETURN;
    END IF;
    INSERT INTO tracker.milestones (id, project_id, title, description, due_date, roadmap_id, created_by)
    VALUES (gen_random_uuid(), p_project, p_title, p_description, p_due, p_roadmap, p_actor)
    RETURNING * INTO v_new;
    v_changes := tracker.milestone_changes(NULL, v_new);
    IF v_new.description = '' THEN
        v_changes := v_changes - 'description';
    END IF;
    IF v_changes ? 'roadmap' THEN
        v_changes := jsonb_set(v_changes, '{roadmap}', jsonb_build_array(NULL::jsonb, tracker.roadmap_ref(p_roadmap)));
    END IF;
    INSERT INTO tracker.milestone_history (milestone_id, version, actor, on_behalf_of, model, at, reason, changes)
    VALUES (v_new.id, v_new.version, p_actor, p_on_behalf_of, p_model, v_new.created_at, 'create', v_changes);
    RETURN QUERY SELECT 'ok'::text, NULL::text, c.* FROM tracker.milestone_columns(v_new.id) c;
END;
$$;

-- NULL is a field not given; p_clear names the fields to clear. Moving to p_roadmap answers 'gone-roadmap' and
-- 'archived-roadmap' as a create does; the roadmap the milestone is on is kept with no state check (D2).
CREATE OR REPLACE FUNCTION tracker.edit_milestone(
    p_project uuid, p_milestone uuid, p_expected bigint, p_title text, p_description text, p_due date, p_roadmap uuid,
    p_clear text[], p_actor uuid, p_on_behalf_of uuid, p_model text)
RETURNS TABLE(out_status text, out_detail text, out_id text, out_project text, out_title text, out_description text,
              out_due_date text, out_state text, out_version bigint, out_created_by text, out_created_at text,
              out_updated_at text, out_roadmap text, out_roadmap_name text)
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
    v_status text;
    v_detail text;
    v_old tracker.milestones;
    v_new tracker.milestones;
    v_changes jsonb;
    v_roadmap_state text;
BEGIN
    SELECT l.out_status, l.out_detail INTO v_status, v_detail
    FROM tracker.lock_milestone_write(p_project, p_milestone, p_roadmap, ARRAY[p_actor, p_on_behalf_of]) l;
    IF v_status IS NOT NULL THEN
        out_status := v_status; out_detail := v_detail; RETURN NEXT; RETURN;
    END IF;
    SELECT * INTO v_old FROM tracker.milestones WHERE id = p_milestone;
    IF v_old.version <> p_expected THEN
        out_status := 'stale'; out_detail := v_old.version::text; RETURN NEXT; RETURN;
    END IF;
    v_new := v_old;
    v_new.title := coalesce(p_title, v_old.title);
    v_new.description := CASE WHEN 'description' = ANY(p_clear) THEN '' ELSE coalesce(p_description, v_old.description) END;
    v_new.due_date := CASE WHEN 'due_date' = ANY(p_clear) THEN NULL ELSE coalesce(p_due, v_old.due_date) END;
    IF p_roadmap IS NOT NULL AND p_roadmap IS DISTINCT FROM v_old.roadmap_id THEN
        SELECT state INTO v_roadmap_state FROM tracker.roadmaps WHERE id = p_roadmap AND project_id = p_project;
        IF NOT FOUND THEN
            out_status := 'gone-roadmap'; RETURN NEXT; RETURN;
        END IF;
        IF v_roadmap_state = 'archived' THEN
            out_status := 'archived-roadmap'; RETURN NEXT; RETURN;
        END IF;
    END IF;
    v_new.roadmap_id := CASE WHEN 'roadmap' = ANY(p_clear) THEN NULL ELSE coalesce(p_roadmap, v_old.roadmap_id) END;
    v_changes := tracker.milestone_changes(v_old, v_new);
    IF v_changes = '{}' THEN
        out_status := 'unchanged'; RETURN NEXT; RETURN;
    END IF;
    IF v_changes ? 'roadmap' THEN
        v_changes := jsonb_set(v_changes, '{roadmap}',
            jsonb_build_array(tracker.roadmap_ref(v_old.roadmap_id), tracker.roadmap_ref(v_new.roadmap_id)));
    END IF;
    UPDATE tracker.milestones SET title = v_new.title, description = v_new.description, due_date = v_new.due_date,
        roadmap_id = v_new.roadmap_id, version = version + 1, updated_at = now()
    WHERE id = p_milestone RETURNING * INTO v_new;
    INSERT INTO tracker.milestone_history (milestone_id, version, actor, on_behalf_of, model, at, reason, changes)
    VALUES (p_milestone, v_new.version, p_actor, p_on_behalf_of, p_model, v_new.updated_at, 'edit', v_changes);
    RETURN QUERY SELECT 'ok'::text, NULL::text, c.* FROM tracker.milestone_columns(p_milestone) c;
END;
$$;

-- 'unchanged' when the milestone is already in p_state.
CREATE OR REPLACE FUNCTION tracker.set_milestone_state(
    p_project uuid, p_milestone uuid, p_expected bigint, p_state text, p_actor uuid, p_on_behalf_of uuid, p_model text)
RETURNS TABLE(out_status text, out_detail text, out_id text, out_project text, out_title text, out_description text,
              out_due_date text, out_state text, out_version bigint, out_created_by text, out_created_at text,
              out_updated_at text, out_roadmap text, out_roadmap_name text)
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
    v_status text;
    v_detail text;
    v_old tracker.milestones;
    v_new tracker.milestones;
BEGIN
    SELECT l.out_status, l.out_detail INTO v_status, v_detail
    FROM tracker.lock_milestone_write(p_project, p_milestone, NULL, ARRAY[p_actor, p_on_behalf_of]) l;
    IF v_status IS NOT NULL THEN
        out_status := v_status; out_detail := v_detail; RETURN NEXT; RETURN;
    END IF;
    SELECT * INTO v_old FROM tracker.milestones WHERE id = p_milestone;
    IF v_old.version <> p_expected THEN
        out_status := 'stale'; out_detail := v_old.version::text; RETURN NEXT; RETURN;
    END IF;
    IF v_old.state = p_state THEN
        out_status := 'unchanged'; RETURN NEXT; RETURN;
    END IF;
    UPDATE tracker.milestones SET state = p_state, version = version + 1, updated_at = now()
    WHERE id = p_milestone RETURNING * INTO v_new;
    INSERT INTO tracker.milestone_history (milestone_id, version, actor, on_behalf_of, model, at, reason, changes)
    VALUES (p_milestone, v_new.version, p_actor, p_on_behalf_of, p_model, v_new.updated_at, 'set-state',
            tracker.milestone_changes(v_old, v_new));
    RETURN QUERY SELECT 'ok'::text, NULL::text, c.* FROM tracker.milestone_columns(p_milestone) c;
END;
$$;

-- Deletes the milestone and its milestone links; each item on it gets a version bump and a history row
-- {"milestone": [tracker.milestone_ref of the milestone, null]}. The milestone's history goes by ON DELETE CASCADE.
CREATE OR REPLACE FUNCTION tracker.delete_milestone(
    p_project uuid, p_milestone uuid, p_expected bigint, p_actor uuid, p_on_behalf_of uuid, p_model text)
RETURNS TABLE(out_status text, out_detail text)
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
    v_status text;
    v_detail text;
    v_version bigint;
    v_items uuid[];
    v_item uuid;
    v_changes jsonb;
BEGIN
    SELECT l.out_status, l.out_detail INTO v_status, v_detail
    FROM tracker.lock_milestone_write(p_project, p_milestone, NULL, ARRAY[p_actor, p_on_behalf_of]) l;
    IF v_status IS NOT NULL THEN
        RETURN QUERY SELECT v_status, v_detail;
        RETURN;
    END IF;
    SELECT version INTO v_version FROM tracker.milestones WHERE id = p_milestone;
    IF v_version <> p_expected THEN
        RETURN QUERY SELECT 'stale'::text, v_version::text;
        RETURN;
    END IF;
    -- Every milestone link write holds the milestone FOR SHARE, so no link to it lands after this read.
    SELECT coalesce(array_agg(l.from_id::uuid ORDER BY l.from_id::uuid), '{}') INTO v_items
    FROM tracker.links l
    WHERE l.to_kind = 'milestone' AND l.to_id = p_milestone::text AND l.kind = 'milestone' AND l.from_kind = 'item';
    PERFORM 1 FROM tracker.items WHERE id = ANY(v_items) ORDER BY id FOR UPDATE;
    PERFORM 1 FROM tracker.links
    WHERE to_kind = 'milestone' AND to_id = p_milestone::text AND kind = 'milestone'
    ORDER BY id FOR UPDATE;
    DELETE FROM tracker.links WHERE to_kind = 'milestone' AND to_id = p_milestone::text AND kind = 'milestone';
    v_changes := jsonb_build_object('milestone', jsonb_build_array(tracker.milestone_ref(p_milestone), NULL::jsonb));
    FOREACH v_item IN ARRAY v_items LOOP
        PERFORM tracker.link_history(v_item, p_actor, p_on_behalf_of, p_model, 'milestone-deleted', v_changes);
    END LOOP;
    DELETE FROM tracker.milestones WHERE id = p_milestone;
    RETURN QUERY SELECT 'ok'::text, NULL::text;
END;
$$;"#;

/// The milestone reads: `tracker.milestone_rows` answers the milestones of a project, or one of them, each with its
/// roadmap and the counts over the items on it whose project the caller reads (`tracker.project_readable`).
pub(crate) const MILESTONE_READ_DDL: &str = r#"
-- The milestones of p_project, only p_milestone when it is not NULL, each with the items on it whose project the
-- caller reads: out_done those in 'done', out_total those in any state but 'obsolete' and 'duplicate', out_not_done
-- {state: count} over the rest of out_total, and out_top at most p_top of them as {key, title, state, priority}, by
-- the position of their priority (none last), then by project key and number. Open milestones come first by due
-- date (none last), closed ones after, each by title.
CREATE OR REPLACE FUNCTION tracker.milestone_rows(
    p_project uuid, p_milestone uuid, p_all boolean, p_readable uuid[], p_top integer)
RETURNS TABLE(out_id text, out_project text, out_title text, out_description text, out_due_date text, out_state text,
              out_version bigint, out_created_by text, out_created_at text, out_updated_at text, out_roadmap text,
              out_roadmap_name text, out_done bigint, out_total bigint, out_not_done jsonb, out_top jsonb)
LANGUAGE sql STABLE AS $$
    WITH chosen AS (
        SELECT m.id, m.state, m.due_date, m.title
        FROM tracker.milestones m
        WHERE m.project_id = p_project AND (p_milestone IS NULL OR m.id = p_milestone)
    ), on_it AS (
        SELECT c.id AS milestone_id, p.key AS project_key, i.n, i.title, i.state, coalesce(i.priority, '') AS priority,
               r.position
        FROM chosen c
        JOIN tracker.links l ON l.to_kind = 'milestone' AND l.to_id = c.id::text AND l.kind = 'milestone'
                            AND l.from_kind = 'item'
        JOIN tracker.items i ON i.id = CASE WHEN l.from_kind = 'item' THEN l.from_id::uuid END
        JOIN tracker.projects p ON p.id = i.project_id
        LEFT JOIN tracker.priorities r ON r.name = i.priority
        WHERE tracker.project_readable(p.granted, p.public, p.id, p_all, p_readable)
          AND i.state NOT IN ('obsolete', 'duplicate')
    )
    SELECT col.*,
           (SELECT count(*) FROM on_it o WHERE o.milestone_id = c.id AND o.state = 'done'),
           (SELECT count(*) FROM on_it o WHERE o.milestone_id = c.id),
           (SELECT coalesce(jsonb_object_agg(s.state, s.count), '{}')
            FROM (SELECT o.state, count(*) AS count FROM on_it o
                  WHERE o.milestone_id = c.id AND o.state <> 'done' GROUP BY o.state) s),
           (SELECT coalesce(jsonb_agg(jsonb_build_object('key', t.project_key || '-' || t.n, 'title', t.title,
                                                         'state', t.state, 'priority', t.priority)
                                      ORDER BY t.position NULLS LAST, t.project_key, t.n), '[]')
            FROM (SELECT o.* FROM on_it o WHERE o.milestone_id = c.id AND o.state <> 'done'
                  ORDER BY o.position NULLS LAST, o.project_key, o.n LIMIT p_top) t)
    FROM chosen c
    CROSS JOIN LATERAL tracker.milestone_columns(c.id) col
    ORDER BY c.state = 'closed', c.due_date NULLS LAST, lower(c.title), c.id
$$;"#;

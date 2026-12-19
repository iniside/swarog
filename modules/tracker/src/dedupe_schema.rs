//! The duplicate scan and the pair statements. `tracker.dedupe_scan_next` scans the granted project due longest
//! (never scanned first) in its own transaction: the project row `FOR KEY SHARE`, then the items of its candidate and
//! `later` pairs `ORDER BY id FOR KEY SHARE`, then the pair rows and the `tracker.dedupe_runs` stamp, so the pair rows
//! come after every item lock as in D12 (tracker-f2-milestones). A candidate is two open items whose titles are alike
//! at the create-time threshold; an existing pair of the two, a dismissed one included, is never inserted again.
//! `tracker.duplicate_pairs_page` pages a project's pending pairs of two open items and `tracker.resolve_pair` moves a
//! pending pair to `dismissed` or `later`. `tracker.merge_items` merges one item into another (D2) in the D12 lock order,
//! the pair row after both items and their links.

pub(crate) const DEDUPE_DDL: &str = r#"
-- The project scanned, NULL when no granted project was last scanned p_every or more ago.
CREATE OR REPLACE FUNCTION tracker.dedupe_scan_next(p_every interval, p_threshold real, p_closed text[])
RETURNS uuid
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
    v_project uuid;
    v_lower uuid[];
    v_higher uuid[];
    v_similarity real[];
    v_locked uuid[];
BEGIN
    LOOP
        SELECT p.id INTO v_project
        FROM tracker.projects p LEFT JOIN tracker.dedupe_runs r ON r.project_id = p.id
        WHERE p.granted AND (r.scanned_at IS NULL OR r.scanned_at <= now() - p_every)
        ORDER BY r.scanned_at NULLS FIRST, p.id
        LIMIT 1;
        IF NOT FOUND THEN
            RETURN NULL;
        END IF;
        -- tracker.delete_project holds the row FOR UPDATE before its items, so this waits for it, and a project
        -- deleted meanwhile is gone from the next pick.
        PERFORM 1 FROM tracker.projects WHERE id = v_project FOR KEY SHARE;
        EXIT WHEN FOUND;
    END LOOP;
    -- Local to the scan's transaction, so no database or role setting moves the threshold.
    PERFORM set_config('pg_trgm.similarity_threshold', p_threshold::text, true);
    SELECT coalesce(array_agg(a.id ORDER BY a.id, b.id), '{}'), coalesce(array_agg(b.id ORDER BY a.id, b.id), '{}'),
           coalesce(array_agg(tracker.similarity(a.title, b.title) ORDER BY a.id, b.id), '{}')
        INTO v_lower, v_higher, v_similarity
    FROM tracker.items a
    JOIN tracker.items b ON b.project_id = a.project_id AND a.id < b.id AND a.title OPERATOR(tracker.%) b.title
    WHERE a.project_id = v_project AND a.state <> ALL (p_closed) AND b.state <> ALL (p_closed)
      AND NOT EXISTS (SELECT 1 FROM tracker.duplicate_pairs d
                      WHERE d.project_id = v_project AND d.lower_item = a.id AND d.higher_item = b.id);
    SELECT coalesce(array_agg(l.id ORDER BY l.id), '{}') INTO v_locked
    FROM (SELECT i.id FROM tracker.items i
          WHERE i.id = ANY (v_lower || v_higher)
             OR i.id IN (SELECT unnest(ARRAY[d.lower_item, d.higher_item]) FROM tracker.duplicate_pairs d
                         WHERE d.project_id = v_project AND d.state = 'later')
          ORDER BY i.id FOR KEY SHARE) l;
    -- Only items still open under their locks: one closed or merged while the scan waited gets no pending pair.
    SELECT coalesce(array_agg(i.id), '{}') INTO v_locked
    FROM tracker.items i WHERE i.id = ANY (v_locked) AND i.state <> ALL (p_closed);
    INSERT INTO tracker.duplicate_pairs (id, project_id, lower_item, higher_item, similarity)
    SELECT gen_random_uuid(), v_project, c.l, c.h, c.s
    FROM unnest(v_lower, v_higher, v_similarity) AS c(l, h, s)
    WHERE c.l = ANY (v_locked) AND c.h = ANY (v_locked)
    ON CONFLICT ON CONSTRAINT duplicate_pairs_pair_key DO NOTHING;
    -- A pair put off after the item locks waits for the next scan.
    UPDATE tracker.duplicate_pairs
    SET state = 'pending', resolved_by = NULL, on_behalf_of = NULL, on_behalf_of_deleted = false, model = NULL,
        resolved_at = NULL
    WHERE project_id = v_project AND state = 'later' AND lower_item = ANY (v_locked) AND higher_item = ANY (v_locked);
    INSERT INTO tracker.dedupe_runs (project_id, scanned_at) VALUES (v_project, now())
    ON CONFLICT (project_id) DO UPDATE SET scanned_at = EXCLUDED.scanned_at;
    RETURN v_project;
END;
$$;

-- The pair p_pair, its lower and higher item by key number.
CREATE OR REPLACE FUNCTION tracker.pair_columns(p_pair uuid)
RETURNS TABLE(out_id text, out_project text, out_similarity real, out_state text, out_resolved_by text,
              out_found_at text, out_lower_key text, out_lower_id text, out_lower_title text, out_lower_state text,
              out_lower_version bigint, out_higher_key text, out_higher_id text, out_higher_title text,
              out_higher_state text, out_higher_version bigint)
LANGUAGE sql STABLE AS $$
    SELECT d.id::text, d.project_id::text, d.similarity, d.state, d.resolved_by::text, tracker.utc_text(d.found_at),
           p.key || '-' || lo.n, lo.id::text, lo.title, lo.state, lo.version,
           p.key || '-' || hi.n, hi.id::text, hi.title, hi.state, hi.version
    FROM tracker.duplicate_pairs d
    JOIN tracker.projects p ON p.id = d.project_id
    JOIN tracker.items lo ON lo.id IN (d.lower_item, d.higher_item)
    JOIN tracker.items hi ON hi.id IN (d.lower_item, d.higher_item) AND hi.n > lo.n
    WHERE d.id = p_pair
$$;

-- One row with the project's last and next scan and, when the page has any, one pending pair of two open items,
-- by similarity (highest first), then id, after (p_after_similarity, p_after_id) when p_after_id is not NULL.
CREATE OR REPLACE FUNCTION tracker.duplicate_pairs_page(
    p_project uuid, p_closed text[], p_every interval, p_after_similarity real, p_after_id uuid, p_limit integer)
RETURNS TABLE(out_last_scan text, out_next_scan text, out_id text, out_project text, out_similarity real,
              out_state text, out_resolved_by text, out_found_at text, out_lower_key text, out_lower_id text,
              out_lower_title text, out_lower_state text, out_lower_version bigint, out_higher_key text,
              out_higher_id text, out_higher_title text, out_higher_state text, out_higher_version bigint)
LANGUAGE sql STABLE AS $$
    SELECT tracker.utc_text(r.scanned_at), tracker.utc_text(coalesce(r.scanned_at + p_every, now())), page.*
    FROM (SELECT 1) one
    LEFT JOIN tracker.dedupe_runs r ON r.project_id = p_project
    LEFT JOIN LATERAL (
        SELECT c.*
        FROM tracker.duplicate_pairs d
        JOIN tracker.items a ON a.id = d.lower_item
        JOIN tracker.items b ON b.id = d.higher_item
        CROSS JOIN LATERAL tracker.pair_columns(d.id) c
        WHERE d.project_id = p_project AND d.state = 'pending'
          AND a.state <> ALL (p_closed) AND b.state <> ALL (p_closed)
          AND (p_after_id IS NULL OR d.similarity < p_after_similarity
               OR (d.similarity = p_after_similarity AND d.id > p_after_id))
        ORDER BY d.similarity DESC, d.id
        LIMIT p_limit
    ) page ON true
    ORDER BY page.out_similarity DESC NULLS LAST, page.out_id
$$;

-- Moves the pending pair p_pair of p_project to p_state; 'purged' with the user, 'gone' when the project lacks the
-- pair, 'state' with its state when it is not pending. The pair row is the write's only row lock after the project.
CREATE OR REPLACE FUNCTION tracker.resolve_pair(p_project uuid, p_pair uuid, p_state text, p_actor uuid,
                                                p_on_behalf_of uuid, p_model text)
RETURNS TABLE(out_status text, out_detail text, out_id text, out_project text, out_similarity real, out_state text,
              out_resolved_by text, out_found_at text, out_lower_key text, out_lower_id text, out_lower_title text,
              out_lower_state text, out_lower_version bigint, out_higher_key text, out_higher_id text,
              out_higher_title text, out_higher_state text, out_higher_version bigint)
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
    v_user uuid;
    v_state text;
BEGIN
    v_user := tracker.lock_users(ARRAY[p_actor, p_on_behalf_of]);
    IF v_user IS NOT NULL THEN
        out_status := 'purged'; out_detail := v_user::text; RETURN NEXT; RETURN;
    END IF;
    PERFORM 1 FROM tracker.projects WHERE id = p_project FOR KEY SHARE;
    SELECT state INTO v_state FROM tracker.duplicate_pairs WHERE id = p_pair AND project_id = p_project
    FOR NO KEY UPDATE;
    IF NOT FOUND THEN
        out_status := 'gone'; RETURN NEXT; RETURN;
    END IF;
    IF v_state <> 'pending' THEN
        out_status := 'state'; out_detail := v_state; RETURN NEXT; RETURN;
    END IF;
    UPDATE tracker.duplicate_pairs
    SET state = p_state, resolved_by = p_actor, on_behalf_of = p_on_behalf_of, model = p_model, resolved_at = now()
    WHERE id = p_pair;
    RETURN QUERY SELECT 'ok'::text, NULL::text, c.* FROM tracker.pair_columns(p_pair) c;
END;
$$;

-- The item's milestone, NULL for none.
CREATE OR REPLACE FUNCTION tracker.milestone_of(p_item uuid)
RETURNS uuid
LANGUAGE sql VOLATILE AS $$
    SELECT l.to_id::uuid FROM tracker.links l
    WHERE l.from_kind = 'item' AND l.from_id = p_item::text AND l.kind = 'milestone' AND l.to_kind = 'milestone'
$$;

-- Merges p_from into p_into of p_project (D2), in the D12 lock order: the users, the project row FOR KEY SHARE, the
-- milestone that moves FOR SHARE, both items ORDER BY id FOR UPDATE, the links that move or may collide by id, then
-- the pair row. Answers one row per item, p_from first, with the moved link and comment counts; or one refusal row:
-- 'purged' with the user, 'gone' when the project lacks either item, 'stale-from' or 'stale-into' with the item's
-- version (also when its milestone moved between the read and the item locks), 'closed' with p_from's state,
-- 'step-task', or a refusal of tracker.set_item_state, which moves p_from to duplicate. A refusal undoes every write
-- of the merge. A link from a third item to p_from is re-pointed without a history row of that item, whose row the
-- merge does not lock.
CREATE OR REPLACE FUNCTION tracker.merge_items(
    p_project uuid, p_from uuid, p_into uuid, p_expected_from bigint, p_expected_into bigint, p_closed text[],
    p_may_decide boolean, p_actor uuid, p_on_behalf_of uuid, p_model text)
RETURNS TABLE(out_status text, out_detail text, out_id text, out_title text, out_body text, out_type text,
              out_priority text, out_flags text[], out_area text, out_state text, out_owner text, out_delegate text,
              out_created_by text, out_on_behalf_of text, out_on_behalf_of_deleted boolean, out_model text,
              out_version bigint, out_created_at text, out_updated_at text, out_decision_subject text,
              out_claimed_by text, out_claimed_for text, out_claim_model text, out_claim_expires_at text,
              out_milestone text, out_milestone_title text, out_moved_links bigint, out_moved_comments bigint)
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
    v_user uuid;
    v_from_milestone uuid;
    v_into_milestone uuid;
    v_moving uuid;
    v_locked bigint;
    v_from tracker.items;
    v_into tracker.items;
    v_links uuid[];
    v_link tracker.links;
    v_new_from text;
    v_new_to text;
    v_from_removed jsonb := '[]';
    v_into_removed jsonb := '[]';
    v_into_added jsonb := '[]';
    v_moved_links bigint := 0;
    v_moved_comments bigint;
    v_from_key text;
    v_into_key text;
    v_from_changes jsonb;
    v_into_changes jsonb;
    v_version bigint;
    v_status text;
    v_detail text;
BEGIN
    v_user := tracker.lock_users(ARRAY[p_actor, p_on_behalf_of]);
    IF v_user IS NOT NULL THEN
        out_status := 'purged'; out_detail := v_user::text; RETURN NEXT; RETURN;
    END IF;
    PERFORM 1 FROM tracker.projects WHERE id = p_project FOR KEY SHARE;
    v_from_milestone := tracker.milestone_of(p_from);
    v_into_milestone := tracker.milestone_of(p_into);
    IF v_into_milestone IS NULL THEN
        v_moving := v_from_milestone;
    END IF;
    -- tracker.delete_milestone lists a milestone's items under its FOR UPDATE, so the share lock keeps that list
    -- true once p_into joins it.
    PERFORM 1 FROM tracker.milestones WHERE id = v_moving FOR SHARE;
    -- A closed milestone stays on p_from, as tracker.set_item_milestone gives no item a closed one; the share lock
    -- keeps its state until the merge commits.
    IF EXISTS (SELECT 1 FROM tracker.milestones WHERE id = v_moving AND state = 'closed') THEN
        v_moving := NULL;
    END IF;
    SELECT count(*) INTO v_locked FROM (
        SELECT 1 FROM tracker.items WHERE id IN (p_from, p_into) AND project_id = p_project ORDER BY id FOR UPDATE) l;
    IF v_locked <> 2 THEN
        out_status := 'gone'; RETURN NEXT; RETURN;
    END IF;
    SELECT * INTO v_from FROM tracker.items WHERE id = p_from;
    SELECT * INTO v_into FROM tracker.items WHERE id = p_into;
    IF v_from.version <> p_expected_from OR tracker.milestone_of(p_from) IS DISTINCT FROM v_from_milestone THEN
        out_status := 'stale-from'; out_detail := v_from.version::text; RETURN NEXT; RETURN;
    END IF;
    IF v_into.version <> p_expected_into OR tracker.milestone_of(p_into) IS DISTINCT FROM v_into_milestone THEN
        out_status := 'stale-into'; out_detail := v_into.version::text; RETURN NEXT; RETURN;
    END IF;
    IF v_from.state = ANY (p_closed) THEN
        out_status := 'closed'; out_detail := v_from.state; RETURN NEXT; RETURN;
    END IF;
    IF EXISTS (SELECT 1 FROM tracker.links l
               WHERE l.from_kind = 'item' AND l.from_id = p_from::text AND l.kind = 'part-of') THEN
        out_status := 'step-task'; RETURN NEXT; RETURN;
    END IF;
    -- The user links of either item (a moved one may meet one of p_into's) and p_from's milestone link.
    SELECT coalesce(array_agg(l.id ORDER BY l.id), '{}') INTO v_links FROM (
        SELECT l.id FROM tracker.links l
        WHERE l.from_kind = 'item'
          AND ((l.source = 'manual' AND l.to_kind = 'item'
                AND (l.from_id IN (p_from::text, p_into::text) OR l.to_id IN (p_from::text, p_into::text)))
               OR (l.from_id = p_from::text AND l.kind = 'milestone' AND l.to_kind = 'milestone'))
        ORDER BY l.id FOR UPDATE) l;
    SELECT p.key || '-' || v_from.n, p.key || '-' || v_into.n INTO v_from_key, v_into_key
    FROM tracker.projects p WHERE p.id = p_project;
    BEGIN
        FOR v_link IN SELECT * FROM tracker.links l WHERE l.id = ANY (v_links) AND l.to_kind = 'item' ORDER BY l.id
        LOOP
            v_new_from := CASE WHEN v_link.from_id = p_from::text THEN p_into::text ELSE v_link.from_id END;
            v_new_to := CASE WHEN v_link.to_id = p_from::text THEN p_into::text ELSE v_link.to_id END;
            CONTINUE WHEN v_new_from = v_link.from_id AND v_new_to = v_link.to_id;
            IF v_link.from_id = p_from::text THEN
                v_from_removed := v_from_removed || jsonb_build_array(tracker.link_entry(
                    v_link.kind, v_link.to_kind, v_link.to_id, v_link.source, v_link.source_ref));
            ELSIF v_link.from_id = p_into::text THEN
                v_into_removed := v_into_removed || jsonb_build_array(tracker.link_entry(
                    v_link.kind, v_link.to_kind, v_link.to_id, v_link.source, v_link.source_ref));
            END IF;
            IF v_new_from = v_new_to OR EXISTS (
                SELECT 1 FROM tracker.links o
                WHERE o.from_kind = 'item' AND o.from_id = v_new_from AND o.kind = v_link.kind AND o.to_kind = 'item'
                  AND o.to_id = v_new_to) THEN
                DELETE FROM tracker.links WHERE id = v_link.id;
            ELSE
                -- A third item's write of the same edge that commits after the check above makes the update fail:
                -- that link is then a duplicate as well.
                BEGIN
                    UPDATE tracker.links SET from_id = v_new_from, to_id = v_new_to WHERE id = v_link.id;
                    v_moved_links := v_moved_links + 1;
                    IF v_new_from = p_into::text THEN
                        v_into_added := v_into_added || jsonb_build_array(tracker.link_entry(
                            v_link.kind, 'item', v_new_to, v_link.source, v_link.source_ref));
                    END IF;
                EXCEPTION WHEN unique_violation THEN
                    DELETE FROM tracker.links WHERE id = v_link.id;
                END;
            END IF;
        END LOOP;
        IF v_moving IS NOT NULL THEN
            UPDATE tracker.links SET from_id = p_into::text
            WHERE from_kind = 'item' AND from_id = p_from::text AND kind = 'milestone' AND to_kind = 'milestone';
            v_moved_links := v_moved_links + 1;
        END IF;
        UPDATE tracker.comments SET item_id = p_into WHERE item_id = p_from;
        GET DIAGNOSTICS v_moved_comments = ROW_COUNT;
        INSERT INTO tracker.links (id, from_kind, from_id, kind, to_kind, to_id, source, created_by, on_behalf_of, model)
        VALUES (gen_random_uuid(), 'item', p_from::text, 'duplicates', 'item', p_into::text, 'manual', p_actor,
                p_on_behalf_of, p_model);
        v_from_changes := jsonb_build_object(
            'merged_into', jsonb_build_array(NULL::text, v_into_key),
            'links', jsonb_build_array(
                CASE WHEN v_from_removed <> '[]' THEN v_from_removed END,
                jsonb_build_array(tracker.link_entry('duplicates', 'item', p_into::text, 'manual', NULL))));
        v_into_changes := jsonb_build_object('merged_from', jsonb_build_array(NULL::text, v_from_key));
        IF v_into_removed <> '[]' OR v_into_added <> '[]' THEN
            v_into_changes := v_into_changes || jsonb_build_object('links', jsonb_build_array(
                CASE WHEN v_into_removed <> '[]' THEN v_into_removed END,
                CASE WHEN v_into_added <> '[]' THEN v_into_added END));
        END IF;
        IF v_moving IS NOT NULL THEN
            v_from_changes := v_from_changes || jsonb_build_object('milestone',
                jsonb_build_array(tracker.milestone_ref(v_moving), NULL::jsonb));
            v_into_changes := v_into_changes || jsonb_build_object('milestone',
                jsonb_build_array(NULL::jsonb, tracker.milestone_ref(v_moving)));
        END IF;
        SELECT h.out_version INTO v_version
        FROM tracker.link_history(p_from, p_actor, p_on_behalf_of, p_model, 'merge', v_from_changes) h;
        PERFORM 1 FROM tracker.link_history(p_into, p_actor, p_on_behalf_of, p_model, 'merge', v_into_changes);
        -- The state move of Items::set_state: the duplicate rule, a needs-decision item's refusal and the claim
        -- release are its own.
        SELECT s.out_status, s.out_detail INTO v_status, v_detail
        FROM tracker.set_item_state(p_from, p_project, v_version, 'duplicate', NULL, p_may_decide, p_actor,
                                    p_on_behalf_of, p_model, false, '{}', NULL, NULL, NULL) s;
        IF v_status <> 'ok' THEN
            RAISE EXCEPTION 'tracker: the merge is refused' USING ERRCODE = 'TRM01';
        END IF;
    EXCEPTION WHEN SQLSTATE 'TRM01' THEN
        out_status := v_status; out_detail := v_detail; RETURN NEXT; RETURN;
    END;
    UPDATE tracker.duplicate_pairs
    SET state = 'merged', resolved_by = p_actor, on_behalf_of = p_on_behalf_of, on_behalf_of_deleted = false,
        model = p_model, resolved_at = now()
    WHERE project_id = p_project AND lower_item = least(p_from, p_into) AND higher_item = greatest(p_from, p_into);
    RETURN QUERY SELECT 'ok'::text, NULL::text, c.*, m.*, v_moved_links, v_moved_comments
                 FROM tracker.item_columns(p_from) c LEFT JOIN LATERAL tracker.item_milestone(p_from) m ON true;
    RETURN QUERY SELECT 'ok'::text, NULL::text, c.*, m.*, v_moved_links, v_moved_comments
                 FROM tracker.item_columns(p_into) c LEFT JOIN LATERAL tracker.item_milestone(p_into) m ON true;
END;
$$;"#;

//! The duplicate scan and the pair statements. `tracker.dedupe_scan_next` scans the granted project due longest
//! (never scanned first) in its own transaction: the project row `FOR KEY SHARE`, then the items of its candidate and
//! `later` pairs `ORDER BY id FOR KEY SHARE`, then the pair rows and the `tracker.dedupe_runs` stamp, so the pair rows
//! come after every item lock as in D12 (tracker-f2-milestones). A candidate is two open items whose titles are alike
//! at the create-time threshold; an existing pair of the two, a dismissed one included, is never inserted again.
//! `tracker.duplicate_pairs_page` pages a project's pending pairs of two open items and `tracker.resolve_pair` moves a
//! pending pair to `dismissed` or `later`.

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
$$;"#;

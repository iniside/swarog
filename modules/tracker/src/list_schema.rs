//! The item list (`tracker.list_items`): one statement reading a page of a project's items in the order `p_sort` names,
//! every filter a bound array that is no filter when empty; a `p_not_` array leaves out the items holding one of its
//! values. A `milestone:` filter takes titles, matched case-insensitively against the item's milestone, a `plan:` one the
//! slug of the document the item is a step's task of. A `linked:` filter matches only
//! through an item whose project `tracker.project_readable` lets the caller read. The words match as
//! at the create's duplicate check: a title close by trigram under the threshold set local to the
//! statement's transaction, or every word in the title and body.

pub(crate) const LIST_DDL: &str = r#"
-- A new argument makes an overload, so the signature before the sort, the plan filter and the negations goes first.
DROP FUNCTION IF EXISTS tracker.list_items(uuid, bigint, bigint, boolean, text[], text[], text[], text[], text[],
    uuid[], uuid[], uuid[], uuid[], text[], text[], text[], text[], text[], bigint[], text, real, boolean, uuid[]);

-- The document p_item is a step's task of; no row for none. A removed step's task keeps its part-of link and its
-- document_steps row but has no plan_steps row; a document with no plan_prose row has none for any step. A document of
-- another project is no plan of the item: a slug names a plan only within its project.
CREATE OR REPLACE FUNCTION tracker.item_plan(p_item uuid)
RETURNS TABLE(out_plan text, out_plan_title text)
LANGUAGE sql STABLE AS $$
    SELECT d.slug, d.title
    FROM tracker.links l
    JOIN tracker.documents d ON d.id = CASE WHEN l.to_kind = 'document' THEN l.to_id::uuid END
    JOIN tracker.items i ON i.id = p_item AND i.project_id = d.project_id
    WHERE l.from_kind = 'item' AND l.from_id = p_item::text AND l.kind = 'part-of' AND l.to_kind = 'document'
      AND NOT EXISTS (
          SELECT 1 FROM tracker.document_steps ds
          JOIN tracker.plan_prose pp ON pp.document_id = ds.document_id
          WHERE ds.item_id = p_item AND ds.document_id = d.id
            AND NOT EXISTS (SELECT 1 FROM tracker.plan_steps ps
                            WHERE ps.document_id = ds.document_id AND ps.step_id = ds.step_id))
$$;

-- Whether p_field of tracker::query's presence fields but 'plan' is set on the item; NULL for any other name,
-- which both the has and the no filter treat as a mismatch.
CREATE OR REPLACE FUNCTION tracker.item_has(p_item tracker.items, p_field text) RETURNS boolean
LANGUAGE sql STABLE AS $$
    SELECT CASE p_field
        WHEN 'priority' THEN p_item.priority IS NOT NULL
        WHEN 'flag' THEN cardinality(p_item.flags) > 0
        WHEN 'area' THEN p_item.area_id IS NOT NULL
        WHEN 'owner' THEN p_item.owner IS NOT NULL
        WHEN 'delegate' THEN p_item.delegate IS NOT NULL
        WHEN 'claimed_for' THEN p_item.claimed_for IS NOT NULL
        WHEN 'on_behalf_of' THEN p_item.on_behalf_of IS NOT NULL OR p_item.on_behalf_of_deleted
        WHEN 'model' THEN p_item.model <> ''
        WHEN 'milestone' THEN EXISTS (
            SELECT 1 FROM tracker.links l
            WHERE l.from_kind = 'item' AND l.from_id = p_item.id::text AND l.kind = 'milestone' AND l.to_kind = 'milestone')
    END
$$;

-- A page runs by k.sort_key ascending, then n descending, after (p_after_key, p_after_n). The custom plan folds
-- p_sort and leaves out the joins no filter needs.
CREATE OR REPLACE FUNCTION tracker.list_items(
    p_project uuid, p_sort text, p_after_key bigint, p_after_n bigint, p_limit bigint, p_body boolean,
    p_states text[], p_types text[], p_priorities text[], p_flags text[], p_areas text[],
    p_owners uuid[], p_delegates uuid[], p_claimed_for uuid[], p_on_behalf_of uuid[], p_models text[],
    p_milestones text[], p_plans text[],
    p_not_states text[], p_not_types text[], p_not_priorities text[], p_not_flags text[], p_not_areas text[],
    p_not_owners uuid[], p_not_delegates uuid[], p_not_claimed_for uuid[], p_not_on_behalf_of uuid[],
    p_not_models text[], p_not_milestones text[], p_not_plans text[],
    p_has text[], p_no text[], p_linked_keys text[], p_linked_ns bigint[],
    p_words text, p_threshold real, p_all boolean, p_readable uuid[])
RETURNS TABLE(out_n bigint, out_sort_key bigint, out_id text, out_title text, out_body text, out_type text,
              out_priority text, out_flags text[], out_area text, out_state text, out_owner text, out_delegate text,
              out_created_by text, out_on_behalf_of text, out_on_behalf_of_deleted boolean, out_model text,
              out_version bigint, out_created_at text, out_updated_at text, out_decision_subject text,
              out_claimed_by text, out_claimed_for text, out_claim_model text, out_claim_expires_at text,
              out_milestone text, out_milestone_title text, out_plan text, out_plan_title text)
LANGUAGE plpgsql VOLATILE
SET plan_cache_mode = 'force_custom_plan' AS $$
BEGIN
    IF p_words <> '' THEN
        PERFORM set_config('pg_trgm.similarity_threshold', p_threshold::text, true);
    END IF;
    RETURN QUERY
    WITH page AS (
        SELECT i.id, i.n, k.sort_key
        FROM tracker.items i
             LEFT JOIN tracker.priorities pr ON pr.name = i.priority
             -- 32768 is after every smallint position.
             CROSS JOIN LATERAL (SELECT CASE p_sort
                 WHEN 'updated' THEN -(extract(epoch FROM i.updated_at) * 1000000)::bigint
                 WHEN 'priority' THEN coalesce(pr.position::bigint, 32768)
                 ELSE 0 END) AS k(sort_key)
             LEFT JOIN LATERAL tracker.item_milestone(i.id) m
                 ON cardinality(p_milestones) > 0 OR cardinality(p_not_milestones) > 0
             LEFT JOIN LATERAL tracker.item_plan(i.id) d
                 ON cardinality(p_plans) > 0 OR cardinality(p_not_plans) > 0 OR 'plan' = ANY(p_has || p_no)
        WHERE i.project_id = p_project
          AND (k.sort_key > p_after_key OR (k.sort_key = p_after_key AND i.n < p_after_n))
          AND i.state = ALL(p_states) AND i.type = ALL(p_types) AND i.priority = ALL(p_priorities)
          AND i.flags @> p_flags
          AND i.owner = ALL(p_owners) AND i.delegate = ALL(p_delegates)
          AND i.claimed_for = ALL(p_claimed_for) AND i.on_behalf_of = ALL(p_on_behalf_of)
          AND i.model = ALL(p_models) AND d.out_plan = ALL(p_plans)
          AND NOT EXISTS (
              SELECT 1 FROM unnest(p_milestones) AS v(title)
              WHERE lower(v.title) IS DISTINCT FROM lower(m.out_milestone_title))
          AND NOT EXISTS (
              SELECT 1 FROM unnest(p_areas) AS v(area)
              WHERE NOT EXISTS (SELECT 1 FROM tracker.areas a
                                WHERE a.id = i.area_id AND (a.id::text = v.area OR a.name = v.area)))
          -- IS NOT TRUE keeps an item whose field is NULL.
          AND (i.state = ANY(p_not_states)) IS NOT TRUE AND (i.type = ANY(p_not_types)) IS NOT TRUE
          AND (i.priority = ANY(p_not_priorities)) IS NOT TRUE AND NOT i.flags && p_not_flags
          AND (i.owner = ANY(p_not_owners)) IS NOT TRUE AND (i.delegate = ANY(p_not_delegates)) IS NOT TRUE
          AND (i.claimed_for = ANY(p_not_claimed_for)) IS NOT TRUE
          AND (i.on_behalf_of = ANY(p_not_on_behalf_of)) IS NOT TRUE
          AND (i.model = ANY(p_not_models)) IS NOT TRUE AND (d.out_plan = ANY(p_not_plans)) IS NOT TRUE
          AND NOT EXISTS (
              SELECT 1 FROM unnest(p_not_milestones) AS v(title) WHERE lower(v.title) = lower(m.out_milestone_title))
          AND NOT EXISTS (
              SELECT 1 FROM tracker.areas a
              WHERE a.id = i.area_id AND (a.id::text = ANY(p_not_areas) OR a.name = ANY(p_not_areas)))
          -- The joined plan answers has:plan and no:plan: item_has runs once per item, too slow for item_plan's query.
          AND ('plan' <> ALL(p_has) OR d.out_plan IS NOT NULL) AND ('plan' <> ALL(p_no) OR d.out_plan IS NULL)
          AND NOT EXISTS (SELECT 1 FROM unnest(array_remove(p_has, 'plan')) AS f(field)
                          WHERE tracker.item_has(i, f.field) IS NOT TRUE)
          AND NOT EXISTS (SELECT 1 FROM unnest(array_remove(p_no, 'plan')) AS f(field)
                          WHERE tracker.item_has(i, f.field) IS NOT FALSE)
          AND NOT EXISTS (
              SELECT 1 FROM unnest(p_linked_keys, p_linked_ns) AS k(project_key, n)
              WHERE NOT EXISTS (
                  SELECT 1 FROM tracker.projects fp
                  JOIN tracker.items fi ON fi.project_id = fp.id AND fi.n = k.n
                  JOIN tracker.links l ON l.from_kind = 'item' AND l.to_kind = 'item'
                       AND ((l.from_id = i.id::text AND l.to_id = fi.id::text)
                            OR (l.from_id = fi.id::text AND l.to_id = i.id::text))
                  WHERE fp.key = k.project_key
                    AND tracker.project_readable(fp.granted, fp.public, fp.id, p_all, p_readable)))
          AND (p_words = '' OR i.title OPERATOR(tracker.%) p_words
               OR i.search @@ plainto_tsquery('simple'::regconfig, p_words))
        ORDER BY k.sort_key, i.n DESC
        LIMIT p_limit
    )
    SELECT page.n, page.sort_key, c.out_id, c.out_title, CASE WHEN p_body THEN c.out_body ELSE '' END, c.out_type,
           c.out_priority, c.out_flags, c.out_area, c.out_state, c.out_owner, c.out_delegate, c.out_created_by,
           c.out_on_behalf_of, c.out_on_behalf_of_deleted, c.out_model, c.out_version, c.out_created_at,
           c.out_updated_at, c.out_decision_subject, c.out_claimed_by, c.out_claimed_for, c.out_claim_model,
           c.out_claim_expires_at, m.out_milestone, m.out_milestone_title, d.out_plan, d.out_plan_title
    FROM page CROSS JOIN LATERAL tracker.item_columns(page.id) c
         LEFT JOIN LATERAL tracker.item_milestone(page.id) m ON true
         LEFT JOIN LATERAL tracker.item_plan(page.id) d ON true
    ORDER BY page.sort_key, page.n DESC;
END;
$$;
"#;

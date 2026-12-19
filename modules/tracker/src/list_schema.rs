//! The item list (`tracker.list_items`; a `milestone:` filter takes titles, matched case-insensitively against the item's
//! milestone, which the row answers as `out_milestone` and `out_milestone_title`): one statement reading a page of a project's items newest
//! first, every filter a bound array that is no filter when empty. A `linked:` filter matches only
//! through an item whose project `tracker.project_readable` lets the caller read. The words match as
//! at the create's duplicate check: a title close by trigram under the threshold set local to the
//! statement's transaction, or every word in the title and body.

pub(crate) const LIST_DDL: &str = r#"
-- The list took no milestone filter and answered no milestone before F2's step 5b; the new signature drops the old one.
DROP FUNCTION IF EXISTS tracker.list_items(uuid, bigint, bigint, boolean, text[], text[], text[], text[], text[],
    uuid[], uuid[], uuid[], uuid[], text[], text[], text[], text[], bigint[], text, real, boolean, uuid[]);

-- Whether p_field of tracker::query's presence fields is set on the item; NULL for any other name,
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

CREATE OR REPLACE FUNCTION tracker.list_items(
    p_project uuid, p_before bigint, p_limit bigint, p_body boolean,
    p_states text[], p_types text[], p_priorities text[], p_flags text[], p_areas text[],
    p_owners uuid[], p_delegates uuid[], p_claimed_for uuid[], p_on_behalf_of uuid[], p_models text[], p_milestones text[],
    p_has text[], p_no text[], p_linked_keys text[], p_linked_ns bigint[],
    p_words text, p_threshold real, p_all boolean, p_readable uuid[])
RETURNS TABLE(out_n bigint, out_id text, out_title text, out_body text, out_type text, out_priority text,
              out_flags text[], out_area text, out_state text, out_owner text, out_delegate text,
              out_created_by text, out_on_behalf_of text, out_on_behalf_of_deleted boolean, out_model text,
              out_version bigint, out_created_at text, out_updated_at text, out_decision_subject text,
              out_claimed_by text, out_claimed_for text, out_claim_model text, out_claim_expires_at text,
              out_milestone text, out_milestone_title text)
LANGUAGE plpgsql VOLATILE AS $$
BEGIN
    IF p_words <> '' THEN
        PERFORM set_config('pg_trgm.similarity_threshold', p_threshold::text, true);
    END IF;
    RETURN QUERY
    SELECT i.n, c.out_id, c.out_title, CASE WHEN p_body THEN c.out_body ELSE '' END, c.out_type, c.out_priority,
           c.out_flags, c.out_area, c.out_state, c.out_owner, c.out_delegate, c.out_created_by, c.out_on_behalf_of,
           c.out_on_behalf_of_deleted, c.out_model, c.out_version, c.out_created_at, c.out_updated_at,
           c.out_decision_subject, c.out_claimed_by, c.out_claimed_for, c.out_claim_model, c.out_claim_expires_at,
           m.out_milestone, m.out_milestone_title
    FROM tracker.items i CROSS JOIN LATERAL tracker.item_columns(i.id) c
         LEFT JOIN LATERAL tracker.item_milestone(i.id) m ON true
    WHERE i.project_id = p_project AND i.n < p_before
      AND i.state = ALL(p_states) AND i.type = ALL(p_types) AND i.priority = ALL(p_priorities)
      AND i.flags @> p_flags
      AND i.owner = ALL(p_owners) AND i.delegate = ALL(p_delegates)
      AND i.claimed_for = ALL(p_claimed_for) AND i.on_behalf_of = ALL(p_on_behalf_of)
      AND i.model = ALL(p_models)
      AND NOT EXISTS (
          SELECT 1 FROM unnest(p_milestones) AS v(title) WHERE lower(v.title) IS DISTINCT FROM lower(m.out_milestone_title))
      AND NOT EXISTS (
          SELECT 1 FROM unnest(p_areas) AS v(area)
          WHERE NOT EXISTS (SELECT 1 FROM tracker.areas a
                            WHERE a.id = i.area_id AND (a.id::text = v.area OR a.name = v.area)))
      AND NOT EXISTS (SELECT 1 FROM unnest(p_has) AS f(field) WHERE tracker.item_has(i, f.field) IS NOT TRUE)
      AND NOT EXISTS (SELECT 1 FROM unnest(p_no) AS f(field) WHERE tracker.item_has(i, f.field) IS NOT FALSE)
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
    ORDER BY i.n DESC
    LIMIT p_limit;
END;
$$;
"#;

//! The item writes, each one transaction: lock the users of the write and check their tombstones,
//! lock the project row `FOR KEY SHARE` (so `tracker.delete_project` waits for the write; a
//! `set_state` that records a decision takes `FOR NO KEY UPDATE` instead, since it numbers
//! decisions), lock the item row, check `p_expected` against its version, then change it, bump the version and
//! write one history row with the changed fields. A write answers a status, a detail and, for
//! `ok`, the item as `tracker.item_columns` reads it after the change.

pub(crate) const ITEM_WRITE_DDL: &str = r#"
-- NULL is a field not given; p_clear names the fields to clear. Only the flags a write adds
-- are checked live, so a flag archived while on the item may stay. A changed body links the
-- item keys p_keys/p_ns as mentions (tracker.add_mentions), named in the same history row.
CREATE OR REPLACE FUNCTION tracker.set_item_fields(
    p_item uuid, p_project uuid, p_expected bigint, p_title text, p_body text, p_type text, p_priority text, p_flags text[],
    p_area uuid, p_owner uuid, p_delegate uuid, p_clear text[], p_actor uuid, p_on_behalf_of uuid, p_model text,
    p_keys text[], p_ns bigint[], p_all boolean, p_readable uuid[])
RETURNS TABLE(out_status text, out_detail text, out_id text, out_title text, out_body text, out_type text,
              out_priority text, out_flags text[], out_area text, out_state text, out_owner text, out_delegate text,
              out_created_by text, out_on_behalf_of text, out_on_behalf_of_deleted boolean, out_model text,
              out_version bigint, out_created_at text, out_updated_at text, out_decision_subject text,
              out_claimed_by text, out_claimed_for text, out_claim_model text, out_claim_expires_at text)
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
    v_user uuid;
    v_old tracker.items;
    v_new tracker.items;
    v_changes jsonb;
    v_refusal text;
    v_live text;
    v_at timestamptz;
    v_links jsonb;
BEGIN
    v_user := tracker.lock_users(ARRAY[p_actor, p_on_behalf_of, p_owner, p_delegate]);
    IF v_user IS NOT NULL THEN
        out_status := 'purged'; out_detail := v_user::text; RETURN NEXT; RETURN;
    END IF;
    PERFORM 1 FROM tracker.projects WHERE id = p_project FOR KEY SHARE;
    SELECT * INTO v_old FROM tracker.items i WHERE i.id = p_item AND i.project_id = p_project FOR UPDATE;
    IF NOT FOUND THEN
        out_status := 'gone'; RETURN NEXT; RETURN;
    END IF;
    IF v_old.version <> p_expected THEN
        out_status := 'stale'; out_detail := v_old.version::text; RETURN NEXT; RETURN;
    END IF;

    v_new := v_old;
    v_new.title := coalesce(p_title, v_old.title);
    v_new.body := CASE WHEN 'body' = ANY(p_clear) THEN '' ELSE coalesce(p_body, v_old.body) END;
    v_new.type := coalesce(p_type, v_old.type);
    v_new.priority := CASE WHEN 'priority' = ANY(p_clear) THEN NULL ELSE coalesce(p_priority, v_old.priority) END;
    v_new.flags := CASE WHEN 'flags' = ANY(p_clear) THEN '{}' ELSE coalesce(p_flags, v_old.flags) END;
    v_new.area_id := CASE WHEN 'area' = ANY(p_clear) THEN NULL ELSE coalesce(p_area, v_old.area_id) END;
    v_new.owner := coalesce(p_owner, v_old.owner);
    v_new.delegate := CASE WHEN 'delegate' = ANY(p_clear) THEN NULL ELSE coalesce(p_delegate, v_old.delegate) END;
    v_changes := tracker.item_changes(v_old, v_new);
    IF v_changes = '{}' THEN
        out_status := 'unchanged'; RETURN NEXT; RETURN;
    END IF;
    SELECT c.refusal, c.live INTO v_refusal, v_live FROM tracker.check_vocabulary(
        CASE WHEN v_changes -> 'type' IS NOT NULL THEN v_new.type END,
        CASE WHEN v_changes -> 'priority' IS NOT NULL THEN v_new.priority END,
        CASE WHEN v_changes -> 'flags' IS NOT NULL
             THEN ARRAY(SELECT unnest(v_new.flags) EXCEPT SELECT unnest(v_old.flags)) END,
        v_old.project_id,
        CASE WHEN v_changes -> 'area' IS NOT NULL THEN v_new.area_id END) c;
    IF v_refusal IS NOT NULL THEN
        out_status := v_refusal; out_detail := v_live; RETURN NEXT; RETURN;
    END IF;

    UPDATE tracker.items SET title = v_new.title, body = v_new.body, type = v_new.type, priority = v_new.priority,
        flags = v_new.flags, area_id = v_new.area_id, owner = v_new.owner, delegate = v_new.delegate,
        version = version + 1, updated_at = now()
    WHERE id = p_item RETURNING version, updated_at INTO v_new.version, v_at;
    IF v_changes ? 'body' THEN
        v_links := tracker.add_mentions(p_item, p_keys, p_ns, p_all, p_readable, NULL, p_actor, p_on_behalf_of, p_model);
        IF v_links IS NOT NULL THEN
            v_changes := v_changes || jsonb_build_object('links', jsonb_build_array(NULL::jsonb, v_links));
        END IF;
    END IF;
    INSERT INTO tracker.item_history (item_id, version, actor, on_behalf_of, model, at, reason, changes)
    VALUES (p_item, v_new.version, p_actor, p_on_behalf_of, p_model, v_at, 'set-fields', v_changes);
    RETURN QUERY SELECT 'ok'::text, NULL::text, c.* FROM tracker.item_columns(p_item) c;
END;
$$;

-- p_may_decide: the actor holds decide on the item's project. duplicate needs an outgoing duplicates
-- link, blocked an incoming blocks link from an item whose project the actor reads (granted and
-- public, p_all, or in p_readable); the link row found stays locked FOR KEY SHARE, so no unlink
-- commits under the transition. The link is checked at the transition only. Leaving needs-decision needs
-- the decision p_what (by p_decided_by, with p_quote), written in this transaction; no other move takes one.
CREATE OR REPLACE FUNCTION tracker.set_item_state(
    p_item uuid, p_project uuid, p_expected bigint, p_state text, p_subject text, p_may_decide boolean, p_actor uuid,
    p_on_behalf_of uuid, p_model text, p_all boolean, p_readable uuid[], p_decided_by uuid, p_what text, p_quote text)
RETURNS TABLE(out_status text, out_detail text, out_id text, out_title text, out_body text, out_type text,
              out_priority text, out_flags text[], out_area text, out_state text, out_owner text, out_delegate text,
              out_created_by text, out_on_behalf_of text, out_on_behalf_of_deleted boolean, out_model text,
              out_version bigint, out_created_at text, out_updated_at text, out_decision_subject text,
              out_claimed_by text, out_claimed_for text, out_claim_model text, out_claim_expires_at text)
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
    v_status text;
    v_detail text;
    v_old tracker.items;
    v_new tracker.items;
    v_at timestamptz;
    v_deciding boolean;
    v_changes jsonb;
    v_decision uuid;
BEGIN
    -- A decision (p_what) numbers a row of the project, so it takes the project row as record_decision does.
    SELECT l.out_status, l.out_detail INTO v_status, v_detail
    FROM tracker.lock_item_write(p_item, p_project, ARRAY[p_actor, p_on_behalf_of, p_decided_by], p_what IS NOT NULL) l;
    IF v_status IS NOT NULL THEN
        out_status := v_status; out_detail := v_detail; RETURN NEXT; RETURN;
    END IF;
    SELECT * INTO v_old FROM tracker.items i WHERE i.id = p_item;
    IF v_old.version <> p_expected THEN
        out_status := 'stale'; out_detail := v_old.version::text; RETURN NEXT; RETURN;
    END IF;
    IF v_old.state = p_state AND v_old.decision_subject IS NOT DISTINCT FROM p_subject THEN
        out_status := 'unchanged'; RETURN NEXT; RETURN;
    END IF;
    IF v_old.state = 'needs-decision' AND p_state <> 'needs-decision' AND NOT p_may_decide THEN
        out_status := 'decide'; RETURN NEXT; RETURN;
    END IF;
    v_deciding := v_old.state = 'needs-decision' AND p_state <> 'needs-decision';
    IF v_deciding AND p_what IS NULL THEN
        out_status := 'no-decision'; RETURN NEXT; RETURN;
    END IF;
    IF NOT v_deciding AND p_what IS NOT NULL THEN
        out_status := 'decision-unused'; RETURN NEXT; RETURN;
    END IF;
    IF p_state = 'duplicate' THEN
        PERFORM 1 FROM tracker.links l
        WHERE l.from_kind = 'item' AND l.from_id = p_item::text AND l.kind = 'duplicates'
        LIMIT 1 FOR KEY SHARE;
        IF NOT FOUND THEN
            out_status := 'link'; out_detail := p_state; RETURN NEXT; RETURN;
        END IF;
    ELSIF p_state = 'blocked' THEN
        PERFORM 1 FROM tracker.links l
        JOIN tracker.items fi ON fi.id = l.from_id::uuid
        JOIN tracker.projects fp ON fp.id = fi.project_id
        WHERE l.to_kind = 'item' AND l.to_id = p_item::text AND l.kind = 'blocks' AND l.from_kind = 'item'
          AND tracker.project_readable(fp.granted, fp.public, fp.id, p_all, p_readable)
        LIMIT 1 FOR KEY SHARE OF l;
        IF NOT FOUND THEN
            out_status := 'link'; out_detail := p_state; RETURN NEXT; RETURN;
        END IF;
    END IF;

    v_new := v_old;
    v_new.state := p_state;
    v_new.decision_subject := CASE WHEN p_state = 'needs-decision' THEN p_subject END;
    IF p_state = 'needs-decision' AND p_on_behalf_of IS NOT NULL THEN
        v_new.owner := p_on_behalf_of;
    END IF;
    -- A claim lease lives only in in-progress, so leaving it releases the claim.
    IF p_state <> 'in-progress' THEN
        v_new.claimed_by := NULL; v_new.claimed_for := NULL; v_new.claim_model := ''; v_new.claim_token := NULL;
        v_new.claim_expires_at := NULL;
    END IF;
    UPDATE tracker.items SET state = v_new.state, decision_subject = v_new.decision_subject, owner = v_new.owner,
        claimed_by = v_new.claimed_by, claimed_for = v_new.claimed_for, claim_model = v_new.claim_model,
        claim_token = v_new.claim_token, claim_expires_at = v_new.claim_expires_at,
        version = version + 1, updated_at = now()
    WHERE id = p_item RETURNING version, updated_at INTO v_new.version, v_at;
    v_changes := tracker.item_changes(v_old, v_new);
    IF v_deciding THEN
        v_decision := tracker.insert_decision(p_item, p_project, p_actor, p_on_behalf_of, p_model, p_decided_by, p_what,
                                              p_quote, v_at);
        v_changes := v_changes || jsonb_build_object('decision', jsonb_build_array(NULL::text, v_decision::text));
    END IF;
    INSERT INTO tracker.item_history (item_id, version, actor, on_behalf_of, model, at, reason, changes)
    VALUES (p_item, v_new.version, p_actor, p_on_behalf_of, p_model, v_at, 'set-state', v_changes);
    RETURN QUERY SELECT 'ok'::text, NULL::text, c.* FROM tracker.item_columns(p_item) c;
END;
$$;"#;

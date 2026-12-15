//! The claim lease writes (`claims.rs`), each one transaction under `tracker.lock_item_write`'s
//! lock order. A lease is unlapsed while `tracker.lease_live` holds (`item_schema.rs`). `claim` takes an item that is
//! `open`, or `in-progress` with no unlapsed lease, with a new token; `renew` moves a lease's end
//! while its token is still the item's, lapsed or not, and writes neither the version nor history, so
//! a heartbeat never makes a concurrent write stale; `release` clears the lease and reopens the item.
//! A claim's history row names `claimed_for` as its `on_behalf_of`, a release's the agent caller's parent. Every write answers a status, a
//! detail, the token for a claim, and the item as `tracker.item_columns` reads it after the change.

pub(crate) const CLAIM_DDL: &str = r#"
-- p_agent: the actor is an agent (the caller has a parent), which the claim names the item's delegate
-- in the same write; a person's claim leaves delegate as it is.
DROP FUNCTION IF EXISTS tracker.claim_item(uuid, uuid, uuid, uuid, text, bigint);
CREATE OR REPLACE FUNCTION tracker.claim_item(
    p_item uuid, p_project uuid, p_actor uuid, p_claimed_for uuid, p_model text, p_ttl_secs bigint, p_agent boolean)
RETURNS TABLE(out_status text, out_detail text, out_token text, out_id text, out_title text, out_body text, out_type text,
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
BEGIN
    SELECT l.out_status, l.out_detail INTO v_status, v_detail
    FROM tracker.lock_item_write(p_item, p_project, ARRAY[p_actor, p_claimed_for]) l;
    IF v_status IS NOT NULL THEN
        out_status := v_status; out_detail := v_detail; RETURN NEXT; RETURN;
    END IF;
    SELECT * INTO v_old FROM tracker.items i WHERE i.id = p_item;
    IF v_old.state NOT IN ('open', 'in-progress') THEN
        out_status := 'state'; out_detail := v_old.state; RETURN NEXT; RETURN;
    END IF;
    IF tracker.lease_live(v_old.claim_token, v_old.claim_expires_at) THEN
        out_status := 'claimed'; RETURN NEXT; RETURN;
    END IF;
    v_new := v_old;
    v_new.state := 'in-progress';
    v_new.claimed_by := p_actor;
    v_new.claimed_for := p_claimed_for;
    v_new.claim_model := p_model;
    v_new.claim_token := gen_random_uuid();
    v_new.claim_expires_at := now() + make_interval(secs => p_ttl_secs);
    IF p_agent THEN
        v_new.delegate := p_actor;
    END IF;
    UPDATE tracker.items SET state = v_new.state, delegate = v_new.delegate, claimed_by = v_new.claimed_by,
        claimed_for = v_new.claimed_for,
        claim_model = v_new.claim_model, claim_token = v_new.claim_token, claim_expires_at = v_new.claim_expires_at,
        version = version + 1, updated_at = now()
    WHERE id = p_item RETURNING version, updated_at INTO v_new.version, v_at;
    INSERT INTO tracker.item_history (item_id, version, actor, on_behalf_of, model, at, reason, changes)
    VALUES (p_item, v_new.version, p_actor, p_claimed_for, p_model, v_at, 'claim', tracker.item_changes(v_old, v_new));
    RETURN QUERY SELECT 'ok'::text, NULL::text, v_new.claim_token::text, c.* FROM tracker.item_columns(p_item) c;
END;
$$;

CREATE OR REPLACE FUNCTION tracker.renew_claim(p_item uuid, p_project uuid, p_actor uuid, p_token uuid, p_ttl_secs bigint)
RETURNS TABLE(out_status text, out_detail text, out_token text, out_id text, out_title text, out_body text, out_type text,
              out_priority text, out_flags text[], out_area text, out_state text, out_owner text, out_delegate text,
              out_created_by text, out_on_behalf_of text, out_on_behalf_of_deleted boolean, out_model text,
              out_version bigint, out_created_at text, out_updated_at text, out_decision_subject text,
              out_claimed_by text, out_claimed_for text, out_claim_model text, out_claim_expires_at text)
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
    v_status text;
    v_detail text;
BEGIN
    SELECT l.out_status, l.out_detail INTO v_status, v_detail
    FROM tracker.lock_item_write(p_item, p_project, ARRAY[p_actor]) l;
    IF v_status IS NOT NULL THEN
        out_status := v_status; out_detail := v_detail; RETURN NEXT; RETURN;
    END IF;
    UPDATE tracker.items SET claim_expires_at = now() + make_interval(secs => p_ttl_secs)
    WHERE id = p_item AND claim_token = p_token;
    IF NOT FOUND THEN
        out_status := 'stale-token'; RETURN NEXT; RETURN;
    END IF;
    RETURN QUERY SELECT 'ok'::text, NULL::text, NULL::text, c.* FROM tracker.item_columns(p_item) c;
END;
$$;

-- p_token NULL: a release without the token, which only the claimed_for user (p_actor) or a holder of
-- admin on the project (p_may_admin) may make.
CREATE OR REPLACE FUNCTION tracker.release_claim(p_item uuid, p_project uuid, p_actor uuid, p_on_behalf_of uuid,
                                                 p_token uuid, p_may_admin boolean)
RETURNS TABLE(out_status text, out_detail text, out_token text, out_id text, out_title text, out_body text, out_type text,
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
BEGIN
    SELECT l.out_status, l.out_detail INTO v_status, v_detail
    FROM tracker.lock_item_write(p_item, p_project, ARRAY[p_actor, p_on_behalf_of]) l;
    IF v_status IS NOT NULL THEN
        out_status := v_status; out_detail := v_detail; RETURN NEXT; RETURN;
    END IF;
    SELECT * INTO v_old FROM tracker.items i WHERE i.id = p_item;
    IF v_old.claim_token IS NULL THEN
        out_status := 'no-claim'; RETURN NEXT; RETURN;
    END IF;
    IF p_token IS NOT NULL AND v_old.claim_token <> p_token THEN
        out_status := 'stale-token'; RETURN NEXT; RETURN;
    END IF;
    IF p_token IS NULL AND v_old.claimed_for IS DISTINCT FROM p_actor AND NOT p_may_admin THEN
        out_status := 'not-yours'; RETURN NEXT; RETURN;
    END IF;
    v_new := v_old;
    v_new.state := 'open';
    v_new.claimed_by := NULL; v_new.claimed_for := NULL; v_new.claim_model := ''; v_new.claim_token := NULL;
    v_new.claim_expires_at := NULL;
    UPDATE tracker.items SET state = 'open', claimed_by = NULL, claimed_for = NULL, claim_model = '', claim_token = NULL,
        claim_expires_at = NULL, version = version + 1, updated_at = now()
    WHERE id = p_item RETURNING version, updated_at INTO v_new.version, v_at;
    INSERT INTO tracker.item_history (item_id, version, actor, on_behalf_of, at, reason, changes)
    VALUES (p_item, v_new.version, p_actor, p_on_behalf_of, v_at, 'unclaim', tracker.item_changes(v_old, v_new));
    RETURN QUERY SELECT 'ok'::text, NULL::text, NULL::text, c.* FROM tracker.item_columns(p_item) c;
END;
$$;
"#;

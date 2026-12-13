//! The closing intents and the automatic close. A closing keyword in a pushed revision, or in a merge
//! request, records a `tracker.close_intents` row: the item, its project, the Lore repository and
//! branch it was pushed to, and the revision signature or merge request id (`source_ref`). `branch`
//! is the Lore branch id, as a push event's `branch` and review's `source_branch` hold it, never a
//! branch name. `source_ref` is the bare signature, since the row's `repository` names the repository;
//! a `tracker.links` row names the same revision `<repository>:<signature>`, so one revision has two
//! spellings, on purpose. Each branch that carries the revision or merge request records its own row
//! (key `(item_id, source_ref, branch)`), so a merge request from any of them finds it. `applied_at` is
//! set on every branch's row of an `(item_id, source_ref)` when any of them is applied, and a row
//! recorded later takes it from its siblings, so an intent closes its item at most once. A row goes with its item (`ON DELETE CASCADE`, so `tracker.delete_project` takes it).
//!
//! `tracker.close_item` is the automatic close: no expected version, as a claim takes none; it takes
//! the item row lock (`tracker.lock_item_write`), bumps `version` and writes one history row, so a
//! human write that read the item before it answers `stale`.

pub(crate) const CLOSE_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS tracker.close_intents (
    item_id    uuid        NOT NULL REFERENCES tracker.items (id) ON DELETE CASCADE,
    project_id uuid        NOT NULL,
    repository text        NOT NULL CONSTRAINT close_intents_repository_check CHECK (repository ~ '^[0-9a-f]{32}$'),
    branch     text        NOT NULL CONSTRAINT close_intents_branch_check CHECK (branch ~ '^[0-9a-f]{32}$'),
    source_ref text        NOT NULL CONSTRAINT close_intents_source_ref_check CHECK (octet_length(source_ref) BETWEEN 1 AND 128),
    created_at timestamptz NOT NULL DEFAULT now(),
    applied_at timestamptz,
    CONSTRAINT close_intents_pkey PRIMARY KEY (item_id, source_ref, branch)
);

-- Closes p_item as p_actor for the revision or merge request p_ref; p_reason is 'commit-close' or
-- 'review-close'. Answers 'ok', 'skipped' with the state for an item done, obsolete, duplicate or
-- needs-decision (no automatic decision), or lock_item_write's 'purged' or 'gone'. Leaving
-- in-progress ends the claim, as set_item_state does.
CREATE OR REPLACE FUNCTION tracker.close_item(p_item uuid, p_project uuid, p_actor uuid, p_ref text, p_reason text)
RETURNS TABLE(out_status text, out_detail text)
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
    v_status text;
    v_detail text;
    v_old tracker.items;
    v_new tracker.items;
    v_at timestamptz;
BEGIN
    IF p_reason NOT IN ('commit-close', 'review-close') THEN
        RAISE EXCEPTION 'tracker: close_item reason %', p_reason;
    END IF;
    SELECT l.out_status, l.out_detail INTO v_status, v_detail
    FROM tracker.lock_item_write(p_item, p_project, ARRAY[p_actor]) l;
    IF v_status IS NOT NULL THEN
        RETURN QUERY SELECT v_status, v_detail;
        RETURN;
    END IF;
    SELECT * INTO v_old FROM tracker.items i WHERE i.id = p_item;
    IF v_old.state IN ('done', 'obsolete', 'duplicate', 'needs-decision') THEN
        RETURN QUERY SELECT 'skipped'::text, v_old.state;
        RETURN;
    END IF;
    v_new := v_old;
    v_new.state := 'done';
    v_new.claimed_by := NULL; v_new.claimed_for := NULL; v_new.claim_model := ''; v_new.claim_token := NULL;
    v_new.claim_expires_at := NULL;
    UPDATE tracker.items SET state = 'done', claimed_by = NULL, claimed_for = NULL, claim_model = '', claim_token = NULL,
        claim_expires_at = NULL, version = version + 1, updated_at = now()
    WHERE id = p_item RETURNING version, updated_at INTO v_new.version, v_at;
    INSERT INTO tracker.item_history (item_id, version, actor, at, reason, changes)
    VALUES (p_item, v_new.version, p_actor, v_at, p_reason,
            tracker.item_changes(v_old, v_new) || jsonb_build_object('source_ref', jsonb_build_array(NULL::text, p_ref)));
    RETURN QUERY SELECT 'ok'::text, NULL::text;
END;
$$;
"#;

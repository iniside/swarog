//! The statements of a plan edit (`plan_edit.rs`): `tracker.lock_plan` takes the locks of the edit's transaction,
//! `tracker.edit_plan` writes the edited plan as its next version in the same transaction.

pub(crate) const PLAN_EDIT_DDL: &str = r#"
-- Locks the plan p_slug of p_project for an edit in the order tracker.sync_document takes: lock_users (p_users), the
-- project FOR NO KEY UPDATE, the document FOR UPDATE, then every step item of the document in id order. Answers
-- 'ok' with the document id, else 'purged' (the user), 'gone' (no project), 'pending', 'unknown' (no document) or
-- 'legacy' (a document without plan_prose: a plan stored before structure, or another type).
CREATE OR REPLACE FUNCTION tracker.lock_plan(p_project uuid, p_slug text, p_users uuid[])
RETURNS TABLE(out_status text, out_detail text)
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
    v_user uuid;
    v_granted boolean;
    v_doc uuid;
BEGIN
    v_user := tracker.lock_users(p_users);
    IF v_user IS NOT NULL THEN
        RETURN QUERY SELECT 'purged'::text, v_user::text;
        RETURN;
    END IF;
    SELECT p.granted INTO v_granted FROM tracker.projects p WHERE p.id = p_project FOR NO KEY UPDATE;
    IF NOT FOUND THEN
        RETURN QUERY SELECT 'gone'::text, NULL::text;
        RETURN;
    END IF;
    IF NOT v_granted THEN
        RETURN QUERY SELECT 'pending'::text, NULL::text;
        RETURN;
    END IF;
    SELECT d.id INTO v_doc FROM tracker.documents d WHERE d.project_id = p_project AND d.slug = p_slug FOR UPDATE;
    IF NOT FOUND THEN
        RETURN QUERY SELECT 'unknown'::text, NULL::text;
        RETURN;
    END IF;
    IF NOT EXISTS (SELECT 1 FROM tracker.plan_prose pp WHERE pp.document_id = v_doc) THEN
        RETURN QUERY SELECT 'legacy'::text, NULL::text;
        RETURN;
    END IF;
    PERFORM 1 FROM tracker.items i
    WHERE i.id IN (SELECT ds.item_id FROM tracker.document_steps ds WHERE ds.document_id = v_doc)
    ORDER BY i.id FOR UPDATE;
    RETURN QUERY SELECT 'ok'::text, v_doc::text;
END;
$$;

-- Writes the edited plan p_document as its next version. Precondition: tracker.lock_plan locked it in this
-- transaction. p_expected is the version the edit was made at: another is 'stale' with the stored version. A NULL
-- p_render is an edit that changes nothing: 'ok' with the stored version, nothing written. Else p_render (the plan
-- rendered at the next version) becomes the body, p_sections the plan_prose sections, p_steps ([{id, tags}] in plan
-- order) the plan's steps: their plan_steps positions (from 1) and tags, a step it does not name losing its row; and
-- p_snapshot the plan_revisions row beside the document_revisions one; the 'addresses' links follow the render's
-- mentions (p_keys, p_ns in scope p_all, p_readable). p_add ({id, title, text, n} or NULL) is a step added by the
-- edit: its task is made as sync makes one (tracker.add_step_task) with the plan_prose priority and area and history
-- reason 'plan-edit', and must get the number n the render names it by. p_retire retires, as sync does
-- (tracker.retire_step_tasks, reason 'plan-edit'; p_closed is trackerapi::CLOSED_STATES), the step tasks p_steps
-- does not name. Answers 'ok' with the new version, else, before any write, check_vocabulary's refusal of the task
-- type or the plan's priority or area for p_add (the live names in out_detail).
DROP FUNCTION IF EXISTS tracker.edit_plan(uuid, bigint, text, jsonb, jsonb, jsonb, uuid, uuid, text, text[], bigint[],
                                          boolean, uuid[]);
CREATE OR REPLACE FUNCTION tracker.edit_plan(
    p_document uuid, p_expected bigint, p_render text, p_sections jsonb, p_steps jsonb, p_snapshot jsonb,
    p_add jsonb, p_retire boolean, p_closed text[],
    p_actor uuid, p_on_behalf_of uuid, p_model text, p_keys text[], p_ns bigint[], p_all boolean, p_readable uuid[])
RETURNS TABLE(out_status text, out_detail text, out_version bigint)
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
    v_doc tracker.documents;
    v_prose tracker.plan_prose;
    v_key text;
    v_area uuid;
    v_refusal text;
    v_live text;
    v_n bigint;
    v_ids text[] := ARRAY(SELECT s->>'id' FROM jsonb_array_elements(p_steps) AS s);
BEGIN
    SELECT * INTO v_doc FROM tracker.documents d WHERE d.id = p_document;
    IF v_doc.version <> p_expected THEN
        RETURN QUERY SELECT 'stale'::text, NULL::text, v_doc.version;
        RETURN;
    END IF;
    IF p_render IS NULL THEN
        RETURN QUERY SELECT 'ok'::text, NULL::text, v_doc.version;
        RETURN;
    END IF;
    SELECT p.key INTO v_key FROM tracker.projects p WHERE p.id = v_doc.project_id;
    IF p_add IS NOT NULL THEN
        SELECT * INTO v_prose FROM tracker.plan_prose pp WHERE pp.document_id = p_document;
        IF v_prose.area <> '' THEN
            SELECT a.id INTO v_area FROM tracker.areas a WHERE a.project_id = v_doc.project_id AND a.name = v_prose.area;
            -- An unknown name is checked as the nil uuid, as sync checks it.
            v_area := coalesce(v_area, '00000000-0000-0000-0000-000000000000'::uuid);
        END IF;
        SELECT c.refusal, c.live INTO v_refusal, v_live
        FROM tracker.check_vocabulary('task', nullif(v_prose.priority, ''), NULL, v_doc.project_id, v_area) c;
        IF v_refusal IS NOT NULL THEN
            RETURN QUERY SELECT v_refusal, v_live, v_doc.version;
            RETURN;
        END IF;
    END IF;
    UPDATE tracker.documents SET body = p_render, version = version + 1, updated_by = p_actor,
        on_behalf_of = p_on_behalf_of, on_behalf_of_deleted = false, model = p_model, updated_at = now()
    WHERE id = p_document
    RETURNING * INTO v_doc;
    INSERT INTO tracker.document_revisions (document_id, version, title, body, author, on_behalf_of, model, at)
    VALUES (v_doc.id, v_doc.version, v_doc.title, p_render, p_actor, p_on_behalf_of, p_model, v_doc.updated_at);
    UPDATE tracker.plan_prose SET sections = p_sections, updated_at = v_doc.updated_at WHERE document_id = p_document;
    IF p_add IS NOT NULL THEN
        v_n := tracker.add_step_task(v_doc.project_id, p_document, p_add->>'id', p_add->>'title', p_add->>'text',
                                     nullif(v_prose.priority, ''), v_area, coalesce(p_on_behalf_of, p_actor), p_actor,
                                     p_on_behalf_of, p_model, 'plan-edit');
        IF v_n <> (p_add->>'n')::bigint THEN
            RAISE EXCEPTION 'tracker.edit_plan: the new step task is %-%, the render names %-%', v_key, v_n, v_key,
                p_add->>'n';
        END IF;
    END IF;
    DELETE FROM tracker.plan_steps ps WHERE ps.document_id = p_document AND ps.step_id <> ALL (v_ids);
    -- The position key is deferred, so a reorder may pass through duplicate positions.
    INSERT INTO tracker.plan_steps (document_id, step_id, position, tags)
    SELECT p_document, t.s->>'id', t.o, ARRAY(SELECT jsonb_array_elements_text(t.s->'tags'))
    FROM jsonb_array_elements(p_steps) WITH ORDINALITY AS t(s, o)
    ON CONFLICT (document_id, step_id) DO UPDATE SET position = EXCLUDED.position, tags = EXCLUDED.tags;
    IF p_retire THEN
        PERFORM 1 FROM tracker.retire_step_tasks(p_document, v_key, v_ids, p_closed, p_actor, p_on_behalf_of, p_model,
                                                 'plan-edit');
    END IF;
    INSERT INTO tracker.plan_revisions (document_id, version, snapshot) VALUES (v_doc.id, v_doc.version, p_snapshot);
    PERFORM tracker.add_doc_mentions(v_doc.id, p_keys, p_ns, p_all, p_readable, p_actor, p_on_behalf_of, p_model);
    RETURN QUERY SELECT 'ok'::text, NULL::text, v_doc.version;
END;
$$;
"#;

//! The document sync (`tracker.sync_document`): one transaction that stores a document as its next revision (a plan
//! as its render, with its structure in `plan_schema.rs`'s tables) and keeps one `task` item per step, joined by a
//! `document_steps` row and a `part-of` link.

use opsapi::Error as OpsError;
use pgpipe::tokio_postgres::types::Type;
use pgpipe::{Error, Pipe};
use trackerapi::{DocumentSynced, StepTask, CLOSED_STATES};

use crate::documents::PLAN;
use crate::item_store::{refusal, Refusal};
use crate::link_store::Mentions;
use crate::service::internal;

pub(crate) const DOCUMENT_STORE_DDL: &str = r#"
-- Creates the task of the new step p_id of the plan p_document in p_project as sync and the plan edit make it: the next
-- item number, a 'task' titled p_title holding p_text with p_priority, p_area (an area id) and p_owner, its 'part-of'
-- link to the document (source 'sync', the one source a plan's own links have), the document_steps row and the first
-- item_history row with p_reason. Precondition: the caller holds the project FOR NO KEY UPDATE (it numbers the item)
-- and the document FOR UPDATE, and has checked the vocabulary. Answers the item number.
CREATE OR REPLACE FUNCTION tracker.add_step_task(
    p_project uuid, p_document uuid, p_id text, p_title text, p_text text, p_priority text, p_area uuid, p_owner uuid,
    p_actor uuid, p_on_behalf_of uuid, p_model text, p_reason text)
RETURNS bigint
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
    v_n bigint;
    v_item uuid := gen_random_uuid();
    v_at timestamptz;
BEGIN
    -- No similar check and no mention links from the step text: the plan, not the step, names items.
    UPDATE tracker.projects SET next_n = next_n + 1 WHERE id = p_project RETURNING next_n INTO v_n;
    INSERT INTO tracker.items (id, project_id, n, title, body, type, priority, area_id, owner, created_by,
                               on_behalf_of, model)
    VALUES (v_item, p_project, v_n, p_title, p_text, 'task', p_priority, p_area, p_owner, p_actor,
            p_on_behalf_of, p_model)
    RETURNING created_at INTO v_at;
    INSERT INTO tracker.links (id, from_kind, from_id, kind, to_kind, to_id, source, created_by, on_behalf_of, model)
    VALUES (gen_random_uuid(), 'item', v_item::text, 'part-of', 'document', p_document::text, 'sync', p_actor,
            p_on_behalf_of, p_model);
    INSERT INTO tracker.document_steps (document_id, step_id, item_id) VALUES (p_document, p_id, v_item);
    INSERT INTO tracker.item_history (item_id, version, actor, on_behalf_of, model, at, reason, changes)
    VALUES (v_item, 1, p_actor, p_on_behalf_of, p_model, v_at, p_reason, jsonb_build_object(
        'title', jsonb_build_array(NULL::text, p_title),
        'body', jsonb_build_array(NULL::text, p_text),
        'type', jsonb_build_array(NULL::text, 'task'),
        'priority', jsonb_build_array(NULL::text, p_priority),
        'area', jsonb_build_array(NULL::text, p_area::text),
        'state', jsonb_build_array(NULL::text, 'open'),
        'owner', jsonb_build_array(NULL::text, p_owner::text),
        'links', jsonb_build_array(NULL::jsonb,
            jsonb_build_array(tracker.link_entry('part-of', 'document', p_document::text, 'sync', NULL)))));
    RETURN v_n;
END;
$$;

-- Retires the step tasks of p_document whose step id is not in p_live, as p_reason: an open one becomes obsolete
-- (outside in-progress, so its claim ends with it); a closed one (p_closed) stays as it is, and so does one in
-- needs-decision, kept: leaving that state takes a decision (set_item_state), which a sync or a plan edit cannot
-- record. Precondition: the caller holds the document FOR UPDATE and its step items in id order. Answers the
-- obsoleted and the kept keys (p_key, the project key, '-' the number), in number order.
CREATE OR REPLACE FUNCTION tracker.retire_step_tasks(
    p_document uuid, p_key text, p_live text[], p_closed text[], p_actor uuid, p_on_behalf_of uuid, p_model text,
    p_reason text)
RETURNS TABLE(out_obsoleted text[], out_kept text[])
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
    v_old tracker.items;
    v_new tracker.items;
    v_at timestamptz;
    v_obsoleted text[] := '{}';
    v_kept text[] := '{}';
BEGIN
    FOR v_old IN
        SELECT i.* FROM tracker.document_steps ds JOIN tracker.items i ON i.id = ds.item_id
        WHERE ds.document_id = p_document
          AND ds.step_id <> ALL (p_live)
          AND i.state <> ALL (p_closed)
        ORDER BY i.n
    LOOP
        IF v_old.state = 'needs-decision' THEN
            v_kept := v_kept || (p_key || '-' || v_old.n);
            CONTINUE;
        END IF;
        v_new := v_old;
        v_new.state := 'obsolete';
        v_new.claimed_by := NULL; v_new.claimed_for := NULL; v_new.claim_model := ''; v_new.claim_token := NULL;
        v_new.claim_expires_at := NULL;
        UPDATE tracker.items SET state = 'obsolete', claimed_by = NULL, claimed_for = NULL,
            claim_model = '', claim_token = NULL, claim_expires_at = NULL, version = version + 1, updated_at = now()
        WHERE id = v_old.id RETURNING version, updated_at INTO v_new.version, v_at;
        INSERT INTO tracker.item_history (item_id, version, actor, on_behalf_of, model, at, reason, changes)
        VALUES (v_old.id, v_new.version, p_actor, p_on_behalf_of, p_model, v_at, p_reason,
                tracker.item_changes(v_old, v_new));
        v_obsoleted := v_obsoleted || (p_key || '-' || v_old.n);
    END LOOP;
    RETURN QUERY SELECT v_obsoleted, v_kept;
END;
$$;

-- Syncs the document p_slug of p_project from its file as p_actor. p_steps is a jsonb array of
-- {id, key, title, start, end, tags}: start and end are byte offsets of the step's text in p_body; key is '' for a step
-- the file names no key for. p_render is the body to store at the next version and p_same the stored body when nothing
-- changed: for a plan its render at the next and at the synced version, else p_body twice. p_sections (a plan's
-- sections, NULL for another type) makes the document structured: plan_prose holds the header and sections,
-- plan_steps each step's position (request order, from 1) and tags, plan_revisions a snapshot per version.
-- p_key_at gives per step the byte offset in p_render where a keyless step's heading takes ' (<new key>)', NULL for a
-- keyed step; the keys are spliced in before any write, numbered as the step loop numbers the new tasks.
-- p_expected is the version the file was synced at, 0 for a new document. p_keys/p_ns are
-- the item keys the body names outside its step headings, refreshed as the document's addresses links in scope
-- (p_all, p_readable). p_closed is trackerapi::CLOSED_STATES. p_priority and p_area (an area name of p_project, case
-- sensitive) are NULL for none and are written only into the step tasks this sync creates; every new task's owner
-- is p_on_behalf_of, else p_actor, and an existing step task without an owner gets that owner. A new document is
-- 'draft'; the sync never writes the status of a stored one, so a status change bumps no version. A new version is
-- written when doc_type, title or the stored body differ from p_doc_type, p_title and p_same, or when a plan is first
-- stored structured.
--
-- Lock order, the system order of documents (id order) before items (id order) that delete_project and the purge
-- sweep follow: lock_users (a purged actor or on_behalf_of), the project FOR NO KEY UPDATE (it numbers the new step
-- items, and a project delete's FOR UPDATE waits for it), the document FOR UPDATE, every step item of the document
-- in id order, then add_doc_mentions' target projects FOR KEY SHARE in id order and the document's addresses links.
--
-- Every refusal of valid input is found before the first write; malformed input (a title over 255 bytes, duplicate or
-- null step ids, overlapping ranges) is the caller's to validate and rolls the whole sync back. Answers 'ok' with the
-- document version, [{id, key}] per step in request order, the obsoleted keys and the kept keys (a removed step whose
-- task is in needs-decision, left as it is); else the refusal: 'purged' (the user), 'gone', 'pending', 'approved' (a
-- structured document in 'in progress' or 'done'), 'stale' (the
-- stored version, 0 without a document), 'doc-type' or check_vocabulary's refusal of the task type, p_priority or
-- p_area (the live names; checked only when a step gets a new task, so a sync creating none refuses neither), 'range' (the
-- step id: an offset outside the body or inside a character), 'obsolete' (the step id: a keyless step whose row's
-- task is obsolete, an id reused), 'behind' (the step id: a keyless step that has any other row) or 'key' (the message
-- naming the key and step id) or 'too-big' (the new body with its keys over 524288 bytes). A keyed step's task follows
-- its title and text whatever its state, closed included.
DROP FUNCTION IF EXISTS tracker.sync_document(uuid, text, text, text, text, text, jsonb, bigint, uuid, uuid, text, text[],
                                              bigint[], boolean, uuid[], text[]);
-- The signature that took the file's status.
DROP FUNCTION IF EXISTS tracker.sync_document(uuid, text, text, text, text, text, jsonb, bigint, uuid, uuid, text, text, text,
                                              text[], bigint[], boolean, uuid[], text[]);
-- The signature that stored the file's text.
DROP FUNCTION IF EXISTS tracker.sync_document(uuid, text, text, text, text, jsonb, bigint, uuid, uuid, text, text, text,
                                              text[], bigint[], boolean, uuid[], text[]);
CREATE OR REPLACE FUNCTION tracker.sync_document(
    p_project uuid, p_slug text, p_doc_type text, p_title text, p_body text, p_render text, p_same text,
    p_sections jsonb, p_key_at integer[], p_steps jsonb,
    p_expected bigint, p_actor uuid, p_on_behalf_of uuid, p_model text, p_priority text, p_area text, p_keys text[],
    p_ns bigint[], p_all boolean, p_readable uuid[], p_closed text[])
RETURNS TABLE(out_status text, out_detail text, out_version bigint, out_steps jsonb, out_obsoleted text[],
              out_kept text[])
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
    v_user uuid;
    v_key text;
    v_granted boolean;
    v_refusal text;
    v_live text;
    v_doc tracker.documents;
    v_found boolean;
    v_version bigint;
    v_steps_in jsonb := coalesce(p_steps, '[]'::jsonb);
    v_bytes bytea := convert_to(p_body, 'UTF8');
    v_len integer := octet_length(p_body);
    v_step jsonb;
    v_id text;
    v_step_key text;
    v_start integer;
    v_end integer;
    v_has boolean;
    v_state text;
    v_n bigint;
    v_old tracker.items;
    v_new tracker.items;
    v_text text;
    v_title text;
    v_at timestamptz;
    v_steps jsonb := '[]'::jsonb;
    v_obsoleted text[] := '{}';
    v_kept text[] := '{}';
    v_area uuid;
    v_owner uuid := coalesce(p_on_behalf_of, p_actor);
    v_next bigint;
    v_structured boolean;
    v_changed boolean;
    v_stored bytea;
    v_render text;
    v_at_key integer;
    v_snap jsonb := '[]'::jsonb;
BEGIN
    v_user := tracker.lock_users(ARRAY[p_actor, p_on_behalf_of]);
    IF v_user IS NOT NULL THEN
        RETURN QUERY SELECT 'purged'::text, v_user::text, NULL::bigint, NULL::jsonb, NULL::text[], NULL::text[];
        RETURN;
    END IF;
    SELECT p.key, p.granted, p.next_n INTO v_key, v_granted, v_next
    FROM tracker.projects p WHERE p.id = p_project FOR NO KEY UPDATE;
    IF NOT FOUND THEN
        RETURN QUERY SELECT 'gone'::text, NULL::text, NULL::bigint, NULL::jsonb, NULL::text[], NULL::text[];
        RETURN;
    END IF;
    IF NOT v_granted THEN
        RETURN QUERY SELECT 'pending'::text, NULL::text, NULL::bigint, NULL::jsonb, NULL::text[], NULL::text[];
        RETURN;
    END IF;
    SELECT * INTO v_doc FROM tracker.documents d WHERE d.project_id = p_project AND d.slug = p_slug FOR UPDATE;
    v_found := FOUND;
    v_structured := v_found AND EXISTS (SELECT 1 FROM tracker.plan_prose pp WHERE pp.document_id = v_doc.id);
    IF v_structured AND v_doc.status IN ('in progress', 'done') THEN
        RETURN QUERY SELECT 'approved'::text, NULL::text, NULL::bigint, NULL::jsonb, NULL::text[], NULL::text[];
        RETURN;
    END IF;
    v_version := CASE WHEN v_found THEN v_doc.version ELSE 0 END;
    IF v_version <> p_expected THEN
        RETURN QUERY SELECT 'stale'::text, v_version::text, NULL::bigint, NULL::jsonb, NULL::text[], NULL::text[];
        RETURN;
    END IF;
    IF NOT v_found OR v_doc.doc_type <> p_doc_type THEN
        PERFORM 1 FROM tracker.doc_types WHERE name = p_doc_type AND NOT archived FOR SHARE;
        IF NOT FOUND THEN
            RETURN QUERY SELECT 'doc-type'::text,
                (SELECT string_agg(name, ', ' ORDER BY position, name COLLATE "C") FROM tracker.doc_types WHERE NOT archived),
                NULL::bigint, NULL::jsonb, NULL::text[], NULL::text[];
            RETURN;
        END IF;
    END IF;
    -- A keyless step is the only one that gets a new task (any other refusal below comes before a write).
    IF EXISTS (SELECT 1 FROM jsonb_array_elements(v_steps_in) s WHERE coalesce(s->>'key', '') = '') THEN
        IF p_area IS NOT NULL THEN
            SELECT a.id INTO v_area FROM tracker.areas a WHERE a.project_id = p_project AND a.name = p_area;
            -- An unknown name is checked as the nil uuid, which no area has (ids are random), so check_vocabulary
            -- refuses it as 'area' with the live names.
            v_area := coalesce(v_area, '00000000-0000-0000-0000-000000000000'::uuid);
        END IF;
        SELECT c.refusal, c.live INTO v_refusal, v_live
        FROM tracker.check_vocabulary('task', p_priority, NULL, p_project, v_area) c;
        IF v_refusal IS NOT NULL THEN
            RETURN QUERY SELECT v_refusal, v_live, NULL::bigint, NULL::jsonb, NULL::text[], NULL::text[];
            RETURN;
        END IF;
    END IF;
    PERFORM 1 FROM tracker.items i
    WHERE i.id IN (SELECT ds.item_id FROM tracker.document_steps ds WHERE ds.document_id = v_doc.id)
    ORDER BY i.id FOR UPDATE;

    FOR v_step IN SELECT s FROM jsonb_array_elements(v_steps_in) AS s LOOP
        v_id := v_step->>'id';
        v_step_key := nullif(v_step->>'key', '');
        v_start := (v_step->>'start')::integer;
        v_end := (v_step->>'end')::integer;
        -- A UTF-8 continuation byte (10xxxxxx) at an offset is a cut inside a character.
        IF v_start IS NULL OR v_end IS NULL OR v_start < 0 OR v_end < v_start OR v_end > v_len
           OR (v_start < v_len AND get_byte(v_bytes, v_start) & 192 = 128)
           OR (v_end < v_len AND get_byte(v_bytes, v_end) & 192 = 128) THEN
            RETURN QUERY SELECT 'range'::text, v_id, NULL::bigint, NULL::jsonb, NULL::text[], NULL::text[];
            RETURN;
        END IF;
        SELECT i.state, i.n INTO v_state, v_n
        FROM tracker.document_steps ds JOIN tracker.items i ON i.id = ds.item_id
        WHERE ds.document_id = v_doc.id AND ds.step_id = v_id;
        v_has := FOUND;
        IF v_has AND v_step_key IS NULL AND v_state = 'obsolete' THEN
            RETURN QUERY SELECT 'obsolete'::text, v_id, NULL::bigint, NULL::jsonb, NULL::text[], NULL::text[];
            RETURN;
        ELSIF v_has AND v_step_key IS NULL THEN
            RETURN QUERY SELECT 'behind'::text, v_id, NULL::bigint, NULL::jsonb, NULL::text[], NULL::text[];
            RETURN;
        ELSIF v_step_key IS NOT NULL AND (NOT v_has OR v_step_key <> v_key || '-' || v_n) THEN
            RETURN QUERY SELECT 'key'::text, format('%s is not step %s of this document', v_step_key, v_id),
                                NULL::bigint, NULL::jsonb, NULL::text[], NULL::text[];
            RETURN;
        END IF;
    END LOOP;

    v_changed := NOT v_found OR (v_doc.doc_type, v_doc.title, v_doc.body) IS DISTINCT FROM (p_doc_type, p_title, p_same)
                 OR (p_sections IS NOT NULL AND NOT v_structured);
    IF v_changed THEN
        -- From the last keyless step back, so the offsets before it hold; its number is the loop's below.
        v_stored := convert_to(p_render, 'UTF8');
        v_n := v_next + (SELECT count(*) FROM unnest(p_key_at) k WHERE k IS NOT NULL);
        FOR v_at_key IN SELECT k FROM unnest(p_key_at) WITH ORDINALITY AS t(k, o) WHERE k IS NOT NULL ORDER BY o DESC LOOP
            v_stored := overlay(v_stored PLACING convert_to(' (' || v_key || '-' || v_n || ')', 'UTF8') FROM v_at_key + 1 FOR 0);
            v_n := v_n - 1;
        END LOOP;
        IF octet_length(v_stored) > 524288 THEN
            RETURN QUERY SELECT 'too-big'::text, NULL::text, NULL::bigint, NULL::jsonb, NULL::text[], NULL::text[];
            RETURN;
        END IF;
        v_render := convert_from(v_stored, 'UTF8');
    END IF;

    IF NOT v_found THEN
        INSERT INTO tracker.documents (id, project_id, slug, doc_type, status, title, body, created_by, updated_by,
                                       on_behalf_of, model)
        VALUES (gen_random_uuid(), p_project, p_slug, p_doc_type, 'draft', p_title, v_render, p_actor, p_actor,
                p_on_behalf_of, p_model)
        RETURNING * INTO v_doc;
        INSERT INTO tracker.document_revisions (document_id, version, title, body, author, on_behalf_of, model, at)
        VALUES (v_doc.id, v_doc.version, p_title, v_render, p_actor, p_on_behalf_of, p_model, v_doc.updated_at);
    ELSIF v_changed THEN
        UPDATE tracker.documents SET doc_type = p_doc_type, title = p_title, body = v_render,
            version = version + 1, updated_by = p_actor, on_behalf_of = p_on_behalf_of, on_behalf_of_deleted = false,
            model = p_model, updated_at = now()
        WHERE id = v_doc.id
        RETURNING * INTO v_doc;
        INSERT INTO tracker.document_revisions (document_id, version, title, body, author, on_behalf_of, model, at)
        VALUES (v_doc.id, v_doc.version, p_title, v_render, p_actor, p_on_behalf_of, p_model, v_doc.updated_at);
    END IF;
    IF v_changed AND v_structured THEN
        DELETE FROM tracker.plan_steps WHERE document_id = v_doc.id;
        IF p_sections IS NULL THEN
            DELETE FROM tracker.plan_prose WHERE document_id = v_doc.id;
        END IF;
    END IF;
    IF v_changed AND p_sections IS NOT NULL THEN
        INSERT INTO tracker.plan_prose (document_id, priority, area, sections, updated_at)
        VALUES (v_doc.id, coalesce(p_priority, ''), coalesce(p_area, ''), p_sections, v_doc.updated_at)
        ON CONFLICT (document_id) DO UPDATE SET priority = EXCLUDED.priority, area = EXCLUDED.area,
            sections = EXCLUDED.sections, updated_at = EXCLUDED.updated_at;
    END IF;

    FOR v_step IN SELECT s FROM jsonb_array_elements(v_steps_in) AS s LOOP
        v_id := v_step->>'id';
        v_step_key := nullif(v_step->>'key', '');
        v_start := (v_step->>'start')::integer;
        v_end := (v_step->>'end')::integer;
        v_text := convert_from(substring(v_bytes FROM v_start + 1 FOR v_end - v_start), 'UTF8');
        v_title := v_id || ': ' || (v_step->>'title');
        IF v_step_key IS NULL THEN
            v_n := tracker.add_step_task(p_project, v_doc.id, v_id, v_title, v_text, p_priority, v_area, v_owner,
                                         p_actor, p_on_behalf_of, p_model, 'sync');
            v_step_key := v_key || '-' || v_n;
        ELSE
            SELECT i.* INTO v_old
            FROM tracker.document_steps ds JOIN tracker.items i ON i.id = ds.item_id
            WHERE ds.document_id = v_doc.id AND ds.step_id = v_id;
            -- An empty owner is filled, never replaced; priority and area are the creating sync's only.
            IF v_old.title <> v_title OR v_old.body <> v_text OR v_old.owner IS NULL THEN
                v_new := v_old;
                v_new.title := v_title;
                v_new.body := v_text;
                v_new.owner := coalesce(v_old.owner, v_owner);
                UPDATE tracker.items SET title = v_title, body = v_text, owner = v_new.owner, version = version + 1,
                    updated_at = now()
                WHERE id = v_old.id RETURNING version, updated_at INTO v_new.version, v_at;
                INSERT INTO tracker.item_history (item_id, version, actor, on_behalf_of, model, at, reason, changes)
                VALUES (v_old.id, v_new.version, p_actor, p_on_behalf_of, p_model, v_at, 'sync',
                        tracker.item_changes(v_old, v_new));
            END IF;
        END IF;
        v_steps := v_steps || jsonb_build_array(jsonb_build_object('id', v_id, 'key', v_step_key));
        v_snap := v_snap || jsonb_build_array(jsonb_build_object('id', v_id, 'key', v_step_key,
            'title', v_step->>'title', 'tags', coalesce(v_step->'tags', '[]'::jsonb), 'text', v_text));
    END LOOP;
    IF v_changed AND p_sections IS NOT NULL THEN
        INSERT INTO tracker.plan_steps (document_id, step_id, position, tags)
        SELECT v_doc.id, t.s->>'id', t.o,
               ARRAY(SELECT jsonb_array_elements_text(coalesce(t.s->'tags', '[]'::jsonb)))
        FROM jsonb_array_elements(v_steps_in) WITH ORDINALITY AS t(s, o);
        INSERT INTO tracker.plan_revisions (document_id, version, snapshot)
        VALUES (v_doc.id, v_doc.version, jsonb_build_object('title', p_title, 'priority', coalesce(p_priority, ''),
            'area', coalesce(p_area, ''), 'sections', p_sections, 'steps', v_snap));
    END IF;

    -- A step gone from the file keeps its task (tracker.retire_step_tasks).
    SELECT r.out_obsoleted, r.out_kept INTO v_obsoleted, v_kept
    FROM tracker.retire_step_tasks(v_doc.id, v_key, ARRAY(SELECT s->>'id' FROM jsonb_array_elements(v_steps_in) AS s),
                                   p_closed, p_actor, p_on_behalf_of, p_model, 'sync') r;

    PERFORM tracker.add_doc_mentions(v_doc.id, p_keys, p_ns, p_all, p_readable, p_actor, p_on_behalf_of, p_model);
    RETURN QUERY SELECT 'ok'::text, NULL::text, v_doc.version, v_steps, v_obsoleted, v_kept;
END;
$$;
"#;

/// What [`sync`] stores: the checked op input, the caller and the body's mentions; an empty `on_behalf_of` is none.
pub(crate) struct SyncWrite<'a> {
    pub(crate) project: &'a str,
    pub(crate) slug: &'a str,
    pub(crate) doc_type: &'a str,
    pub(crate) title: &'a str,
    pub(crate) body: &'a str,
    /// The body to store at the next version and the one stored when nothing changed: a plan's renders, else `body`.
    pub(crate) render: &'a str,
    pub(crate) same: &'a str,
    /// A plan's sections, a jsonb array; `None` for another type.
    pub(crate) sections: Option<&'a str>,
    /// Per step, where a keyless step's heading takes its new key in `render`; `None` for another type.
    pub(crate) key_at: Option<Vec<Option<i32>>>,
    /// The steps as `tracker.sync_document` takes them, a jsonb array.
    pub(crate) steps: String,
    pub(crate) expected: i64,
    pub(crate) actor: &'a str,
    pub(crate) on_behalf_of: &'a str,
    pub(crate) model: &'a str,
    /// The priority and the area name a new step task gets; empty for none.
    pub(crate) priority: &'a str,
    pub(crate) area: &'a str,
    pub(crate) mentions: &'a Mentions,
}

/// What [`sync`] answers, one variant per status of `tracker.sync_document`.
#[derive(Debug, PartialEq)]
pub(crate) enum Synced {
    Ok(DocumentSynced),
    /// A user of the write is deleted.
    Purged(String),
    Gone,
    Pending,
    /// A structured plan in `in progress` or `done`.
    Approved,
    /// The body with its new step keys is over the cap.
    TooBig,
    /// The stored version.
    Stale(String),
    /// The live document types.
    DocType(String),
    Refused {
        what: Refusal,
        live: String,
    },
    /// The step id.
    Range(String),
    Obsolete(String),
    Behind(String),
    /// The message naming the key and the step id.
    Key(String),
    Unexpected(String),
}

pub(crate) async fn sync(pipe: &Pipe, write: &SyncWrite<'_>) -> Result<Synced, Error> {
    let sql = "SELECT out_status, out_detail, out_version, out_steps::text, out_obsoleted, out_kept \
               FROM tracker.sync_document($1::uuid, $2, $3, $4, $5, $6, $7, $8::jsonb, $9::integer[], $10::jsonb, $11, \
               $12::uuid, NULLIF($13, '')::uuid, $14, NULLIF($15, ''), NULLIF($16, ''), $17::text[], $18::bigint[], $19, \
               $20::text[]::uuid[], $21::text[])";
    let closed = CLOSED_STATES.to_vec();
    let rows = pipe
        .query(
            sql,
            &[
                (&write.project, Type::TEXT),
                (&write.slug, Type::TEXT),
                (&write.doc_type, Type::TEXT),
                (&write.title, Type::TEXT),
                (&write.body, Type::TEXT),
                (&write.render, Type::TEXT),
                (&write.same, Type::TEXT),
                (&write.sections, Type::TEXT),
                (&write.key_at, Type::INT4_ARRAY),
                (&write.steps, Type::TEXT),
                (&write.expected, Type::INT8),
                (&write.actor, Type::TEXT),
                (&write.on_behalf_of, Type::TEXT),
                (&write.model, Type::TEXT),
                (&write.priority, Type::TEXT),
                (&write.area, Type::TEXT),
                (&write.mentions.keys, Type::TEXT_ARRAY),
                (&write.mentions.ns, Type::INT8_ARRAY),
                (&write.mentions.scope.all, Type::BOOL),
                (&write.mentions.scope.readable, Type::TEXT_ARRAY),
                (&closed, Type::TEXT_ARRAY),
            ],
        )
        .await?;
    let Some(row) = rows.first() else {
        return Ok(Synced::Unexpected("no row".to_string()));
    };
    let status: String = row.get(0);
    let detail: String = row.get::<_, Option<String>>(1).unwrap_or_default();
    Ok(match status.as_str() {
        "ok" => {
            let steps: Option<String> = row.get(3);
            let Ok(steps) = serde_json::from_str::<Vec<StepTask>>(steps.as_deref().unwrap_or("[]")) else {
                return Ok(Synced::Unexpected("ok with malformed steps".to_string()));
            };
            Synced::Ok(DocumentSynced {
                version: row.get::<_, Option<i64>>(2).unwrap_or_default(),
                steps,
                obsoleted: row.get::<_, Option<Vec<String>>>(4).unwrap_or_default(),
                kept: row.get::<_, Option<Vec<String>>>(5).unwrap_or_default(),
            })
        }
        "purged" => Synced::Purged(detail),
        "gone" => Synced::Gone,
        "pending" => Synced::Pending,
        "approved" => Synced::Approved,
        "too-big" => Synced::TooBig,
        "stale" => Synced::Stale(detail),
        "doc-type" => Synced::DocType(detail),
        "range" => Synced::Range(detail),
        "obsolete" => Synced::Obsolete(detail),
        "behind" => Synced::Behind(detail),
        "key" => Synced::Key(detail),
        other => match refusal(other) {
            Some(what) => Synced::Refused { what, live: detail },
            None => Synced::Unexpected(status),
        },
    })
}

/// The slugs of the plan documents of `project`, in slug order.
pub(crate) async fn plan_slugs(pipe: &Pipe, project: &str) -> Result<Vec<String>, OpsError> {
    let sql = "SELECT slug FROM tracker.documents WHERE project_id = $1::uuid AND doc_type = $2 ORDER BY slug";
    let rows = pipe
        .query(sql, &[(&project, Type::TEXT), (&PLAN, Type::TEXT)])
        .await
        .map_err(internal)?;
    Ok(rows.iter().map(|row| row.get(0)).collect())
}

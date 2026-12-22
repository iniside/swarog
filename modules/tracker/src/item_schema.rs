//! The item tables and the item create. An item belongs to one project and its `n` comes from the
//! project row's `next_n`, bumped under that row's lock only after every check passed, so a refused
//! create takes no number. `on_behalf_of_deleted` marks an `on_behalf_of` the purge sweep
//! cleared, in `items` and in `item_history`. `item_history` keeps one row per version: the
//! writer (NULL for a deleted user or the purge sweep; NULL with `operator`, the operator's login,
//! for an operator's vocabulary remap), the reason and the field changes as
//! `{"field": [old, new]}`, a user only as an id under `owner`, `delegate`, `claimed_by` or
//! `claimed_for`. `decision_subject` is set exactly while the item is `needs-decision`. `search` is
//! the title and body under the `simple` text search configuration, which stems nothing.
//!
//! The create locks its project row `FOR NO KEY UPDATE`: it serializes the creates of the project
//! and waits for `tracker.delete_project`'s `FOR UPDATE`, while a link write in another project
//! that names an item here takes `FOR KEY SHARE` beside it, so two creates mentioning each other's
//! projects never deadlock. The item keys of its body become `mentions` links (`link_schema.rs`)
//! named in history row 1's changes as `"links": [null, added]`.
//!
//! A create on a milestone locks that milestone's row `FOR SHARE` right after the project row and before the
//! claimed item, the order of every milestone writer (users, project, milestone, items), and reads its state under
//! that lock: a concurrent close or delete either lands first and the create is refused, or waits and sees the
//! item. The link is `tracker.link_milestone`'s, named in row 1's changes as `"milestone": [null, ref]`.
//!
//! A create without `distinct_because` reads the project's open items close to its title after it
//! locks the project row, so of two creates of one title the second reads the first and answers it
//! as a candidate; the open states, the similarity threshold (set local to the create's transaction)
//! and the candidate cap are the caller's parameters. A create with one keeps the reason `create`
//! and writes it into history row 1's changes as `"distinct_because": [null, reason]`.
//!
//! A claim lease (`claims.rs`, `claim_schema.rs`) is `claim_token`, `claimed_by` and
//! `claim_expires_at`, set together and only while the item is `in-progress`; `claimed_for` and
//! `claim_model` are set only with them. A lease stays on the row after it lapses, until a claim takes
//! it over, its holder renews it or it is released. A create naming the token of an unlapsed claim
//! its actor holds on a readable item links the new item `discovered-from` that item; it locks that
//! item's project row `FOR KEY SHARE`, as a link write locks a far project, and the item `FOR SHARE`.

pub(crate) const ITEM_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS tracker.items (
    id           uuid        CONSTRAINT items_pkey PRIMARY KEY,
    project_id   uuid        NOT NULL REFERENCES tracker.projects (id) ON DELETE CASCADE,
    n            bigint      NOT NULL CONSTRAINT items_n_check CHECK (n > 0),
    title        text        NOT NULL CONSTRAINT items_title_check CHECK (octet_length(title) BETWEEN 1 AND 255),
    body         text        NOT NULL DEFAULT ''
                             CONSTRAINT items_body_check CHECK (octet_length(body) <= 65536),
    type         text        NOT NULL REFERENCES tracker.types (name),
    priority     text        REFERENCES tracker.priorities (name),
    flags        text[]      NOT NULL DEFAULT '{}' CONSTRAINT items_flags_check CHECK (cardinality(flags) <= 16),
    area_id      uuid        REFERENCES tracker.areas (id),
    state        text        NOT NULL DEFAULT 'open'
                             CONSTRAINT items_state_check CHECK (state IN ('open', 'in-progress', 'needs-decision',
                                 'needs-check', 'blocked', 'done', 'obsolete', 'duplicate')),
    owner        uuid,
    delegate     uuid,
    created_by   uuid,
    on_behalf_of uuid,
    on_behalf_of_deleted boolean NOT NULL DEFAULT false,
    model        text        NOT NULL DEFAULT '' CONSTRAINT items_model_check CHECK (octet_length(model) <= 64),
    version      bigint      NOT NULL DEFAULT 1,
    created_at   timestamptz NOT NULL DEFAULT now(),
    updated_at   timestamptz NOT NULL DEFAULT now(),
    decision_subject text,
    search       tsvector    GENERATED ALWAYS AS (to_tsvector('simple'::regconfig, title || ' ' || body)) STORED,
    claimed_by   uuid,
    claimed_for  uuid,
    claim_model  text        NOT NULL DEFAULT ''
                             CONSTRAINT items_claim_model_check CHECK (octet_length(claim_model) <= 64),
    claim_token  uuid,
    claim_expires_at timestamptz,
    CONSTRAINT items_decision_subject_check CHECK ((state = 'needs-decision') = (decision_subject IS NOT NULL)
        AND octet_length(decision_subject) BETWEEN 1 AND 1024),
    CONSTRAINT items_claim_check CHECK (
        (claim_token IS NULL) = (claimed_by IS NULL) AND (claim_token IS NULL) = (claim_expires_at IS NULL)
        AND (claim_token IS NULL OR state = 'in-progress')
        AND (claim_token IS NOT NULL OR (claimed_for IS NULL AND claim_model = '')))
);

CREATE TABLE IF NOT EXISTS tracker.item_history (
    item_id      uuid        NOT NULL REFERENCES tracker.items (id) ON DELETE CASCADE,
    version      bigint      NOT NULL,
    actor        uuid,
    on_behalf_of uuid,
    on_behalf_of_deleted boolean NOT NULL DEFAULT false,
    model        text        NOT NULL DEFAULT '',
    at           timestamptz NOT NULL DEFAULT now(),
    reason       text        NOT NULL,
    changes      jsonb       NOT NULL,
    operator     text,
    CONSTRAINT item_history_pkey PRIMARY KEY (item_id, version),
    CONSTRAINT item_history_operator_check CHECK (
        operator IS NULL OR (actor IS NULL AND octet_length(operator) BETWEEN 1 AND 128))
);

-- The one SQL statement of who reads a project's items, the twin of `service::readable`: a granted
-- public project, or the caller holds read globally (p_all) or on it (p_readable). A pending row is
-- readable only through a grant.
CREATE OR REPLACE FUNCTION tracker.project_readable(p_granted boolean, p_public boolean, p_id uuid, p_all boolean,
                                                    p_readable uuid[])
RETURNS boolean
LANGUAGE sql IMMUTABLE AS $$
    SELECT (p_granted AND p_public) OR p_all OR p_id = ANY(p_readable)
$$;

CREATE OR REPLACE FUNCTION tracker.utc_text(p_at timestamptz) RETURNS text
LANGUAGE sql STABLE AS $$
    SELECT to_char(p_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.US"Z"')
$$;

-- The item as every read and write answers it, its users as ids.
CREATE OR REPLACE FUNCTION tracker.item_columns(p_id uuid)
RETURNS TABLE(out_id text, out_title text, out_body text, out_type text, out_priority text, out_flags text[],
              out_area text, out_state text, out_owner text, out_delegate text, out_created_by text,
              out_on_behalf_of text, out_on_behalf_of_deleted boolean, out_model text, out_version bigint,
              out_created_at text, out_updated_at text, out_decision_subject text, out_claimed_by text,
              out_claimed_for text, out_claim_model text, out_claim_expires_at text)
LANGUAGE sql STABLE AS $$
    SELECT i.id::text, i.title, i.body, i.type, coalesce(i.priority, ''), i.flags, coalesce(i.area_id::text, ''),
           i.state, i.owner::text, i.delegate::text, i.created_by::text, i.on_behalf_of::text, i.on_behalf_of_deleted,
           i.model, i.version, tracker.utc_text(i.created_at), tracker.utc_text(i.updated_at),
           coalesce(i.decision_subject, ''), i.claimed_by::text, i.claimed_for::text, i.claim_model,
           coalesce(tracker.utc_text(i.claim_expires_at), '')
    FROM tracker.items i WHERE i.id = p_id
$$;

-- Locks every user of p_users ascending by hashtext and answers the first one, in array order,
-- that has a tombstone; NULL when none has.
CREATE OR REPLACE FUNCTION tracker.lock_users(p_users uuid[]) RETURNS uuid
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
    v_user uuid;
BEGIN
    FOR v_user IN
        SELECT u FROM (SELECT DISTINCT u FROM unnest(p_users) AS u WHERE u IS NOT NULL) stored
        ORDER BY hashtext(u::text), u
    LOOP
        PERFORM pg_advisory_xact_lock(1953655669, hashtext(v_user::text));
    END LOOP;
    SELECT u INTO v_user FROM unnest(p_users) WITH ORDINALITY AS a(u, o)
    WHERE EXISTS (SELECT 1 FROM tracker.purged_users WHERE user_id = a.u) ORDER BY o LIMIT 1;
    RETURN v_user;
END;
$$;

-- The first live-row check a NULL-for-unchecked value fails, with the live rows it may name;
-- no row when every one passes. Each live row it matched stays locked FOR SHARE.
CREATE OR REPLACE FUNCTION tracker.check_vocabulary(p_type text, p_priority text, p_flags text[], p_project uuid,
                                                    p_area uuid)
RETURNS TABLE(refusal text, live text)
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
    v_archived boolean;
BEGIN
    IF p_type IS NOT NULL THEN
        PERFORM 1 FROM tracker.types WHERE name = p_type AND NOT archived FOR SHARE;
        IF NOT FOUND THEN
            RETURN QUERY SELECT 'type'::text,
                (SELECT string_agg(name, ', ' ORDER BY position, name COLLATE "C") FROM tracker.types WHERE NOT archived);
            RETURN;
        END IF;
    END IF;
    IF p_priority IS NOT NULL THEN
        PERFORM 1 FROM tracker.priorities WHERE name = p_priority AND NOT archived FOR SHARE;
        IF NOT FOUND THEN
            RETURN QUERY SELECT 'priority'::text,
                (SELECT string_agg(name, ', ' ORDER BY position, name COLLATE "C") FROM tracker.priorities WHERE NOT archived);
            RETURN;
        END IF;
    END IF;
    IF p_flags IS NOT NULL AND (SELECT count(*) FROM (SELECT 1 FROM tracker.flags WHERE name = ANY(p_flags)
                                                       AND NOT archived FOR SHARE) matched) <> cardinality(p_flags) THEN
        RETURN QUERY SELECT 'flags'::text,
            (SELECT string_agg(name, ', ' ORDER BY position, name COLLATE "C") FROM tracker.flags WHERE NOT archived);
        RETURN;
    END IF;
    IF p_area IS NOT NULL THEN
        SELECT a.archived INTO v_archived FROM tracker.areas a WHERE a.id = p_area AND a.project_id = p_project FOR SHARE;
        IF NOT FOUND OR v_archived THEN
            RETURN QUERY SELECT CASE WHEN v_archived THEN 'area-archived' ELSE 'area' END,
                (SELECT string_agg(a.id::text || ' (' || a.name || ')', ', ' ORDER BY a.name COLLATE "C")
                 FROM tracker.areas a WHERE a.project_id = p_project AND NOT a.archived);
            RETURN;
        END IF;
    END IF;
END;
$$;

-- The history changes from p_old to p_new: `{"field": [old, new]}` for every field that differs.
CREATE OR REPLACE FUNCTION tracker.item_changes(p_old tracker.items, p_new tracker.items) RETURNS jsonb
LANGUAGE sql IMMUTABLE AS $$
    SELECT coalesce(jsonb_object_agg(f, jsonb_build_array(o, n)), '{}') FROM (VALUES
        ('title', to_jsonb(p_old.title), to_jsonb(p_new.title)),
        ('body', to_jsonb(p_old.body), to_jsonb(p_new.body)),
        ('type', to_jsonb(p_old.type), to_jsonb(p_new.type)),
        ('priority', to_jsonb(p_old.priority), to_jsonb(p_new.priority)),
        ('flags', to_jsonb(p_old.flags), to_jsonb(p_new.flags)),
        ('area', to_jsonb(p_old.area_id::text), to_jsonb(p_new.area_id::text)),
        ('state', to_jsonb(p_old.state), to_jsonb(p_new.state)),
        ('decision_subject', to_jsonb(p_old.decision_subject), to_jsonb(p_new.decision_subject)),
        ('owner', to_jsonb(p_old.owner::text), to_jsonb(p_new.owner::text)),
        ('delegate', to_jsonb(p_old.delegate::text), to_jsonb(p_new.delegate::text)),
        ('claimed_by', to_jsonb(p_old.claimed_by::text), to_jsonb(p_new.claimed_by::text)),
        ('claimed_for', to_jsonb(p_old.claimed_for::text), to_jsonb(p_new.claimed_for::text)),
        ('claim_model', to_jsonb(p_old.claim_model), to_jsonb(p_new.claim_model))
    ) AS c(f, o, n) WHERE o IS DISTINCT FROM n
$$;

-- The one rule of a live (unlapsed) claim lease: a token whose end is now or later. claim_item, the
-- token check of create_item and claim_store::ready all ask it. STABLE, not IMMUTABLE: it reads now().
CREATE OR REPLACE FUNCTION tracker.lease_live(p_token uuid, p_expires_at timestamptz) RETURNS boolean
LANGUAGE sql STABLE AS $$
    SELECT p_token IS NOT NULL AND coalesce(p_expires_at >= now(), false)
$$;

-- A new argument makes an overload, so the signature before p_milestone goes first.
DROP FUNCTION IF EXISTS tracker.create_item(uuid, text, text, text, text, text[], uuid, uuid, uuid, uuid, uuid, text, text,
                                            text[], real, integer, text[], bigint[], boolean, uuid[], uuid);

-- 'ok' answers the title of the item's milestone as its detail, NULL for none.
CREATE OR REPLACE FUNCTION tracker.create_item(
    p_project uuid, p_title text, p_body text, p_type text, p_priority text, p_flags text[], p_area uuid,
    p_owner uuid, p_delegate uuid, p_actor uuid, p_on_behalf_of uuid, p_model text, p_distinct_because text,
    p_closed text[], p_threshold real, p_limit integer, p_keys text[], p_ns bigint[], p_all boolean,
    p_readable uuid[], p_claim_token uuid, p_milestone uuid)
RETURNS TABLE(out_status text, out_detail text, out_id text, out_key text, out_at text, out_title text,
              out_state text, out_score real)
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
    v_user uuid;
    v_key text;
    v_granted boolean;
    v_refusal text;
    v_live text;
    v_n bigint;
    v_id uuid := gen_random_uuid();
    v_at timestamptz;
    v_links jsonb;
    v_claimed uuid;
    v_claimed_project uuid;
    v_milestone_state text;
    v_milestone jsonb;
BEGIN
    -- Of the users of the write the actor comes first, so a deleted caller is answered as such.
    v_user := tracker.lock_users(ARRAY[p_actor, p_on_behalf_of, p_owner, p_delegate]);
    IF v_user IS NOT NULL THEN
        RETURN QUERY SELECT 'purged'::text, v_user::text, NULL::text, NULL::text, NULL::text, NULL::text, NULL::text, NULL::real;
        RETURN;
    END IF;

    SELECT p.key, p.granted INTO v_key, v_granted FROM tracker.projects p WHERE p.id = p_project FOR NO KEY UPDATE;
    IF NOT FOUND THEN
        RETURN QUERY SELECT 'gone'::text, NULL::text, NULL::text, NULL::text, NULL::text, NULL::text, NULL::text, NULL::real;
        RETURN;
    END IF;
    IF NOT v_granted THEN
        RETURN QUERY SELECT 'pending'::text, NULL::text, NULL::text, NULL::text, NULL::text, NULL::text, NULL::text, NULL::real;
        RETURN;
    END IF;
    IF p_milestone IS NOT NULL THEN
        SELECT m.state INTO v_milestone_state FROM tracker.milestones m
        WHERE m.id = p_milestone AND m.project_id = p_project FOR SHARE;
        IF NOT FOUND OR v_milestone_state = 'closed' THEN
            RETURN QUERY SELECT CASE WHEN v_milestone_state = 'closed' THEN 'closed-milestone' ELSE 'gone-milestone' END,
                                NULL::text, NULL::text, NULL::text, NULL::text, NULL::text, NULL::text, NULL::real;
            RETURN;
        END IF;
    END IF;
    SELECT c.refusal, c.live INTO v_refusal, v_live FROM tracker.check_vocabulary(p_type, p_priority, p_flags, p_project, p_area) c;
    IF v_refusal IS NOT NULL THEN
        RETURN QUERY SELECT v_refusal, v_live, NULL::text, NULL::text, NULL::text, NULL::text, NULL::text, NULL::real;
        RETURN;
    END IF;
    IF p_claim_token IS NOT NULL THEN
        SELECT i.project_id INTO v_claimed_project FROM tracker.items i WHERE i.claim_token = p_claim_token;
        IF v_claimed_project IS NOT NULL THEN
            PERFORM 1 FROM tracker.projects WHERE id = v_claimed_project FOR KEY SHARE;
            SELECT i.id INTO v_claimed FROM tracker.items i JOIN tracker.projects p ON p.id = i.project_id
            WHERE i.claim_token = p_claim_token AND i.project_id = v_claimed_project AND i.claimed_by = p_actor
              AND tracker.lease_live(i.claim_token, i.claim_expires_at)
              AND tracker.project_readable(p.granted, p.public, p.id, p_all, p_readable)
            FOR SHARE OF i;
        END IF;
        IF v_claimed IS NULL THEN
            RETURN QUERY SELECT 'claim'::text, NULL::text, NULL::text, NULL::text, NULL::text, NULL::text, NULL::text,
                                NULL::real;
            RETURN;
        END IF;
    END IF;
    IF p_distinct_because IS NULL THEN
        -- Local to the create's transaction, so no database or role setting moves the threshold.
        PERFORM set_config('pg_trgm.similarity_threshold', p_threshold::text, true);
        RETURN QUERY SELECT 'similar'::text, NULL::text, NULL::text, v_key || '-' || i.n, NULL::text, i.title, i.state,
                            tracker.similarity(i.title, p_title)
            FROM tracker.items i
            WHERE i.project_id = p_project AND i.state <> ALL (p_closed)
              AND (i.title OPERATOR(tracker.%) p_title OR i.search @@ plainto_tsquery('simple'::regconfig, p_title))
            ORDER BY tracker.similarity(i.title, p_title) DESC, i.n
            LIMIT p_limit;
        IF FOUND THEN
            RETURN;
        END IF;
    END IF;

    UPDATE tracker.projects SET next_n = next_n + 1 WHERE id = p_project RETURNING next_n INTO v_n;
    INSERT INTO tracker.items (id, project_id, n, title, body, type, priority, flags, area_id, owner, delegate,
                               created_by, on_behalf_of, model)
    VALUES (v_id, p_project, v_n, p_title, p_body, p_type, p_priority, p_flags, p_area, p_owner, p_delegate,
            p_actor, p_on_behalf_of, p_model)
    RETURNING created_at INTO v_at;
    v_links := tracker.add_mentions(v_id, p_keys, p_ns, p_all, p_readable, NULL, p_actor, p_on_behalf_of, p_model);
    IF v_claimed IS NOT NULL THEN
        INSERT INTO tracker.links (id, from_kind, from_id, kind, to_kind, to_id, source, created_by, on_behalf_of, model)
        VALUES (gen_random_uuid(), 'item', v_id::text, 'discovered-from', 'item', v_claimed::text, 'discovered', p_actor,
                p_on_behalf_of, p_model);
        v_links := coalesce(v_links, '[]'::jsonb)
            || jsonb_build_array(tracker.link_entry('discovered-from', 'item', v_claimed::text, 'discovered', NULL));
    END IF;
    IF p_milestone IS NOT NULL THEN
        v_milestone := tracker.link_milestone(v_id, p_milestone, 'manual', p_actor, p_on_behalf_of, p_model);
    END IF;
    INSERT INTO tracker.item_history (item_id, version, actor, on_behalf_of, model, at, reason, changes)
    VALUES (v_id, 1, p_actor, p_on_behalf_of, p_model, v_at, 'create', jsonb_build_object(
        'title', jsonb_build_array(NULL::text, p_title),
        'body', jsonb_build_array(NULL::text, p_body),
        'type', jsonb_build_array(NULL::text, p_type),
        'priority', jsonb_build_array(NULL::text, p_priority),
        'flags', jsonb_build_array(NULL::text, to_jsonb(p_flags)),
        'area', jsonb_build_array(NULL::text, p_area::text),
        'state', jsonb_build_array(NULL::text, 'open'),
        'owner', jsonb_build_array(NULL::text, p_owner::text),
        'delegate', jsonb_build_array(NULL::text, p_delegate::text))
        || CASE WHEN p_distinct_because IS NULL THEN '{}'::jsonb
                ELSE jsonb_build_object('distinct_because', jsonb_build_array(NULL::text, p_distinct_because)) END
        || CASE WHEN v_links IS NULL THEN '{}'::jsonb
                ELSE jsonb_build_object('links', jsonb_build_array(NULL::jsonb, v_links)) END
        || CASE WHEN v_milestone IS NULL THEN '{}'::jsonb
                ELSE jsonb_build_object('milestone', jsonb_build_array(NULL::jsonb, v_milestone)) END);
    RETURN QUERY SELECT 'ok'::text, v_milestone ->> 'title', v_id::text, v_key || '-' || v_n, tracker.utc_text(v_at), NULL::text,
                        NULL::text, NULL::real;
END;
$$;
"#;

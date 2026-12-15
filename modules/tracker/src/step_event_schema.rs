//! The step log: one `tracker.step_events` row per logged `tracker step` command on a task item and its scope
//! extensions in `tracker.step_extensions`, written together by `tracker.record_step_event`. Neither touches the
//! item's version or history. A NULL `actor` is a purged user. The CHECKs repeat `trackerapi`'s caps; the detail
//! cap is checked on the compact JSON before the write, since jsonb's own text differs in length.

pub(crate) const STEP_EVENT_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS tracker.step_events (
    id           bigint      GENERATED ALWAYS AS IDENTITY CONSTRAINT step_events_pkey PRIMARY KEY,
    item_id      uuid        NOT NULL REFERENCES tracker.items (id) ON DELETE CASCADE,
    command      text        NOT NULL CONSTRAINT step_events_command_check CHECK (command IN
                                 ('start', 'submit', 'finish', 'status')),
    exit_code    integer     NOT NULL CONSTRAINT step_events_exit_code_check CHECK (exit_code BETWEEN 0 AND 255),
    state        text        NOT NULL DEFAULT '' CONSTRAINT step_events_state_check CHECK (octet_length(state) <= 64),
    detail       jsonb       NOT NULL DEFAULT '{}'
                             CONSTRAINT step_events_detail_check CHECK (jsonb_typeof(detail) = 'object'),
    actor        uuid,
    on_behalf_of uuid,
    on_behalf_of_deleted boolean NOT NULL DEFAULT false,
    model        text        NOT NULL DEFAULT '' CONSTRAINT step_events_model_check CHECK (octet_length(model) <= 64),
    at           timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS tracker.step_extensions (
    id       bigint      GENERATED ALWAYS AS IDENTITY CONSTRAINT step_extensions_pkey PRIMARY KEY,
    event_id bigint      NOT NULL REFERENCES tracker.step_events (id) ON DELETE CASCADE,
    item_id  uuid        NOT NULL REFERENCES tracker.items (id) ON DELETE CASCADE,
    kind     text        NOT NULL CONSTRAINT step_extensions_kind_check CHECK (kind IN ('path', 'area')),
    value    text        NOT NULL CONSTRAINT step_extensions_value_check CHECK (octet_length(value) BETWEEN 1 AND 512),
    why      text        NOT NULL CONSTRAINT step_extensions_why_check CHECK (octet_length(why) BETWEEN 1 AND 1024),
    at       timestamptz NOT NULL DEFAULT now()
);

-- The users, then the item row FOR UPDATE (the system order: users before items), which orders an item's events
-- so a higher id is a later event; 'gone' for no such item. The event and its extensions commit together.
CREATE OR REPLACE FUNCTION tracker.record_step_event(
    p_item uuid, p_actor uuid, p_on_behalf_of uuid, p_model text, p_command text, p_exit_code integer, p_state text,
    p_detail jsonb, p_kinds text[], p_values text[], p_whys text[])
RETURNS TABLE(out_status text, out_detail text, out_id bigint, out_at text)
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
    v_user uuid;
    v_id bigint;
    v_at timestamptz := now();
BEGIN
    v_user := tracker.lock_users(ARRAY[p_actor, p_on_behalf_of]);
    IF v_user IS NOT NULL THEN
        RETURN QUERY SELECT 'purged'::text, v_user::text, NULL::bigint, NULL::text;
        RETURN;
    END IF;
    PERFORM 1 FROM tracker.items WHERE id = p_item FOR UPDATE;
    IF NOT FOUND THEN
        RETURN QUERY SELECT 'gone'::text, NULL::text, NULL::bigint, NULL::text;
        RETURN;
    END IF;
    INSERT INTO tracker.step_events (item_id, command, exit_code, state, detail, actor, on_behalf_of, model, at)
    VALUES (p_item, p_command, p_exit_code, p_state, p_detail, p_actor, p_on_behalf_of, p_model, v_at)
    RETURNING id INTO v_id;
    INSERT INTO tracker.step_extensions (event_id, item_id, kind, value, why, at)
    SELECT v_id, p_item, e.kind, e.value, e.why, v_at
    FROM unnest(p_kinds, p_values, p_whys) WITH ORDINALITY AS e(kind, value, why, ord) ORDER BY e.ord;
    RETURN QUERY SELECT 'ok'::text, NULL::text, v_id, tracker.utc_text(v_at);
END;
$$;"#;

//! The parcels a carrier is asked about, their events, and the functions that write them. An order has at most one
//! parcel that is not replaced: a corrected number replaces it. While `next_ask_at` is set the carrier is still asked;
//! it is NULL once the way ended or nobody needs to know more, and nothing is stored after that. The functions take the
//! user's lock, the shipment and the parcel, in this order.

pub(crate) const PARCELS_DDL: &str = r#"
-- `state` is that of the events, NULL before the first one with a state, and `state_at` the carrier's time of it.
-- `answered_at` and `number_known` are of the carrier's last answer, `last_error` and `last_error_at` of a question
-- after it that had none. `attempts` counts the questions since that answer. `doubted_at` is set when an event shows
-- that the number is of somebody else's parcel, `gave_up_at` when the carrier told no end in time, `seen_at` and
-- `seen_by` when an operator took the parcel off the list of what needs attention.
CREATE TABLE IF NOT EXISTS shipping.parcels (
	id            text        CONSTRAINT parcels_pkey PRIMARY KEY DEFAULT gen_random_uuid()::text,
	order_id      text        NOT NULL REFERENCES shipping.shipments (order_id),
	tracking      text        NOT NULL CHECK (octet_length(tracking) BETWEEN 1 AND 128),
	carrier       text        NOT NULL CHECK (octet_length(carrier) BETWEEN 1 AND 64),
	state         text        CHECK (state IN ('registered', 'accepted', 'in_transit', 'out_for_delivery',
	                          'ready_to_collect', 'delivered', 'attempt_failed', 'returning', 'returned')),
	state_at      timestamptz,
	estimated_at  timestamptz,
	page_url      text,
	answered_at   timestamptz,
	number_known  boolean,
	last_error    text,
	last_error_at timestamptz,
	attempts      integer     NOT NULL DEFAULT 0,
	generation    integer     NOT NULL DEFAULT 0,
	next_ask_at   timestamptz DEFAULT now(),
	doubted_at    timestamptz,
	gave_up_at    timestamptz,
	seen_at       timestamptz,
	seen_by       text,
	replaced_at   timestamptz,
	created_at    timestamptz NOT NULL DEFAULT now(),
	updated_at    timestamptz NOT NULL DEFAULT now()
);

-- `seq` is the order in which we learned of the events; it decides between events of one moment. `state` is NULL for
-- a word of the carrier that has none.
CREATE TABLE IF NOT EXISTS shipping.parcel_events (
	parcel_id   text        NOT NULL REFERENCES shipping.parcels (id) ON DELETE CASCADE,
	event_key   text        NOT NULL CHECK (octet_length(event_key) BETWEEN 1 AND 128),
	seq         bigint      NOT NULL,
	happened_at timestamptz NOT NULL,
	state       text        CHECK (state IN ('registered', 'accepted', 'in_transit', 'out_for_delivery',
	                        'ready_to_collect', 'delivered', 'attempt_failed', 'returning', 'returned')),
	word        text        NOT NULL,
	place       text        NOT NULL,
	created_at  timestamptz NOT NULL DEFAULT now(),
	CONSTRAINT parcel_events_pkey PRIMARY KEY (parcel_id, event_key)
);

-- Gives a shipped order with a number its parcel and answers the parcel's id; NULL when it gets none: not shipped,
-- no number (white space, as Rust's `trim` knows it, is none), the whole payment given back, or a deleted user. A
-- parcel of another number is replaced in any case. The caller holds the user's lock and the shipment.
CREATE OR REPLACE FUNCTION shipping.make_parcel(p_order text, p_carrier text) RETURNS text
LANGUAGE plpgsql VOLATILE AS $fn$
DECLARE
	v_white    CONSTANT text := U&' \0009\000a\000b\000c\000d\0085\00a0\1680\2000\2001\2002\2003\2004\2005'
		|| U&'\2006\2007\2008\2009\200a\2028\2029\202f\205f\3000';
	v_tracking text;
	v_wanted   boolean;
	v_id       text;
BEGIN
	SELECT s.tracking,
	       s.status = 'shipped' AND btrim(s.tracking, v_white) <> ''
	       AND NOT EXISTS (SELECT 1 FROM shipping.purged_users u WHERE u.user_id = s.user_id)
	       AND NOT EXISTS (SELECT 1 FROM shipping.order_facts f WHERE f.order_id = p_order AND f.refunded_at IS NOT NULL)
	  INTO v_tracking, v_wanted FROM shipping.shipments s WHERE s.order_id = p_order;
	UPDATE shipping.parcels p SET replaced_at = now(), next_ask_at = NULL, updated_at = now()
	 WHERE p.order_id = p_order AND p.replaced_at IS NULL AND p.tracking <> v_tracking;
	IF v_wanted IS NOT TRUE THEN
		RETURN NULL;
	END IF;
	INSERT INTO shipping.parcels (order_id, tracking, carrier) VALUES (p_order, v_tracking, p_carrier)
	ON CONFLICT (order_id) WHERE replaced_at IS NULL DO NOTHING RETURNING id INTO v_id;
	IF v_id IS NULL THEN
		SELECT p.id INTO v_id FROM shipping.parcels p WHERE p.order_id = p_order AND p.replaced_at IS NULL;
	END IF;
	RETURN v_id;
END
$fn$;

-- Stores what the carrier told under the lease `p_generation`: `outcome` is 'stored', with the parcel's state and
-- whether it is believed, or why nothing was. 'lost': the parcel is replaced, ended or another worker's. 'user_gone':
-- the user is deleted. 'closed': the shipment is not shipped any more or has another number, or the whole payment was
-- given back; after these two the carrier is asked no more. The locks last until the caller's transaction ends, so what
-- it does with a stored state is still true of the shipment.
CREATE OR REPLACE FUNCTION shipping.store_parcel_answer(
	p_parcel text, p_generation integer, p_known boolean, p_wait double precision, p_estimate bigint, p_page text,
	p_key text[], p_at bigint[], p_state text[], p_word text[], p_place text[],
	OUT outcome text, OUT now_state text, OUT believed boolean
)
LANGUAGE plpgsql VOLATILE AS $fn$
DECLARE
	v_order    text;
	v_user     text;
	v_gone     boolean;
	v_status   text;
	v_number   text;
	v_tracking text;
	v_state_at timestamptz;
	v_doubted  boolean;
BEGIN
	SELECT p.order_id, s.user_id INTO v_order, v_user
	  FROM shipping.parcels p JOIN shipping.shipments s ON s.order_id = p.order_id WHERE p.id = p_parcel;
	IF NOT FOUND THEN
		outcome := 'lost';
		RETURN;
	END IF;
	-- The lock of `service::lock_user`.
	PERFORM pg_advisory_xact_lock(hashtextextended('shipping.user/' || v_user, 0));
	v_gone := EXISTS (SELECT 1 FROM shipping.purged_users u WHERE u.user_id = v_user);
	SELECT s.status, s.tracking INTO v_status, v_number FROM shipping.shipments s WHERE s.order_id = v_order FOR UPDATE;
	SELECT p.tracking INTO v_tracking FROM shipping.parcels p
	 WHERE p.id = p_parcel AND p.generation = p_generation AND p.next_ask_at IS NOT NULL FOR UPDATE;
	IF NOT FOUND THEN
		outcome := 'lost';
		RETURN;
	END IF;
	IF v_gone OR v_status <> 'shipped' OR v_number <> v_tracking OR EXISTS (
	       SELECT 1 FROM shipping.order_facts f WHERE f.order_id = v_order AND f.refunded_at IS NOT NULL) THEN
		UPDATE shipping.parcels p
		   SET next_ask_at = NULL, replaced_at = CASE WHEN v_number <> v_tracking THEN now() END, updated_at = now()
		 WHERE p.id = p_parcel;
		outcome := CASE WHEN v_gone THEN 'user_gone' ELSE 'closed' END;
		RETURN;
	END IF;

	INSERT INTO shipping.parcel_events (parcel_id, event_key, seq, happened_at, state, word, place)
	SELECT p_parcel, u.key, u.ord + COALESCE((SELECT max(e.seq) FROM shipping.parcel_events e WHERE e.parcel_id = p_parcel), 0),
	       to_timestamp(0) + u.at * interval '1 microsecond', u.state, u.word, u.place
	  FROM unnest(p_key, p_at, p_state, p_word, p_place) WITH ORDINALITY AS u(key, at, state, word, place, ord)
	 ORDER BY u.ord
	ON CONFLICT (parcel_id, event_key) DO NOTHING;

	-- The first end counts, whatever the carrier tells of later; else the newest event does.
	SELECT e.state, e.happened_at INTO now_state, v_state_at
	  FROM shipping.parcel_events e WHERE e.parcel_id = p_parcel AND e.state IS NOT NULL
	 ORDER BY e.state IN ('delivered', 'returned') DESC,
	          CASE WHEN e.state IN ('delivered', 'returned') THEN e.happened_at END, e.happened_at DESC, e.seq DESC
	 LIMIT 1;
	-- A number typed by mistake can be of a parcel that was on its way before ours; ours could be registered earlier.
	v_doubted := EXISTS (
		SELECT 1 FROM shipping.parcel_events e
		 WHERE e.parcel_id = p_parcel AND e.state IS DISTINCT FROM 'registered'
		   AND e.happened_at < (SELECT min(r.created_at) FROM shipping.status_records r
		                         WHERE r.order_id = v_order AND r.status = 'shipped') - interval '1 day');
	UPDATE shipping.parcels p
	   SET state = now_state, state_at = v_state_at,
	       estimated_at = CASE WHEN p_known THEN to_timestamp(0) + p_estimate * interval '1 microsecond' ELSE p.estimated_at END,
	       page_url = CASE WHEN p_known THEN p_page ELSE p.page_url END,
	       answered_at = now(), number_known = p_known, last_error = NULL, last_error_at = NULL, attempts = 0,
	       doubted_at = CASE WHEN v_doubted THEN now() END,
	       next_ask_at = CASE WHEN v_doubted OR now_state IN ('delivered', 'returned') THEN NULL
	                          ELSE now() + make_interval(secs => p_wait) END,
	       updated_at = now()
	 WHERE p.id = p_parcel;
	outcome := 'stored';
	believed := NOT v_doubted;
END
$fn$;
"#;

//! The tables of returns and the functions that write them. Every change of a return's state adds a row to
//! `return_changes`, numbered by `returns.changes`. What a person wrote with a change is in `return_texts`, which
//! the purge of a deleted user empties; the rest of a return stays.

pub(crate) const RETURNS_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS shipping.returns (
	id             text        CONSTRAINT returns_pkey PRIMARY KEY DEFAULT gen_random_uuid()::text,
	order_id       text        NOT NULL REFERENCES shipping.shipments (order_id),
	user_id        text        NOT NULL,
	state          text        NOT NULL DEFAULT 'requested' CHECK (state IN ('requested', 'accepted', 'received',
	                           'refund_asked', 'refunded', 'rejected', 'withdrawn', 'closed', 'stopped')),
	reason         text        NOT NULL CHECK (octet_length(reason) BETWEEN 1 AND 32),
	currency       text        NOT NULL,
	delivery_price bigint      NOT NULL CHECK (delivery_price >= 0),
	changes        integer     NOT NULL DEFAULT 1,
	created_at     timestamptz NOT NULL DEFAULT now(),
	updated_at     timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS shipping.return_lines (
	return_id  text    NOT NULL REFERENCES shipping.returns (id),
	line_index integer NOT NULL,
	quantity   bigint  NOT NULL CHECK (quantity > 0),
	unit_price bigint  NOT NULL CHECK (unit_price >= 0),
	title      text    NOT NULL,
	CONSTRAINT return_lines_pkey PRIMARY KEY (return_id, line_index)
);

-- `operator` names the one who made an operator's change, `cause` what led to a change nobody pressed: 'refund' or
-- 'chargeback' of the whole payment, 'given_back' where only `order_facts` told of it, or 'refund_made',
-- 'refund_failed' or 'refund_refused' of the return's own refund.
CREATE TABLE IF NOT EXISTS shipping.return_changes (
	return_id text        NOT NULL REFERENCES shipping.returns (id),
	seq       integer     NOT NULL,
	state     text        NOT NULL,
	made_by   text        NOT NULL CHECK (made_by IN ('customer', 'operator', 'store')),
	operator  text,
	cause     text,
	at        timestamptz NOT NULL DEFAULT now(),
	CONSTRAINT return_changes_pkey PRIMARY KEY (return_id, seq)
);

CREATE TABLE IF NOT EXISTS shipping.return_texts (
	return_id text    NOT NULL,
	seq       integer NOT NULL,
	text      text    NOT NULL,
	CONSTRAINT return_texts_pkey PRIMARY KEY (return_id, seq),
	CONSTRAINT return_texts_change_fkey FOREIGN KEY (return_id, seq) REFERENCES shipping.return_changes (return_id, seq)
);

-- One row per press of the refund. `asking` until store gives a definite answer under `request_key`; `last_answer`
-- is store's own word for it, or 'given_back' for one that store was never asked for.
CREATE TABLE IF NOT EXISTS shipping.return_refunds (
	return_id       text        NOT NULL REFERENCES shipping.returns (id),
	press           integer     NOT NULL CHECK (press > 0),
	request_key     text        NOT NULL CONSTRAINT return_refunds_request_key UNIQUE
	                            CHECK (octet_length(request_key) BETWEEN 1 AND 128),
	lines_amount    bigint      NOT NULL CHECK (lines_amount >= 0),
	delivery_amount bigint      NOT NULL CHECK (delivery_amount >= 0),
	state           text        NOT NULL DEFAULT 'asking'
	                            CHECK (state IN ('asking', 'asked', 'made', 'failed', 'refused', 'parked')),
	refund_id       text,
	last_answer     text,
	attempts        integer     NOT NULL DEFAULT 0,
	generation      integer     NOT NULL DEFAULT 0,
	next_attempt_at timestamptz NOT NULL DEFAULT now(),
	last_error      text,
	created_at      timestamptz NOT NULL DEFAULT now(),
	updated_at      timestamptz NOT NULL DEFAULT now(),
	CONSTRAINT return_refunds_pkey PRIMARY KEY (return_id, press)
);

CREATE TABLE IF NOT EXISTS shipping.return_refund_lines (
	return_id  text    NOT NULL,
	press      integer NOT NULL,
	line_index integer NOT NULL,
	quantity   bigint  NOT NULL CHECK (quantity > 0),
	CONSTRAINT return_refund_lines_pkey PRIMARY KEY (return_id, press, line_index),
	CONSTRAINT return_refund_lines_press_fkey FOREIGN KEY (return_id, press)
		REFERENCES shipping.return_refunds (return_id, press)
);

-- What of a refund goes to the gift card of the order, as store last told it. Of a failed refund it stays there.
CREATE TABLE IF NOT EXISTS shipping.return_refund_card_shares (
	return_id       text    NOT NULL,
	press           integer NOT NULL,
	lines_amount    bigint  NOT NULL CHECK (lines_amount >= 0),
	delivery_amount bigint  NOT NULL CHECK (delivery_amount >= 0),
	CONSTRAINT return_refund_card_shares_pkey PRIMARY KEY (return_id, press),
	CONSTRAINT return_refund_card_shares_press_fkey FOREIGN KEY (return_id, press)
		REFERENCES shipping.return_refunds (return_id, press)
);

-- What the failed refunds of a return left on a gift card; zeros without any.
CREATE OR REPLACE FUNCTION shipping.left_on_card(p_return text, OUT lines_amount bigint, OUT delivery_amount bigint)
LANGUAGE sql STABLE AS $fn$
	SELECT COALESCE(sum(s.lines_amount), 0)::bigint, COALESCE(sum(s.delivery_amount), 0)::bigint
	  FROM shipping.return_refund_card_shares s
	  JOIN shipping.return_refunds x ON x.return_id = s.return_id AND x.press = s.press
	 WHERE s.return_id = p_return AND x.state = 'failed'
$fn$;

-- What the customer has back for a return; NULL while it is nothing.
CREATE OR REPLACE FUNCTION shipping.given_back(p_return text) RETURNS bigint
LANGUAGE sql STABLE AS $fn$
	SELECT NULLIF(k.lines_amount + k.delivery_amount + COALESCE((
	       SELECT sum(x.lines_amount + x.delivery_amount) FROM shipping.return_refunds x
	        WHERE x.return_id = p_return AND x.state = 'made'), 0), 0)::bigint
	  FROM shipping.left_on_card(p_return) k
$fn$;

-- The last day in UTC to ask for a return, counted from the first 'delivered' record; NULL without one.
CREATE OR REPLACE FUNCTION shipping.return_last_day(p_order text, p_days integer) RETURNS date
LANGUAGE sql STABLE AS $fn$
	SELECT (min(r.created_at) AT TIME ZONE 'UTC')::date + p_days
	  FROM shipping.status_records r WHERE r.order_id = p_order AND r.status = 'delivered'
$fn$;

CREATE OR REPLACE FUNCTION shipping.has_open_return(p_order text) RETURNS boolean
LANGUAGE sql STABLE AS $fn$
	SELECT EXISTS (SELECT 1 FROM shipping.returns r
	                WHERE r.order_id = p_order AND r.state IN ('requested', 'accepted', 'received', 'refund_asked'))
$fn$;

-- The pieces of an order that another return cannot take.
CREATE OR REPLACE FUNCTION shipping.held_pieces(p_order text) RETURNS TABLE (line_index integer, quantity bigint)
LANGUAGE sql STABLE AS $fn$
	SELECT l.line_index, sum(l.quantity)::bigint
	  FROM shipping.returns r JOIN shipping.return_lines l ON l.return_id = r.id
	 WHERE r.order_id = p_order AND r.state NOT IN ('rejected', 'withdrawn', 'closed')
	 GROUP BY l.line_index
$fn$;

-- A return as its customer reads it, the JSON of `shippingapi::OrderReturn`. A refund that store refused moved no
-- money and is the operator's to put right, so its press, with the text, and the refusal are left out.
CREATE OR REPLACE FUNCTION shipping.return_doc(p_return text) RETURNS jsonb
LANGUAGE sql STABLE AS $fn$
	SELECT jsonb_build_object(
	       'id', r.id, 'order_id', r.order_id, 'state', r.state, 'reason', r.reason,
	       'refunded', shipping.given_back(r.id),
	       'opened_by_shop', EXISTS (SELECT 1 FROM shipping.return_changes c
	                                  WHERE c.return_id = r.id AND c.seq = 1 AND c.made_by = 'operator'),
	       'lines', (SELECT jsonb_agg(jsonb_build_object('index', l.line_index, 'quantity', l.quantity) ORDER BY l.line_index)
	                   FROM shipping.return_lines l WHERE l.return_id = r.id),
	       'changes', (SELECT jsonb_agg(jsonb_build_object(
	                              'state', c.state,
	                              'at', to_char(c.at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.US"Z"'),
	                              'text', t.text) ORDER BY c.seq)
	                     FROM shipping.return_changes c
	                     LEFT JOIN shipping.return_texts t ON t.return_id = c.return_id AND t.seq = c.seq
	                    WHERE c.return_id = r.id
	                      AND NOT (c.state = 'received' AND c.cause IS NOT DISTINCT FROM 'refund_refused')
	                      AND NOT (c.state = 'refund_asked' AND EXISTS (
	                          SELECT 1 FROM shipping.return_changes n
	                           WHERE n.return_id = c.return_id AND n.seq = c.seq + 1
	                             AND n.state = 'received' AND n.cause = 'refund_refused'))))
	  FROM shipping.returns r WHERE r.id = p_return
$fn$;

-- Opens a return, or tells in `outcome` why not. The caller has checked that the order is the user's and knows
-- what was bought. A `p_operator` opens it for the customer, without the last day and the daily limit.
CREATE OR REPLACE FUNCTION shipping.ask_return(
	p_user text, p_order text, p_operator text, p_days integer, p_per_day bigint, p_reason text, p_note text,
	p_currency text, p_delivery_price bigint,
	p_idx integer[], p_quantity bigint[], p_bought bigint[], p_price bigint[], p_title text[],
	OUT outcome text, OUT doc text
)
LANGUAGE plpgsql VOLATILE AS $fn$
DECLARE
	v_id       text;
	v_last_day date;
	v_refunded boolean;
	v_by       text := CASE WHEN p_operator IS NULL THEN 'customer' ELSE 'operator' END;
BEGIN
	-- The lock of `service::lock_user`: no tombstone is planted while a note is being stored.
	PERFORM pg_advisory_xact_lock(hashtextextended('shipping.user/' || p_user, 0));
	IF EXISTS (SELECT 1 FROM shipping.purged_users u WHERE u.user_id = p_user) THEN
		outcome := 'no_order';
		RETURN;
	END IF;
	v_last_day := shipping.return_last_day(p_order, p_days);
	IF v_last_day IS NULL THEN
		outcome := 'not_delivered';
		RETURN;
	END IF;

	-- The order's lock, which the refund event takes too. What it guards is read by later statements: one
	-- statement would read on a snapshot older than the lock.
	INSERT INTO shipping.order_facts AS f (order_id) VALUES (p_order)
	ON CONFLICT (order_id) DO UPDATE SET order_id = EXCLUDED.order_id
	RETURNING f.refunded_at IS NOT NULL INTO v_refunded;
	IF v_refunded THEN
		outcome := 'refunded';
		RETURN;
	END IF;
	IF p_operator IS NULL AND (now() AT TIME ZONE 'UTC')::date > v_last_day THEN
		outcome := 'late';
		RETURN;
	END IF;
	IF shipping.has_open_return(p_order) THEN
		outcome := 'open';
		RETURN;
	END IF;
	IF p_operator IS NULL AND p_per_day <= (
	       SELECT count(*) FROM shipping.returns r
	         JOIN shipping.return_changes c ON c.return_id = r.id AND c.seq = 1 AND c.made_by = 'customer'
	        WHERE r.order_id = p_order AND r.created_at > now() - interval '24 hours') THEN
		outcome := 'daily';
		RETURN;
	END IF;
	IF EXISTS (SELECT 1 FROM unnest(p_idx, p_quantity, p_bought) AS u(idx, qty, bought)
	             LEFT JOIN shipping.held_pieces(p_order) h ON h.line_index = u.idx
	            WHERE u.qty > u.bought - COALESCE(h.quantity, 0)) THEN
		outcome := 'pieces';
		RETURN;
	END IF;

	INSERT INTO shipping.returns AS r (order_id, user_id, reason, currency, delivery_price)
	VALUES (p_order, p_user, p_reason, p_currency, p_delivery_price) RETURNING r.id INTO v_id;
	INSERT INTO shipping.return_lines (return_id, line_index, quantity, unit_price, title)
	SELECT v_id, u.idx, u.qty, u.price, u.title
	  FROM unnest(p_idx, p_quantity, p_price, p_title) AS u(idx, qty, price, title);
	INSERT INTO shipping.return_changes (return_id, seq, state, made_by, operator)
	VALUES (v_id, 1, 'requested', v_by, p_operator);
	IF p_note IS NOT NULL THEN
		INSERT INTO shipping.return_texts (return_id, seq, text) VALUES (v_id, 1, p_note);
	END IF;
	outcome := 'opened';
	doc := shipping.return_doc(v_id)::text;
END
$fn$;

-- Withdraws a return that is still `requested` and answers it as it stands after that; NULL when the user has no
-- such return or is deleted.
CREATE OR REPLACE FUNCTION shipping.withdraw_return(p_user text, p_return text) RETURNS text
LANGUAGE plpgsql VOLATILE AS $fn$
DECLARE
	v_seq integer;
BEGIN
	IF EXISTS (SELECT 1 FROM shipping.purged_users u WHERE u.user_id = p_user) THEN
		RETURN NULL;
	END IF;
	UPDATE shipping.returns r SET state = 'withdrawn', changes = r.changes + 1, updated_at = now()
	 WHERE r.id = p_return AND r.user_id = p_user AND r.state = 'requested' RETURNING r.changes INTO v_seq;
	IF FOUND THEN
		INSERT INTO shipping.return_changes (return_id, seq, state, made_by)
		VALUES (p_return, v_seq, 'withdrawn', 'customer');
	END IF;
	RETURN (SELECT shipping.return_doc(r.id)::text FROM shipping.returns r
	         WHERE r.id = p_return AND r.user_id = p_user);
END
$fn$;

-- Stops the open returns of an order whose whole payment was given back. A refund already asked for keeps its row:
-- its worker still learns what store made of it. The caller holds the order's row in `order_facts`.
CREATE OR REPLACE FUNCTION shipping.stop_open_returns(p_order text, p_cause text) RETURNS void
LANGUAGE sql VOLATILE AS $fn$
	WITH stopped AS (
		UPDATE shipping.returns SET state = 'stopped', changes = changes + 1, updated_at = now()
		 WHERE order_id = p_order AND state IN ('requested', 'accepted', 'received', 'refund_asked')
		 RETURNING id, changes
	)
	INSERT INTO shipping.return_changes (return_id, seq, state, made_by, cause)
	SELECT id, changes, 'stopped', 'store', p_cause FROM stopped
$fn$;

-- Moves a return to `p_to` for an operator who saw it in `p_from` after `p_seen` changes. `outcome` is 'moved', or
-- why it was not: 'missing', 'stale' when it changed since, 'text' when `p_needs_text` and none is given, 'stopped'
-- when the whole payment was given back. The text of a deleted user's return is not kept, nor asked for.
CREATE OR REPLACE FUNCTION shipping.move_return(
	p_return text, p_seen integer, p_from text, p_to text, p_operator text, p_needs_text boolean, p_text text,
	OUT outcome text, OUT now_changes integer, OUT user_gone boolean
)
LANGUAGE plpgsql VOLATILE AS $fn$
DECLARE
	v_user     text;
	v_order    text;
	v_state    text;
	v_refunded boolean;
BEGIN
	SELECT r.user_id, r.order_id INTO v_user, v_order FROM shipping.returns r WHERE r.id = p_return;
	IF NOT FOUND THEN
		outcome := 'missing';
		RETURN;
	END IF;
	-- The locks of `shipping.ask_return`, in its order.
	PERFORM pg_advisory_xact_lock(hashtextextended('shipping.user/' || v_user, 0));
	user_gone := EXISTS (SELECT 1 FROM shipping.purged_users u WHERE u.user_id = v_user);
	INSERT INTO shipping.order_facts AS f (order_id) VALUES (v_order)
	ON CONFLICT (order_id) DO UPDATE SET order_id = EXCLUDED.order_id
	RETURNING f.refunded_at IS NOT NULL INTO v_refunded;
	IF v_refunded THEN
		PERFORM shipping.stop_open_returns(v_order, 'given_back');
	END IF;
	SELECT r.state, r.changes INTO v_state, now_changes FROM shipping.returns r WHERE r.id = p_return FOR UPDATE;
	IF v_refunded AND v_state = 'stopped' THEN
		outcome := 'stopped';
		RETURN;
	END IF;
	IF v_state <> p_from OR now_changes <> p_seen THEN
		outcome := 'stale';
		RETURN;
	END IF;
	IF p_needs_text AND p_text IS NULL AND NOT user_gone THEN
		outcome := 'text';
		RETURN;
	END IF;

	UPDATE shipping.returns r SET state = p_to, changes = r.changes + 1, updated_at = now()
	 WHERE r.id = p_return RETURNING r.changes INTO now_changes;
	INSERT INTO shipping.return_changes (return_id, seq, state, made_by, operator)
	VALUES (p_return, now_changes, p_to, 'operator', p_operator);
	IF p_text IS NOT NULL AND NOT user_gone THEN
		INSERT INTO shipping.return_texts (return_id, seq, text) VALUES (p_return, now_changes, p_text);
	END IF;
	outcome := 'moved';
END
$fn$;
"#;

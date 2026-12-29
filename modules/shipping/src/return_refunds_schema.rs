//! The functions behind the refund of a return: the operator's press, the worker's claim and record, and store's
//! word that a refund was made or has failed. Each decides under the order's row in `order_facts`; the ones that a
//! mail or a text can come of take the user's lock before it, as `shipping.ask_return` does.

pub(crate) const RETURN_REFUNDS_DDL: &str = r#"
-- Moves a return that a refund was once asked for to where its refunds put it, and answers the new state; NULL when
-- it stays. A refund that was made counts before all else, so the order in which events arrive decides nothing. The
-- caller holds the order's row.
CREATE OR REPLACE FUNCTION shipping.follow_refunds(p_return text, p_cause text) RETURNS text
LANGUAGE plpgsql VOLATILE AS $fn$
DECLARE
	v_order text;
	v_state text;
	v_next  text;
	v_seq   integer;
BEGIN
	SELECT r.order_id, r.state INTO v_order, v_state FROM shipping.returns r WHERE r.id = p_return FOR UPDATE;
	v_next := CASE
		WHEN EXISTS (SELECT 1 FROM shipping.return_refunds x WHERE x.return_id = p_return AND x.state = 'made')
			THEN 'refunded'
		WHEN v_state = 'closed' THEN 'closed'
		WHEN EXISTS (SELECT 1 FROM shipping.order_facts f WHERE f.order_id = v_order AND f.refunded_at IS NOT NULL)
			THEN 'stopped'
		WHEN EXISTS (SELECT 1 FROM shipping.return_refunds x
		              WHERE x.return_id = p_return AND x.state IN ('asking', 'asked', 'parked')) THEN 'refund_asked'
		ELSE 'received'
	END;
	IF v_next = v_state THEN
		RETURN NULL;
	END IF;
	UPDATE shipping.returns r SET state = v_next, changes = r.changes + 1, updated_at = now()
	 WHERE r.id = p_return RETURNING r.changes INTO v_seq;
	INSERT INTO shipping.return_changes (return_id, seq, state, made_by, cause)
	VALUES (p_return, v_seq, v_next, 'store', p_cause);
	RETURN v_next;
END
$fn$;

-- The operator's press: `shipping.move_return` from 'received' to 'refund_asked', with what is asked of store under
-- a key of its own. The price of a line has its extras in it; store parts the amount. `outcome` is that of the move, or 'amount' when an amount is outside what the return is worth.
CREATE OR REPLACE FUNCTION shipping.press_refund(
	p_return text, p_seen integer, p_operator text, p_lines_amount bigint, p_delivery_amount bigint, p_text text,
	OUT outcome text, OUT now_changes integer, OUT user_gone boolean
)
LANGUAGE plpgsql VOLATILE AS $fn$
DECLARE
	v_worth    numeric;
	v_delivery bigint;
	v_press    integer;
BEGIN
	-- Only a refund that fails changes what is left to give back, and the return moves with it: a press that saw the return
	-- before is then stale, so no lock is needed yet.
	SELECT r.delivery_price - k.delivery_amount,
	       (SELECT sum(l.quantity::numeric * l.unit_price) FROM shipping.return_lines l WHERE l.return_id = r.id)
	       - k.lines_amount
	  INTO v_delivery, v_worth FROM shipping.returns r CROSS JOIN LATERAL shipping.left_on_card(r.id) k
	 WHERE r.id = p_return;
	IF p_lines_amount NOT BETWEEN 0 AND v_worth OR p_delivery_amount NOT BETWEEN 0 AND v_delivery
	   OR (p_lines_amount = 0 AND p_delivery_amount = 0) THEN
		outcome := 'amount';
		RETURN;
	END IF;
	SELECT m.outcome, m.now_changes, m.user_gone INTO outcome, now_changes, user_gone
	  FROM shipping.move_return(p_return, p_seen, 'received', 'refund_asked', p_operator,
	                            p_lines_amount < v_worth, p_text) m;
	IF outcome <> 'moved' THEN
		RETURN;
	END IF;
	SELECT COALESCE(max(x.press), 0) + 1 INTO v_press FROM shipping.return_refunds x WHERE x.return_id = p_return;
	INSERT INTO shipping.return_refunds (return_id, press, request_key, lines_amount, delivery_amount)
	VALUES (p_return, v_press, 'return:' || p_return || ':' || v_press, p_lines_amount, p_delivery_amount);
	INSERT INTO shipping.return_refund_lines (return_id, press, line_index, quantity)
	SELECT l.return_id, v_press, l.line_index, l.quantity FROM shipping.return_lines l WHERE l.return_id = p_return;
END
$fn$;

-- Leases the refund that is due the longest. `outcome` is 'claimed', 'none', 'lost' when another worker was faster,
-- or 'dropped' for one store was never asked for and never will be: the whole payment was given back first. One that
-- may have reached store is asked again even then, since only store knows whether it took it.
CREATE OR REPLACE FUNCTION shipping.claim_return_refund(
	p_lease double precision,
	OUT outcome text, OUT key text, OUT of_order text, OUT now_state text, OUT claim integer, OUT tries integer,
	OUT for_lines bigint, OUT for_delivery bigint, OUT idx integer[], OUT pieces bigint[]
)
LANGUAGE plpgsql VOLATILE AS $fn$
DECLARE
	v_return text;
	v_press  integer;
BEGIN
	SELECT x.request_key, x.return_id, x.press, r.order_id INTO key, v_return, v_press, of_order
	  FROM shipping.return_refunds x
	  JOIN shipping.returns r ON r.id = x.return_id
	  JOIN shipping.order_facts f ON f.order_id = r.order_id
	 WHERE x.state IN ('asking', 'asked', 'parked') AND x.next_attempt_at <= now()
	 ORDER BY x.next_attempt_at LIMIT 1 FOR UPDATE OF f SKIP LOCKED;
	IF NOT FOUND THEN
		outcome := 'none';
		RETURN;
	END IF;
	-- Statements of their own after the lock: the one above read on a snapshot older than it.
	IF EXISTS (SELECT 1 FROM shipping.order_facts f WHERE f.order_id = of_order AND f.refunded_at IS NOT NULL) THEN
		PERFORM shipping.stop_open_returns(of_order, 'given_back');
		UPDATE shipping.return_refunds x
		   SET state = 'refused', last_answer = 'given_back', generation = x.generation + 1, updated_at = now()
		 WHERE x.request_key = key AND x.state = 'asking' AND x.attempts = 0;
		IF FOUND THEN
			outcome := 'dropped';
			RETURN;
		END IF;
	END IF;
	UPDATE shipping.return_refunds x
	   SET attempts = x.attempts + 1, generation = x.generation + 1, updated_at = now(),
	       next_attempt_at = now() + make_interval(secs => p_lease)
	 WHERE x.request_key = key AND x.state IN ('asking', 'asked', 'parked') AND x.next_attempt_at <= now()
	RETURNING x.state, x.generation, x.attempts, x.lines_amount, x.delivery_amount
	     INTO now_state, claim, tries, for_lines, for_delivery;
	IF NOT FOUND THEN
		outcome := 'lost';
		RETURN;
	END IF;
	SELECT array_agg(l.line_index ORDER BY l.line_index), array_agg(l.quantity ORDER BY l.line_index)
	  INTO idx, pieces
	  FROM shipping.return_refund_lines l WHERE l.return_id = v_return AND l.press = v_press;
	outcome := 'claimed';
END
$fn$;

-- Records what a worker learned under its claim. Without `p_state` nothing is known yet and it is due again after
-- `p_wait` seconds. An answer that comes after the claim was lost, or after store's event, changes nothing.
CREATE OR REPLACE FUNCTION shipping.record_refund_answer(
	p_key text, p_claim integer, p_state text, p_refund_id text, p_answer text, p_error text, p_wait double precision
) RETURNS void
LANGUAGE plpgsql VOLATILE AS $fn$
DECLARE
	v_return text;
	v_order  text;
BEGIN
	SELECT r.id, r.order_id INTO v_return, v_order
	  FROM shipping.return_refunds x JOIN shipping.returns r ON r.id = x.return_id WHERE x.request_key = p_key;
	PERFORM 1 FROM shipping.order_facts f WHERE f.order_id = v_order FOR UPDATE;
	UPDATE shipping.return_refunds x
	   SET state = COALESCE(p_state, x.state), refund_id = COALESCE(p_refund_id, x.refund_id),
	       last_answer = COALESCE(p_answer, x.last_answer), last_error = p_error, updated_at = now(),
	       next_attempt_at = now() + make_interval(secs => p_wait)
	 WHERE x.request_key = p_key AND x.generation = p_claim AND x.state IN ('asking', 'asked', 'parked');
	IF FOUND AND p_state = 'refused' THEN
		PERFORM shipping.follow_refunds(v_return, 'refund_refused');
	END IF;
END
$fn$;

-- Store's word that the refund under a key was made, with the amounts it made, or has failed. Answers the state the
-- return moved to; NULL when it did not move, when the word is not new and when no return asked under the key.
CREATE OR REPLACE FUNCTION shipping.settle_return_refund(
	p_key text, p_order text, p_refund_id text, p_made boolean, p_lines_amount bigint, p_delivery_amount bigint
) RETURNS text
LANGUAGE plpgsql VOLATILE AS $fn$
DECLARE
	v_return text;
	v_user   text;
	v_state  text := CASE WHEN p_made THEN 'made' ELSE 'failed' END;
BEGIN
	SELECT r.id, r.user_id INTO v_return, v_user
	  FROM shipping.return_refunds x JOIN shipping.returns r ON r.id = x.return_id
	 WHERE x.request_key = p_key AND r.order_id = p_order;
	IF NOT FOUND THEN
		RETURN NULL;
	END IF;
	PERFORM pg_advisory_xact_lock(hashtextextended('shipping.user/' || v_user, 0));
	PERFORM 1 FROM shipping.order_facts f WHERE f.order_id = p_order FOR UPDATE;
	UPDATE shipping.return_refunds x
	   SET state = v_state, refund_id = p_refund_id, last_answer = v_state, last_error = NULL,
	       lines_amount = p_lines_amount, delivery_amount = p_delivery_amount,
	       generation = x.generation + 1, updated_at = now()
	 WHERE x.request_key = p_key AND x.state <> v_state;
	IF NOT FOUND THEN
		RETURN NULL;
	END IF;
	RETURN shipping.follow_refunds(v_return, 'refund_' || v_state);
END
$fn$;
"#;

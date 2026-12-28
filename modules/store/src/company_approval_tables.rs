//! The tables of the requests for approval and the one place where they are written.

/// `state` is the last thing somebody did; [`APPROVAL_FUNCTIONS_DDL`] tells how a request stands now. Every content
/// that was sent stays as a revision with the key it came under and what was decided about it.
pub(crate) const APPROVAL_TABLES_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS store.company_approvals (
	id         text        CONSTRAINT company_approvals_pkey PRIMARY KEY,
	company_id text        NOT NULL CHECK (company_id <> ''),
	user_id    text        NOT NULL CHECK (octet_length(user_id) BETWEEN 1 AND 128),
	state      text        NOT NULL
		CHECK (state IN ('waiting', 'changes_wanted', 'approved', 'rejected', 'withdrawn')),
	revision   bigint      NOT NULL CHECK (revision >= 1),
	expires_at timestamptz NOT NULL,
	created_at timestamptz NOT NULL DEFAULT now(),
	updated_at timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS store.company_approval_revisions (
	approval_id          text        NOT NULL REFERENCES store.company_approvals (id),
	revision             bigint      NOT NULL CHECK (revision >= 1),
	user_id              text        NOT NULL CHECK (octet_length(user_id) BETWEEN 1 AND 128),
	idempotency_key      text        NOT NULL CHECK (octet_length(idempotency_key) BETWEEN 1 AND 128),
	currency             text        NOT NULL CHECK (currency ~ '^[A-Z]{3}$'),
	total                bigint      NOT NULL CHECK (total >= 0),
	net_total            bigint      NOT NULL CHECK (net_total >= 0),
	limit_amount         bigint      NOT NULL,
	limit_currency       text        NOT NULL,
	delivery_key         text,
	delivery_pl          text,
	delivery_en          text,
	delivery_kind        text,
	delivery_price       bigint      CHECK (delivery_price >= 0),
	delivery_vat_rate_bp integer,
	note                 text,
	asked_at             timestamptz NOT NULL DEFAULT now(),
	verdict              text        CHECK (verdict IN ('approved', 'rejected', 'changes_wanted')),
	decided_by           text,
	decided_at           timestamptz,
	comment              text,
	CONSTRAINT company_approval_revisions_pkey PRIMARY KEY (approval_id, revision),
	CONSTRAINT company_approval_revisions_user_key_key UNIQUE (user_id, idempotency_key),
	CONSTRAINT company_approval_revisions_delivery_check
		CHECK ((delivery_key IS NULL) = (delivery_price IS NULL)),
	CONSTRAINT company_approval_revisions_decision_check
		CHECK ((verdict IS NULL) = (decided_by IS NULL) AND (verdict IS NULL) = (decided_at IS NULL)
		       AND (verdict IS NOT NULL OR comment IS NULL))
);

CREATE TABLE IF NOT EXISTS store.company_approval_lines (
	approval_id text    NOT NULL,
	revision    bigint  NOT NULL,
	idx         integer NOT NULL CHECK (idx >= 0),
	product_id  text    NOT NULL REFERENCES store.products (id),
	title       text    NOT NULL,
	quantity    bigint  NOT NULL CHECK (quantity > 0),
	unit_price  bigint  NOT NULL CHECK (unit_price >= 0),
	vat_rate_bp integer NOT NULL CHECK (vat_rate_bp BETWEEN 0 AND 10000),
	CONSTRAINT company_approval_lines_pkey PRIMARY KEY (approval_id, revision, idx),
	CONSTRAINT company_approval_lines_revision_fkey FOREIGN KEY (approval_id, revision)
		REFERENCES store.company_approval_revisions (approval_id, revision)
);

-- The orders made with an approval. All but the newest are cancelled without a payment when the next one is made.
CREATE TABLE IF NOT EXISTS store.company_approval_orders (
	order_id    text        CONSTRAINT company_approval_orders_pkey PRIMARY KEY REFERENCES store.orders (id),
	approval_id text        NOT NULL REFERENCES store.company_approvals (id),
	created_at  timestamptz NOT NULL DEFAULT now()
);
"#;

/// `p_asked` is `company_approvals::Asked`.
pub(crate) const APPROVAL_FUNCTIONS_DDL: &str = r#"
-- An order cancelled without a payment is 'cancelled'; one paid after its cancel is 'paid' and counts again.
CREATE OR REPLACE FUNCTION store.company_approval_order(p_approval text) RETURNS text
LANGUAGE sql STABLE AS $fn$
	SELECT o.id FROM store.company_approval_orders ao JOIN store.orders o ON o.id = ao.order_id
	 WHERE ao.approval_id = p_approval AND o.state <> 'cancelled'
	 ORDER BY ao.created_at DESC, o.id LIMIT 1
$fn$;

-- p_order is what store.company_approval_order answers.
CREATE OR REPLACE FUNCTION store.company_approval_standing(p_state text, p_expires_at timestamptz, p_order text)
RETURNS text
LANGUAGE sql STABLE AS $fn$
	SELECT CASE
	         WHEN p_state = 'approved' AND p_order IS NOT NULL THEN 'ordered'
	         WHEN p_state IN ('waiting', 'changes_wanted', 'approved') AND p_expires_at <= now() THEN 'expired'
	         ELSE p_state
	       END
$fn$;

CREATE OR REPLACE FUNCTION store.lock_approvals_of(p_user text) RETURNS void
LANGUAGE sql VOLATILE AS $fn$
	SELECT pg_advisory_xact_lock(hashtextextended('store.company_approvals/' || p_user, 0))
$fn$;

CREATE OR REPLACE FUNCTION store.add_approval_revision(
	p_approval text, p_revision bigint, p_user text, p_key text, p_asked jsonb
) RETURNS void
LANGUAGE sql VOLATILE AS $fn$
	INSERT INTO store.company_approval_revisions
	  (approval_id, revision, user_id, idempotency_key, currency, total, net_total, limit_amount, limit_currency,
	   delivery_key, delivery_pl, delivery_en, delivery_kind, delivery_price, delivery_vat_rate_bp, note)
	SELECT p_approval, p_revision, p_user, p_key, a.currency, a.total, a.net_total, a.limit_amount, a.limit_currency,
	       a.delivery_key, a.delivery_pl, a.delivery_en, a.delivery_kind, a.delivery_price, a.delivery_vat_rate_bp, a.note
	  FROM jsonb_to_record(p_asked) AS a(
	         currency text, total bigint, net_total bigint, limit_amount bigint, limit_currency text,
	         delivery_key text, delivery_pl text, delivery_en text, delivery_kind text, delivery_price bigint,
	         delivery_vat_rate_bp integer, note text);
	INSERT INTO store.company_approval_lines
	  (approval_id, revision, idx, product_id, title, quantity, unit_price, vat_rate_bp)
	SELECT p_approval, p_revision, l.idx, l.product_id, l.title, l.quantity, l.unit_price, l.vat_rate_bp
	  FROM jsonb_to_recordset(p_asked -> 'lines') AS l(
	         idx integer, product_id text, title text, quantity bigint, unit_price bigint, vat_rate_bp integer)
$fn$;

-- `outcome` is 'sent' with the id of the new request, 'used' when the key was used, which makes nothing, or 'full' when
-- the buyer has p_most open requests for the company.
CREATE OR REPLACE FUNCTION store.send_company_approval(
	p_company text, p_user text, p_key text, p_wait_seconds double precision, p_asked jsonb, p_most bigint,
	OUT outcome text, OUT made text
)
LANGUAGE plpgsql VOLATILE AS $fn$
BEGIN
	PERFORM store.lock_approvals_of(p_user);
	IF EXISTS (SELECT 1 FROM store.company_approval_revisions r
	            WHERE r.user_id = p_user AND r.idempotency_key = p_key) THEN
		outcome := 'used';
		RETURN;
	END IF;
	IF (SELECT count(*) FROM store.company_approvals a
	     WHERE a.company_id = p_company AND a.user_id = p_user AND a.expires_at > now()
	       AND store.company_approval_standing(a.state, a.expires_at, store.company_approval_order(a.id))
	           IN ('waiting', 'changes_wanted', 'approved')) >= p_most THEN
		outcome := 'full';
		RETURN;
	END IF;
	made := gen_random_uuid()::text;
	INSERT INTO store.company_approvals (id, company_id, user_id, state, revision, expires_at)
	VALUES (made, p_company, p_user, 'waiting', 1, now() + make_interval(secs => p_wait_seconds));
	PERFORM store.add_approval_revision(made, 1, p_user, p_key, p_asked);
	outcome := 'sent';
END
$fn$;

-- Locks the request and answers how it stands at that revision; NULL when it is at another one. An order made with it
-- is read and not locked: the checkout that makes one holds this lock.
CREATE OR REPLACE FUNCTION store.lock_company_approval(p_approval text, p_revision bigint) RETURNS text
LANGUAGE plpgsql VOLATILE AS $fn$
BEGIN
	PERFORM 1 FROM store.company_approvals a WHERE a.id = p_approval FOR NO KEY UPDATE;
	RETURN (SELECT store.company_approval_standing(a.state, a.expires_at, store.company_approval_order(a.id))
	          FROM store.company_approvals a WHERE a.id = p_approval AND a.revision = p_revision);
END
$fn$;

-- 'sent', 'used' as above, or 'changed' when the buyer has no such request that stands as p_state at p_revision.
CREATE OR REPLACE FUNCTION store.revise_company_approval(
	p_company text, p_user text, p_key text, p_wait_seconds double precision, p_asked jsonb,
	p_approval text, p_revision bigint, p_state text
) RETURNS text
LANGUAGE plpgsql VOLATILE AS $fn$
DECLARE
	v_state text;
BEGIN
	PERFORM store.lock_approvals_of(p_user);
	IF EXISTS (SELECT 1 FROM store.company_approval_revisions r
	            WHERE r.user_id = p_user AND r.idempotency_key = p_key) THEN
		RETURN 'used';
	END IF;
	SELECT store.lock_company_approval(a.id, p_revision) INTO v_state FROM store.company_approvals a
	 WHERE a.id = p_approval AND a.company_id = p_company AND a.user_id = p_user;
	IF v_state IS DISTINCT FROM p_state THEN
		RETURN 'changed';
	END IF;
	UPDATE store.company_approvals
	   SET state = 'waiting', revision = p_revision + 1, updated_at = now(),
	       expires_at = now() + make_interval(secs => p_wait_seconds)
	 WHERE id = p_approval;
	PERFORM store.add_approval_revision(p_approval, p_revision + 1, p_user, p_key, p_asked);
	RETURN 'sent';
END
$fn$;

-- False when the buyer has no such request that stands as p_state at p_revision. One already withdrawn at that revision
-- is true and stays as it is.
CREATE OR REPLACE FUNCTION store.withdraw_company_approval(
	p_company text, p_user text, p_approval text, p_revision bigint, p_state text
) RETURNS boolean
LANGUAGE plpgsql VOLATILE AS $fn$
DECLARE
	v_state text;
BEGIN
	SELECT store.lock_company_approval(a.id, p_revision) INTO v_state FROM store.company_approvals a
	 WHERE a.id = p_approval AND a.company_id = p_company AND a.user_id = p_user;
	IF v_state = 'withdrawn' THEN
		RETURN true;
	END IF;
	IF v_state IS DISTINCT FROM p_state THEN
		RETURN false;
	END IF;
	UPDATE store.company_approvals SET state = 'withdrawn', updated_at = now() WHERE id = p_approval;
	RETURN true;
END
$fn$;
"#;

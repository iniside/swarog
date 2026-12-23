//! Schema `opinions`, laid out for the whole reviews plan, and the rules every writer of it keeps.
//! A writer takes the user's lock (`opinions.lock_user`), then the `reviews` row, then the totals of the
//! product. `opinions.save_review` and `opinions.delete_review` are the author's writes. One that needs
//! several of a kind takes all the users first and the products last, sorted by id.
//!
//! - `reviews`: one row per user and product, whatever its state. `last_version` numbers the versions
//!   the author sent; a review deleted and written again is a new `id`, so an operator's id and version
//!   never name another text. `verified` is the "verified purchase" mark. `hidden_at` belongs to the
//!   review and not to a version, so accepting an edit does not show a hidden review.
//! - `review_versions`: at most two rows per review, the `published` one and the author's newest while
//!   it is `waiting` or `rejected`. Sending replaces the second, accepting makes it the first. A review
//!   is public when it has a `published` version and is not hidden. The waiting ones in the order of
//!   `sent_at` are the operator's queue.
//! - `replies`: the shop's one answer to a review; `revision` is the move of `review_moves` that wrote it.
//! - `review_moves`: how many moves operators made on a review, which is what an operator names as seen
//!   when making the next one. The row stays when the reply is removed, so neither count restarts.
//! - `refund_checks`: an order whose refund was reported, kept also when none of its products has a
//!   review. A worker asks `store` for the order's owner and adds `review_checks` for all reviews of that
//!   user.
//! - `review_checks`: a review whose mark has to be asked of `store` again. Every save adds one in its
//!   own transaction: a refund between the answer the save relied on and its commit finds no review to
//!   mark, and the check, asked after the commit, sees it.
//! - Both checks go only by their `token`, which a repeated request renews: a worker that asked before
//!   the newest request neither closes it nor writes its older answer.
//! - `daily_changes`: what a user sent on `day`, the UTC date. It is no part of `reviews`, so deleting a
//!   review does not give the day's changes back.
//! - `product_totals`: the published reviews of a product that are not hidden, by star. The row is the
//!   lock its totals change under, and it stays at zero reviews: `revision` never restarts. Whoever
//!   changes which version is public calls `opinions.recount_product` in the same transaction, after the
//!   change, and nothing else writes the row. That call also appends `opinions.totals_changed`.
//! - `sent_totals`: the newest `revision` of each product on the event log. It is behind `product_totals`
//!   only when a release that did not send them changed the totals; a worker sends those.
//! - `purged_users`: the tombstone of a deleted user, checked under the user's lock before a write, so
//!   nothing is stored for them afterwards, and by the reads of the author and of visitors. The sweep deletes
//!   their `reviews`, which takes the versions, replies and checks along, and their `daily_changes`.

use lifecycle::Ddl;
use sqlx::PgPool;

const SCHEMA_DDL: &str = r#"
CREATE SCHEMA IF NOT EXISTS opinions;

CREATE TABLE IF NOT EXISTS opinions.reviews (
	id            text        CONSTRAINT reviews_pkey PRIMARY KEY DEFAULT gen_random_uuid()::text,
	user_id       text        NOT NULL CHECK (octet_length(user_id) BETWEEN 1 AND 128),
	product_id    text        NOT NULL CHECK (octet_length(product_id) BETWEEN 1 AND 128),
	last_version  bigint      NOT NULL DEFAULT 1 CHECK (last_version >= 1),
	verified      boolean     NOT NULL,
	hidden_at     timestamptz,
	hidden_reason text,
	created_at    timestamptz NOT NULL DEFAULT now(),
	CONSTRAINT reviews_user_product_key UNIQUE (user_id, product_id),
	CONSTRAINT reviews_hidden_check CHECK ((hidden_at IS NULL) = (hidden_reason IS NULL))
);

CREATE TABLE IF NOT EXISTS opinions.review_versions (
	review_id  text        NOT NULL REFERENCES opinions.reviews (id) ON DELETE CASCADE,
	version    bigint      NOT NULL CHECK (version >= 1),
	state      text        NOT NULL DEFAULT 'waiting' CHECK (state IN ('waiting', 'published', 'rejected')),
	stars      smallint    NOT NULL CHECK (stars BETWEEN 1 AND 5),
	body       text        NOT NULL CHECK (char_length(body) <= 2000),
	signature  text        NOT NULL CHECK (octet_length(signature) <= 256),
	language   text        NOT NULL CHECK (octet_length(language) BETWEEN 1 AND 16),
	reason     text,
	sent_at    timestamptz NOT NULL DEFAULT now(),
	decided_at timestamptz,
	CONSTRAINT review_versions_pkey PRIMARY KEY (review_id, version),
	CONSTRAINT review_versions_reason_check CHECK ((state = 'rejected') = (reason IS NOT NULL)),
	CONSTRAINT review_versions_decided_check CHECK ((state = 'waiting') = (decided_at IS NULL))
);

CREATE TABLE IF NOT EXISTS opinions.replies (
	review_id  text        CONSTRAINT replies_pkey PRIMARY KEY REFERENCES opinions.reviews (id) ON DELETE CASCADE,
	body       text        NOT NULL CHECK (octet_length(body) BETWEEN 1 AND 16384),
	revision   bigint      NOT NULL DEFAULT 1,
	created_at timestamptz NOT NULL DEFAULT now(),
	updated_at timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS opinions.review_moves (
	review_id text   CONSTRAINT review_moves_pkey PRIMARY KEY REFERENCES opinions.reviews (id) ON DELETE CASCADE,
	moves     bigint NOT NULL CHECK (moves >= 1)
);

CREATE TABLE IF NOT EXISTS opinions.refund_checks (
	order_id        text        CONSTRAINT refund_checks_pkey PRIMARY KEY,
	token           text        NOT NULL DEFAULT gen_random_uuid()::text,
	attempts        integer     NOT NULL DEFAULT 0,
	next_attempt_at timestamptz NOT NULL DEFAULT now(),
	last_error      text,
	created_at      timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS opinions.review_checks (
	review_id       text        CONSTRAINT review_checks_pkey PRIMARY KEY REFERENCES opinions.reviews (id) ON DELETE CASCADE,
	token           text        NOT NULL DEFAULT gen_random_uuid()::text,
	attempts        integer     NOT NULL DEFAULT 0,
	next_attempt_at timestamptz NOT NULL DEFAULT now(),
	last_error      text,
	created_at      timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS opinions.daily_changes (
	user_id text    CONSTRAINT daily_changes_pkey PRIMARY KEY,
	day     date    NOT NULL,
	changes integer NOT NULL
);

CREATE TABLE IF NOT EXISTS opinions.product_totals (
	product_id text        CONSTRAINT product_totals_pkey PRIMARY KEY,
	stars_1    bigint      NOT NULL DEFAULT 0 CHECK (stars_1 >= 0),
	stars_2    bigint      NOT NULL DEFAULT 0 CHECK (stars_2 >= 0),
	stars_3    bigint      NOT NULL DEFAULT 0 CHECK (stars_3 >= 0),
	stars_4    bigint      NOT NULL DEFAULT 0 CHECK (stars_4 >= 0),
	stars_5    bigint      NOT NULL DEFAULT 0 CHECK (stars_5 >= 0),
	revision   bigint      NOT NULL DEFAULT 0,
	updated_at timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS opinions.sent_totals (
	product_id text   CONSTRAINT sent_totals_pkey PRIMARY KEY,
	revision   bigint NOT NULL
);

CREATE TABLE IF NOT EXISTS opinions.purged_users (
	user_id    text        CONSTRAINT purged_users_pkey PRIMARY KEY,
	created_at timestamptz NOT NULL DEFAULT now(),
	swept_at   timestamptz
);
"#;

const FUNCTIONS_DDL: &str = r#"
CREATE OR REPLACE FUNCTION opinions.lock_user(p_user text) RETURNS void
LANGUAGE sql VOLATILE AS $$
	SELECT pg_advisory_xact_lock(hashtextextended('opinions.user/' || p_user, 0))
$$;

-- Appends the totals of a product whose row the caller has locked, so the log holds what the row holds.
CREATE OR REPLACE FUNCTION opinions.send_totals(p_product text) RETURNS void
LANGUAGE plpgsql VOLATILE AS $$
BEGIN
	PERFORM asyncevents.append_event('opinions.totals_changed', 1, jsonb_build_object(
	          'product_id', product_id, 'revision', revision,
	          'stars_1', stars_1, 'stars_2', stars_2, 'stars_3', stars_3, 'stars_4', stars_4, 'stars_5', stars_5))
	   FROM opinions.product_totals WHERE product_id = p_product;
	INSERT INTO opinions.sent_totals (product_id, revision)
	SELECT product_id, revision FROM opinions.product_totals WHERE product_id = p_product
	ON CONFLICT (product_id) DO UPDATE SET revision = excluded.revision;
END;
$$;

-- Sends the totals whose revision was not sent, at most p_limit, in the order of the products as every
-- writer locks them, and answers how many. What waited for a lock is read again under it.
CREATE OR REPLACE FUNCTION opinions.send_unsent_totals(p_limit bigint, p_products text[]) RETURNS bigint
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	v_one      text;
	v_revision bigint;
	v_sent     bigint := 0;
BEGIN
	FOREACH v_one IN ARRAY ARRAY(
		SELECT t.product_id FROM opinions.product_totals t
		  LEFT JOIN opinions.sent_totals s ON s.product_id = t.product_id
		 WHERE s.revision IS DISTINCT FROM t.revision AND (p_products IS NULL OR t.product_id = ANY (p_products))
		 ORDER BY t.product_id LIMIT p_limit)
	LOOP
		SELECT revision INTO v_revision FROM opinions.product_totals WHERE product_id = v_one FOR UPDATE;
		CONTINUE WHEN NOT FOUND
		           OR EXISTS (SELECT 1 FROM opinions.sent_totals WHERE product_id = v_one AND revision = v_revision);
		PERFORM opinions.send_totals(v_one);
		v_sent := v_sent + 1;
	END LOOP;
	RETURN v_sent;
END;
$$;

-- The totals row is locked before the count, so the count sees every change committed under it.
CREATE OR REPLACE FUNCTION opinions.recount_product(p_product text) RETURNS void
LANGUAGE plpgsql VOLATILE AS $$
BEGIN
	INSERT INTO opinions.product_totals AS t (product_id, revision) VALUES (p_product, 1)
	ON CONFLICT (product_id) DO UPDATE SET revision = t.revision + 1, updated_at = clock_timestamp();
	UPDATE opinions.product_totals t
	   SET stars_1 = c.s1, stars_2 = c.s2, stars_3 = c.s3, stars_4 = c.s4, stars_5 = c.s5
	  FROM (SELECT count(*) FILTER (WHERE v.stars = 1) AS s1, count(*) FILTER (WHERE v.stars = 2) AS s2,
	               count(*) FILTER (WHERE v.stars = 3) AS s3, count(*) FILTER (WHERE v.stars = 4) AS s4,
	               count(*) FILTER (WHERE v.stars = 5) AS s5
	          FROM opinions.reviews r
	          JOIN opinions.review_versions v ON v.review_id = r.id AND v.state = 'published'
	         WHERE r.product_id = p_product AND r.hidden_at IS NULL) c
	 WHERE t.product_id = p_product;
	PERFORM opinions.send_totals(p_product);
END;
$$;

CREATE OR REPLACE FUNCTION opinions.request_review_check(p_review text) RETURNS void
LANGUAGE sql VOLATILE AS $$
	INSERT INTO opinions.review_checks (review_id) VALUES (p_review)
	ON CONFLICT (review_id) DO UPDATE
	   SET token = excluded.token, attempts = 0, next_attempt_at = excluded.next_attempt_at, last_error = NULL
$$;

-- o_outcome is 'saved', 'purged' or 'limit'; the other columns are set only when saved. A call that
-- waited for the lock past midnight counts on the newer day.
CREATE OR REPLACE FUNCTION opinions.save_review(
	p_user text, p_product text, p_stars smallint, p_body text, p_signature text, p_language text, p_daily integer)
RETURNS TABLE (o_outcome text, o_version bigint, o_sent_at timestamptz)
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	v_review text;
BEGIN
	PERFORM opinions.lock_user(p_user);
	IF EXISTS (SELECT 1 FROM opinions.purged_users WHERE user_id = p_user) THEN
		o_outcome := 'purged';
		RETURN NEXT;
		RETURN;
	END IF;
	INSERT INTO opinions.daily_changes AS d (user_id, day, changes)
	VALUES (p_user, (clock_timestamp() AT TIME ZONE 'UTC')::date, 1)
	ON CONFLICT (user_id) DO UPDATE
	   SET day = GREATEST(d.day, excluded.day),
	       changes = CASE WHEN d.day < excluded.day THEN 1 ELSE d.changes + 1 END
	 WHERE d.day < excluded.day OR d.changes < p_daily;
	IF NOT FOUND THEN
		o_outcome := 'limit';
		RETURN NEXT;
		RETURN;
	END IF;
	INSERT INTO opinions.reviews AS r (user_id, product_id, verified) VALUES (p_user, p_product, true)
	ON CONFLICT (user_id, product_id) DO UPDATE SET last_version = r.last_version + 1
	RETURNING r.id, r.last_version INTO v_review, o_version;
	DELETE FROM opinions.review_versions WHERE review_id = v_review AND state <> 'published';
	INSERT INTO opinions.review_versions (review_id, version, stars, body, signature, language, sent_at)
	VALUES (v_review, o_version, p_stars, p_body, p_signature, p_language, clock_timestamp())
	RETURNING sent_at INTO o_sent_at;
	PERFORM opinions.request_review_check(v_review);
	o_outcome := 'saved';
	RETURN NEXT;
END;
$$;

CREATE OR REPLACE FUNCTION opinions.delete_review(p_user text, p_product text) RETURNS void
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	v_review text;
	v_public boolean;
BEGIN
	PERFORM opinions.lock_user(p_user);
	SELECT id INTO v_review FROM opinions.reviews WHERE user_id = p_user AND product_id = p_product FOR UPDATE;
	IF NOT FOUND THEN
		RETURN;
	END IF;
	SELECT r.hidden_at IS NULL AND EXISTS (
	         SELECT 1 FROM opinions.review_versions v WHERE v.review_id = r.id AND v.state = 'published')
	  INTO v_public FROM opinions.reviews r WHERE r.id = v_review;
	DELETE FROM opinions.reviews WHERE id = v_review;
	IF v_public THEN
		PERFORM opinions.recount_product(p_product);
	END IF;
END;
$$;

-- One move of an operator who saw p_seen moves before it and, to accept or reject, the version p_version.
-- Answers 'moved', 'missing', 'purged' or, when the review is not as they saw it, 'stale'.
CREATE OR REPLACE FUNCTION opinions.move_review(
	p_review text, p_move text, p_seen bigint, p_version bigint, p_text text) RETURNS text
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	v_user    text;
	v_product text;
	v_hidden  boolean;
	v_public  boolean;
	v_moves   bigint;
BEGIN
	SELECT user_id INTO v_user FROM opinions.reviews WHERE id = p_review;
	IF NOT FOUND THEN
		RETURN 'missing';
	END IF;
	PERFORM opinions.lock_user(v_user);
	IF EXISTS (SELECT 1 FROM opinions.purged_users WHERE user_id = v_user) THEN
		RETURN 'purged';
	END IF;
	SELECT product_id, hidden_at IS NOT NULL INTO v_product, v_hidden
	  FROM opinions.reviews WHERE id = p_review FOR UPDATE;
	IF NOT FOUND THEN
		RETURN 'missing';
	END IF;
	v_moves := COALESCE((SELECT moves FROM opinions.review_moves WHERE review_id = p_review), 0);
	IF v_moves <> p_seen THEN
		RETURN 'stale';
	END IF;
	v_public := EXISTS (SELECT 1 FROM opinions.review_versions WHERE review_id = p_review AND state = 'published');
	CASE p_move
	WHEN 'accept' THEN
		IF NOT EXISTS (SELECT 1 FROM opinions.review_versions
		                WHERE review_id = p_review AND version = p_version AND state = 'waiting') THEN
			RETURN 'stale';
		END IF;
		DELETE FROM opinions.review_versions WHERE review_id = p_review AND state = 'published';
		UPDATE opinions.review_versions SET state = 'published', decided_at = clock_timestamp()
		 WHERE review_id = p_review AND version = p_version;
	WHEN 'reject' THEN
		UPDATE opinions.review_versions SET state = 'rejected', reason = p_text, decided_at = clock_timestamp()
		 WHERE review_id = p_review AND version = p_version AND state = 'waiting';
		IF NOT FOUND THEN
			RETURN 'stale';
		END IF;
	WHEN 'hide' THEN
		IF v_hidden OR NOT v_public THEN
			RETURN 'stale';
		END IF;
		UPDATE opinions.reviews SET hidden_at = clock_timestamp(), hidden_reason = p_text WHERE id = p_review;
	WHEN 'show' THEN
		IF NOT v_hidden THEN
			RETURN 'stale';
		END IF;
		UPDATE opinions.reviews SET hidden_at = NULL, hidden_reason = NULL WHERE id = p_review;
	WHEN 'reply' THEN
		IF NOT v_public THEN
			RETURN 'stale';
		END IF;
		INSERT INTO opinions.replies (review_id, body, revision) VALUES (p_review, p_text, v_moves + 1)
		ON CONFLICT (review_id) DO UPDATE
		   SET body = excluded.body, revision = excluded.revision, updated_at = clock_timestamp();
	WHEN 'remove-reply' THEN
		DELETE FROM opinions.replies WHERE review_id = p_review;
		IF NOT FOUND THEN
			RETURN 'stale';
		END IF;
	END CASE;
	INSERT INTO opinions.review_moves AS m (review_id, moves) VALUES (p_review, 1)
	ON CONFLICT (review_id) DO UPDATE SET moves = m.moves + 1;
	IF p_move IN ('hide', 'show') OR (p_move = 'accept' AND NOT v_hidden) THEN
		PERFORM opinions.recount_product(v_product);
	END IF;
	RETURN 'moved';
END;
$$;

-- Turns the check of an order into checks of its owner's reviews. False when the refund was reported again
-- since the worker asked: the newer request stays. A save that is not committed yet is not among the
-- reviews, but its own check asks after its commit.
CREATE OR REPLACE FUNCTION opinions.close_refund_check(p_order text, p_token text, p_owner text) RETURNS boolean
LANGUAGE plpgsql VOLATILE AS $$
BEGIN
	PERFORM opinions.lock_user(p_owner);
	DELETE FROM opinions.refund_checks WHERE order_id = p_order AND token = p_token;
	IF NOT FOUND THEN
		RETURN false;
	END IF;
	PERFORM opinions.request_review_check(id) FROM opinions.reviews WHERE user_id = p_owner;
	RETURN true;
END;
$$;

-- Sets the mark to the answer of store. False when a newer check was requested since the worker asked, or
-- the review is gone.
CREATE OR REPLACE FUNCTION opinions.close_review_check(
	p_user text, p_review text, p_token text, p_received boolean) RETURNS boolean
LANGUAGE plpgsql VOLATILE AS $$
BEGIN
	PERFORM opinions.lock_user(p_user);
	DELETE FROM opinions.review_checks WHERE review_id = p_review AND token = p_token;
	IF NOT FOUND THEN
		RETURN false;
	END IF;
	UPDATE opinions.reviews SET verified = p_received WHERE id = p_review AND verified <> p_received;
	RETURN true;
END;
$$;

CREATE OR REPLACE FUNCTION opinions.plant_purged_user(p_user text) RETURNS void
LANGUAGE sql VOLATILE AS $$
	SELECT opinions.lock_user(p_user);
	INSERT INTO opinions.purged_users (user_id) VALUES (p_user) ON CONFLICT (user_id) DO NOTHING
$$;

-- Deletes what is left of at most p_limit deleted users. The locks are taken kind by kind, and the totals
-- in the order of their products, so no writer of one review waits in a circle with it.
CREATE OR REPLACE FUNCTION opinions.sweep_purged_users(p_limit bigint) RETURNS void
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	v_users    text[];
	v_products text[];
	v_one      text;
BEGIN
	v_users := ARRAY(SELECT user_id FROM opinions.purged_users WHERE swept_at IS NULL
	                  ORDER BY user_id LIMIT p_limit FOR UPDATE SKIP LOCKED);
	FOREACH v_one IN ARRAY v_users LOOP
		PERFORM opinions.lock_user(v_one);
	END LOOP;
	v_products := ARRAY(SELECT DISTINCT r.product_id FROM opinions.reviews r
	                      JOIN opinions.review_versions v ON v.review_id = r.id AND v.state = 'published'
	                     WHERE r.user_id = ANY (v_users) AND r.hidden_at IS NULL ORDER BY r.product_id);
	DELETE FROM opinions.reviews WHERE user_id = ANY (v_users);
	DELETE FROM opinions.daily_changes WHERE user_id = ANY (v_users);
	FOREACH v_one IN ARRAY v_products LOOP
		PERFORM opinions.recount_product(v_one);
	END LOOP;
	UPDATE opinions.purged_users SET swept_at = now() WHERE user_id = ANY (v_users);
END;
$$;
"#;

pub(crate) fn ddl(pool: &PgPool) -> Ddl {
    Ddl::new(pool)
        .sql(SCHEMA_DDL)
        .index(
            "opinions.reviews_product_idx",
            "CREATE INDEX reviews_product_idx ON opinions.reviews (product_id)",
        )
        .index(
            "opinions.review_versions_published_idx",
            "CREATE UNIQUE INDEX review_versions_published_idx ON opinions.review_versions (review_id) WHERE state = 'published'",
        )
        .index(
            "opinions.review_versions_sent_idx",
            "CREATE UNIQUE INDEX review_versions_sent_idx ON opinions.review_versions (review_id) WHERE state <> 'published'",
        )
        .index(
            "opinions.review_versions_queue_idx",
            "CREATE INDEX review_versions_queue_idx ON opinions.review_versions (sent_at, review_id) WHERE state = 'waiting'",
        )
        .index(
            "opinions.refund_checks_due_idx",
            "CREATE INDEX refund_checks_due_idx ON opinions.refund_checks (next_attempt_at)",
        )
        .index(
            "opinions.review_checks_due_idx",
            "CREATE INDEX review_checks_due_idx ON opinions.review_checks (next_attempt_at)",
        )
        .index(
            "opinions.purged_users_pending_idx",
            "CREATE INDEX purged_users_pending_idx ON opinions.purged_users (user_id) WHERE swept_at IS NULL",
        )
        .sql(FUNCTIONS_DDL)
}

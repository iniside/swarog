//! Schema `opinions`, laid out for the whole reviews plan, and the rules every writer of it keeps.
//! Until writing a review lands, only `mine` reads these tables and nothing fills them.
//!
//! - `reviews`: one row per user and product, whatever its state. `last_version` numbers the versions
//!   the author sent; a review deleted and written again is a new `id`, so an operator's id and version
//!   never name another text. `verified` is the "verified purchase" mark. `hidden_at` belongs to the
//!   review and not to a version, so accepting an edit does not show a hidden review.
//! - `review_versions`: at most two rows per review, the `published` one and the author's newest while
//!   it is `waiting` or `rejected`. Sending replaces the second, accepting makes it the first. A review
//!   is public when it has a `published` version and is not hidden. The waiting ones in the order of
//!   `sent_at` are the operator's queue.
//! - `replies`: the shop's one answer to a review; `revision` is what an operator saw when changing it.
//! - `refund_checks`: an order whose refund was reported, kept also when none of its products has a
//!   review. The event does not name the user, so a worker asks `store` for the order's owner and adds
//!   `review_checks` for that user's reviews of its products.
//! - `review_checks`: a review whose mark has to be asked of `store` again. Every save adds one in its
//!   own transaction: a refund between the answer the save relied on and its commit finds no review to
//!   mark, and the check, asked after the commit, sees it.
//! - Both checks go only by their `token`, which a repeated request renews: a worker that asked before
//!   the newest request neither closes it nor writes its older answer.
//! - `daily_changes`: what a user sent on `day`, the UTC date. It is no part of `reviews`, so deleting a
//!   review does not give the day's changes back.
//! - `product_totals`: the published reviews of a product that are not hidden, by star. The row is the
//!   lock its totals change under, and it stays at zero reviews: `revision` never restarts.
//! - `purged_users`: the tombstone of a deleted user, checked under the user's lock before a write, so
//!   nothing is stored for them afterwards. The sweep deletes their `reviews`, which takes the versions,
//!   replies and checks along, and their `daily_changes`.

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

CREATE TABLE IF NOT EXISTS opinions.purged_users (
	user_id    text        CONSTRAINT purged_users_pkey PRIMARY KEY,
	created_at timestamptz NOT NULL DEFAULT now(),
	swept_at   timestamptz
);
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
}

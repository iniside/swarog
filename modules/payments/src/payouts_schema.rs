//! The tables of payouts and what each writer of them keeps.
//!
//! - `payouts`: one sum a provider paid out, once per provider, account, mode and the provider's reference. `net` is
//!   signed: a payout can take money back. `state`: `reading`; `closed`, when all its lines are here and their nets
//!   add up to `net`; `failed`, when the bank did not take it, also after `closed`, and then for good.
//! - `reason`, a word, tells why one in `reading` does not close: `no_key` (no key of its account is stored),
//!   `no_answer` (the provider gave no page), `no_end` (its pages go round in a circle), `not_adding_up`. NULL while it
//!   is just being read. The last two stay through the next readings, until one of them ends otherwise. `detail` is for
//!   the operator and can change while the word stays.
//! - `reading` is the number of the reading that runs; every start from the beginning raises it. `place` is where its
//!   next page starts, NULL for the beginning, and `pages` how many are in. Both are committed with the lines of the page.
//! - `claims` counts the claims, so it also tells the holder of the latest one. `failures` counts the questions in a row
//!   without an answer. The pauses grow with it, and with `reading` after a start from the beginning.
//! - `payout_lines`: what the net is made of, in the currency of the payout; `own_amount` and `own_currency` are those
//!   of the payment, refund or dispute itself, never negative. A line is known by the provider's id of it, and one that comes again takes
//!   on its new contents. `reading` is the reading that saw it last, `seq` a lasting order to read them in. The
//!   `charge_*` columns are copied from the charge of this module the payment is of.
//! - Only the lines of the reading that has just ended are added up, and the transaction that closes the payout deletes
//!   the others. So **the lines of a payout with a `closed_at` are exactly what the provider listed**, never change again
//!   and stay when it fails later. Without a `closed_at` they are half read or left from an earlier reading, and are
//!   given to nobody.
//! - `payout_looks`: how the looks at the payouts of an account went, one row per provider, account and mode. `ended_at` is
//!   when the list was last read to its end, which clears `failed_at` and its `trouble`, a word. `lines_failed_at` and
//!   `lines_trouble` tell of the last page of lines that was not given. They stay, and count only while a payout in
//!   `reading` waits for such a page. No text of the provider is kept here.
//! - Lines are written only under the lock of their payout, by the holder of its latest claim, while it is in `reading`.
//!
//! A payout keeps no account from being changed, so `secrets::OPEN_ELSEWHERE_SQL` does not ask here and a writer does
//! not lock the secrets: nothing of ours is under way at the provider and no money depends on the answer. It waits
//! with `no_key` until a key of its account is back.
//!
//! The words have no closed list here, as a constraint of a table that is there cannot be widened.

use lifecycle::Ddl;

const TABLES_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS payments.payouts (
	id              text        CONSTRAINT payouts_pkey PRIMARY KEY DEFAULT gen_random_uuid()::text,
	provider        text        NOT NULL CHECK (provider <> ''),
	account         text        NOT NULL,
	mode            text        NOT NULL,
	payout_ref      text        NOT NULL CHECK (payout_ref <> ''),
	currency        text        NOT NULL,
	net             bigint      NOT NULL,
	arrives_on      date        NOT NULL,
	state           text        NOT NULL,
	reason          text,
	detail          text,
	reading         integer     NOT NULL DEFAULT 1,
	place           text,
	pages           integer     NOT NULL DEFAULT 0,
	claims          integer     NOT NULL DEFAULT 0,
	failures        integer     NOT NULL DEFAULT 0,
	next_attempt_at timestamptz NOT NULL DEFAULT now(),
	created_at      timestamptz NOT NULL DEFAULT now(),
	closed_at       timestamptz,
	failed_at       timestamptz,
	CONSTRAINT payouts_ref_key UNIQUE (provider, account, mode, payout_ref)
);

CREATE TABLE IF NOT EXISTS payments.payout_lines (
	payout_id     text        NOT NULL,
	line_ref      text        NOT NULL,
	seq           bigint      NOT NULL GENERATED ALWAYS AS IDENTITY,
	reading       integer     NOT NULL,
	kind          text        NOT NULL,
	provider_kind text        NOT NULL,
	amount        bigint      NOT NULL,
	fee           bigint      NOT NULL,
	net           bigint      NOT NULL,
	own_amount    bigint,
	own_currency  text,
	payment_ref   text,
	refund_ref    text,
	charge_id     text,
	charge_caller text,
	charge_key    text,
	made_at       timestamptz NOT NULL,
	CONSTRAINT payout_lines_pkey PRIMARY KEY (payout_id, line_ref),
	CONSTRAINT payout_lines_seq_key UNIQUE (payout_id, seq)
);

CREATE TABLE IF NOT EXISTS payments.payout_looks (
	provider        text        NOT NULL,
	account         text        NOT NULL,
	mode            text        NOT NULL,
	ended_at        timestamptz,
	failed_at       timestamptz,
	trouble         text,
	lines_failed_at timestamptz,
	lines_trouble   text,
	CONSTRAINT payout_looks_pkey PRIMARY KEY (provider, account, mode)
);
"#;

pub(crate) fn with_tables(ddl: Ddl) -> Ddl {
    ddl.sql(TABLES_DDL).index(
        "payments.payouts_due_idx",
        "CREATE INDEX payouts_due_idx ON payments.payouts (next_attempt_at) WHERE state = 'reading'",
    )
}

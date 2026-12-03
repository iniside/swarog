use std::collections::BTreeMap;

use sqlx::{PgConnection, PgPool, Postgres, QueryBuilder};
use walletapi::{Balance, Currency};

/// The balance CHECK firing on a row a movement actually UPDATEs: one constraint carries
/// BOTH bounds, so this covers a debit below zero against an EXISTING balance and a credit
/// past the ceiling. It is not the whole 409 — a debit for a `(player, currency)` with no
/// row reaches no CHECK at all; [`Store::apply_balance_tx`] decides that itself
/// ([`BalanceError::OutOfRange`]), and both verdicts share one message. Matched on the
/// constraint NAME so no unrelated future CHECK rides this 409 mapping.
pub(crate) fn is_out_of_range(e: &sqlx::Error) -> bool {
    e.as_database_error().is_some_and(|db| {
        db.code().as_deref() == Some("23514") && db.constraint() == Some("balances_amount_check")
    })
}

/// The caller named a currency the catalog does not hold. The FK is named EXPLICITLY in
/// the DDL, rather than left to Postgres's auto-naming, so this matches a constraint we own.
pub(crate) fn is_unknown_currency(e: &sqlx::Error) -> bool {
    e.as_database_error().is_some_and(|db| {
        db.code().as_deref() == Some("23503") && db.constraint() == Some("balances_currency_fkey")
    })
}

/// "Invalid text representation": the contract carries `player_id: String` while the
/// columns are `uuid`, so a malformed id arrives as this SQLSTATE from the `$n::uuid` cast
/// — without the arm it is a 500 instead of a 400.
pub(crate) fn is_invalid_uuid(e: &sqlx::Error) -> bool {
    matches!(e, sqlx::Error::Database(db) if db.code().as_deref() == Some("22P02"))
}

/// Why [`Store::apply_balance_tx`] refused the movement. The two named variants are the
/// verdicts it decides ITSELF, on the missing-row debit path where no statement that could
/// carry the right SQLSTATE ever runs; everything else is the DB's own answer.
#[derive(Debug)]
pub(crate) enum BalanceError {
    /// The catalog does not hold the currency — the `is_unknown_currency` verdict (400).
    UnknownCurrency,
    /// The movement lands outside `balances_amount_check` — the `is_out_of_range`
    /// verdict (409).
    OutOfRange,
    Sql(sqlx::Error),
}

/// Per-player advisory lock key: FNV-1a over a `wallet.player/` namespace plus the uuid
/// normalized to Postgres's uuid-equality form, so every spelling the `$1::uuid` row SQL
/// treats as one player takes the SAME lock.
fn wallet_player_lock_key(player_id: &str) -> i64 {
    const OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0000_0100_0000_01b3;
    let hex: Vec<u8> = player_id
        .bytes()
        .filter(u8::is_ascii_hexdigit)
        .map(|b| b.to_ascii_lowercase())
        .collect();
    let normalized: &[u8] = if hex.len() == 32 { &hex } else { player_id.as_bytes() };
    let mut h = OFFSET_BASIS;
    for b in b"wallet.player/".iter().copied().chain(normalized.iter().copied()) {
        h ^= b as u64;
        h = h.wrapping_mul(PRIME);
    }
    h as i64
}

/// The ledger row a duplicate `idempotency_key` collides with; `player_id` is the
/// DB-canonical text of the stored uuid.
pub(crate) struct ExistingMovement {
    pub(crate) player_id: String,
    pub(crate) currency: String,
    pub(crate) delta: i64,
    pub(crate) reason: String,
    pub(crate) balance_after: i64,
}

/// An operator's create naming a code the catalog already holds: the primary key, named
/// `currencies_pkey` explicitly in the DDL, as 23505.
pub(crate) fn is_duplicate_currency(e: &sqlx::Error) -> bool {
    e.as_database_error().is_some_and(|db| {
        db.code().as_deref() == Some("23505") && db.constraint() == Some("currencies_pkey")
    })
}

/// What [`Store::write_currency_tx`] does with a code the catalog already holds. The clause
/// is a fixed string per variant, never caller data.
#[derive(Clone, Copy)]
pub(crate) enum OnConflict {
    /// An operator's create: the existing row stays as it is and the insert fails with
    /// [`is_duplicate_currency`]'s 23505, never an overwrite and never a silent skip.
    Refuse,
    /// The dev seed: guarantee the code EXISTS, leave an operator's edits alone.
    Skip,
}

impl OnConflict {
    fn clause(self) -> &'static str {
        match self {
            OnConflict::Refuse => "",
            OnConflict::Skip => "ON CONFLICT (code) DO NOTHING",
        }
    }
}

/// One ledger row as the admin ledger tables show it. `seq` is the keyset the pages are
/// cut on (`at` can disagree with it under concurrency); `id` is the movement's tx id; `at`
/// is UTC, to the minute.
pub(crate) struct LedgerEntry {
    pub(crate) seq: i64,
    pub(crate) id: String,
    pub(crate) player_id: String,
    pub(crate) at: String,
    pub(crate) currency: String,
    pub(crate) delta: i64,
    pub(crate) balance_after: i64,
    pub(crate) reason: String,
}

/// One catalog currency with its circulation, a row of the Economy page's Currencies panel.
pub(crate) struct CurrencyStats {
    pub(crate) code: String,
    pub(crate) display_name: String,
    pub(crate) kind: String,
    /// `sum(amount)` as Postgres's decimal text: the sum of `bigint` is `numeric`, and many
    /// balances near the per-row ceiling exceed `i64`.
    pub(crate) supply: String,
    /// The players holding more than zero of it.
    pub(crate) holders: i64,
}

/// What [`Store::ledger`] narrows the ledger to; `None` narrows nothing. Every id is the
/// caller's text, cast to `uuid` in the statement.
#[derive(Default)]
pub(crate) struct LedgerFilter<'a> {
    /// One player's movements.
    pub(crate) player: Option<&'a str>,
    /// The movements of a player with this id, or the one movement with this tx id.
    pub(crate) player_or_tx: Option<&'a str>,
    pub(crate) currency: Option<&'a str>,
    /// Movements with exactly this reason.
    pub(crate) reason: Option<&'a str>,
    /// Movements whose idempotency key starts with this prefix.
    pub(crate) key_prefix: Option<&'a str>,
}

impl LedgerFilter<'_> {
    fn push_where(&self, qb: &mut QueryBuilder<Postgres>) {
        qb.push(" WHERE true");
        if let Some(p) = self.player {
            qb.push(" AND player_id = ").push_bind(p.to_string()).push("::uuid");
        }
        if let Some(s) = self.player_or_tx {
            qb.push(" AND (player_id = ").push_bind(s.to_string()).push("::uuid OR id = ");
            qb.push_bind(s.to_string()).push("::uuid)");
        }
        if let Some(c) = self.currency {
            qb.push(" AND currency = ").push_bind(c.to_string());
        }
        if let Some(r) = self.reason {
            qb.push(" AND reason = ").push_bind(r.to_string());
        }
        if let Some(k) = self.key_prefix {
            qb.push(" AND starts_with(idempotency_key, ").push_bind(k.to_string()).push(")");
        }
    }
}

/// One page of [`Store::ledger`]. The read decides `next_after` itself — it asks for
/// one row PAST the page — so no caller can mistake a full page for a whole history.
pub(crate) struct LedgerPage {
    pub(crate) rows: Vec<LedgerEntry>,
    /// The `seq` the next page starts below; `None` when no older row exists.
    pub(crate) next_after: Option<i64>,
}

/// The rows of one [`Store::ledger`] page. The ledger grows with every movement, so the
/// bound lives HERE, in the statement, and not in a caller that could forget it.
pub(crate) const LEDGER_PAGE_SIZE: i64 = 25;

/// Every write takes `&mut PgConnection`, never the pool, so the one movement authority
/// runs identically under a pool-owned transaction and under the event plane's HANDED
/// delivery transaction; reads use the pool.
pub(crate) struct Store {
    pub(crate) pool: PgPool,
}

impl Store {
    /// The dedup gate: it runs BEFORE the balance moves, because a duplicate key detected
    /// afterwards is money already moved twice. `None` is that gate firing (the key was
    /// used), not an error.
    ///
    /// `balance_after` is a placeholder `0` until [`Store::set_balance_after_tx`], and the
    /// returned player id is the DB-canonical spelling, so the emitted `wallet.changed`
    /// carries it rather than the caller's.
    pub(crate) async fn insert_ledger_tx(
        &self,
        conn: &mut PgConnection,
        idempotency_key: &str,
        player_id: &str,
        currency: &str,
        delta: i64,
        reason: &str,
    ) -> Result<Option<(String, String)>, sqlx::Error> {
        sqlx::query_as(
            "INSERT INTO wallet.ledger \
                 (idempotency_key, player_id, currency, delta, reason, balance_after) \
             VALUES ($1, $2::uuid, $3, $4, $5, 0) \
             ON CONFLICT (idempotency_key) DO NOTHING \
             RETURNING id::text, player_id::text",
        )
        .bind(idempotency_key)
        .bind(player_id)
        .bind(currency)
        .bind(delta)
        .bind(reason)
        .fetch_optional(&mut *conn)
        .await
    }

    /// Taken ON THE TX CONNECTION — a separate pool connection would lose the
    /// serialization — and released at commit/rollback.
    pub(crate) async fn lock_player_tx(
        &self,
        conn: &mut PgConnection,
        player_id: &str,
    ) -> Result<(), sqlx::Error> {
        sqlx::query("SELECT pg_advisory_xact_lock($1)")
            .bind(wallet_player_lock_key(player_id))
            .execute(&mut *conn)
            .await?;
        Ok(())
    }

    /// `true` once this player's deletion tombstone is committed. A plain read: its caller
    /// holds [`Store::lock_player_tx`] first, so the sweep either committed before the read
    /// or waits for the caller's transaction.
    pub(crate) async fn is_player_purged_tx(
        &self,
        conn: &mut PgConnection,
        player_id: &str,
    ) -> Result<bool, sqlx::Error> {
        let found: Option<i32> =
            sqlx::query_scalar("SELECT 1 FROM wallet.purged_players WHERE player_id = $1::uuid")
                .bind(player_id)
                .fetch_optional(&mut *conn)
                .await?;
        Ok(found.is_some())
    }

    /// The purge backlog: tombstones the sweep still owes work
    /// on, and the oldest one's UTC day `YYYY-MM-DD` (`""` when nothing is outstanding).
    /// `purged_players_pending_idx` serves the predicate, so the cost tracks
    /// outstanding work rather than the permanent row per deleted player.
    pub(crate) async fn pending_purges(&self) -> Result<(i64, String), sqlx::Error> {
        let (count, oldest) = sqlx::query_as::<_, (i64, Option<String>)>(
            "SELECT count(*)::bigint, to_char(min(created_at) AT TIME ZONE 'UTC', 'YYYY-MM-DD') \
             FROM wallet.purged_players WHERE swept_at IS NULL",
        )
        .fetch_one(&self.pool)
        .await?;
        Ok((count, oldest.unwrap_or_default()))
    }

    /// Each ref's balance of `currency` in one statement, keyed by the ref exactly as given;
    /// a ref holding no row of it is left out. The caller bounds `refs` and passes uuids only:
    /// whether a malformed ref fails the batch depends on the plan.
    pub(crate) async fn balances_by_player(
        &self,
        refs: &[String],
        currency: &str,
    ) -> Result<BTreeMap<String, i64>, sqlx::Error> {
        let rows: Vec<(String, i64)> = sqlx::query_as(
            "SELECT r.id, b.amount \
             FROM unnest($1::text[]) AS r(id) \
             JOIN wallet.balances b ON b.player_id = r.id::uuid AND b.currency = $2",
        )
        .bind(refs)
        .bind(currency)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.into_iter().collect())
    }

    /// The amount of `currency` debited in the last 24 hours, as decimal digits ("0" when
    /// none): `sum(-delta)` over movements with `delta < 0`, so an operator's revoke counts
    /// as spent. Text because the sum of bigints is a numeric that can pass `i64`.
    ///
    /// Exact and unindexed: the only ledger index is `ledger_player_seq_idx (player_id, seq
    /// DESC)`, so each call scans every ledger row. A `ledger (at)` index is the missing
    /// piece (`docs/todo/wallet.md`).
    pub(crate) async fn spent_last_day(&self, currency: &str) -> Result<String, sqlx::Error> {
        sqlx::query_scalar(
            "SELECT COALESCE(sum(-delta), 0)::text FROM wallet.ledger \
             WHERE delta < 0 AND currency = $1 AND at > now() - interval '24 hours'",
        )
        .bind(currency)
        .fetch_one(&self.pool)
        .await
    }

    /// Re-reads the row that won the key, ON THE SAME CONNECTION as the losing INSERT.
    /// Under READ COMMITTED (the default, unchanged here) that INSERT waited for the
    /// conflicting transaction and this statement takes a fresh snapshot afterwards, so the
    /// row is visible; under REPEATABLE READ it would be `None` — hence the caller's
    /// explicit arm instead of an `unwrap`.
    pub(crate) async fn existing_ledger_tx(
        &self,
        conn: &mut PgConnection,
        idempotency_key: &str,
    ) -> Result<Option<ExistingMovement>, sqlx::Error> {
        let row: Option<(String, String, i64, String, i64)> = sqlx::query_as(
            "SELECT player_id::text, currency, delta, reason, balance_after \
               FROM wallet.ledger WHERE idempotency_key = $1",
        )
        .bind(idempotency_key)
        .fetch_optional(&mut *conn)
        .await?;
        Ok(row.map(
            |(player_id, currency, delta, reason, balance_after)| ExistingMovement {
                player_id,
                currency,
                delta,
                reason,
                balance_after,
            },
        ))
    }

    /// Applies the SIGNED `delta`, UPDATE first: Postgres evaluates a table CHECK against the
    /// TENTATIVE INSERT row before it detects the conflict and routes to `DO UPDATE`, so an
    /// upsert alone trips `balances_amount_check` on a negative `$3` whatever the balance is.
    ///
    /// The upsert survives as the zero-rows-matched fallback for a CREDIT, keeping the
    /// missing-row behaviour: a first-ever credit lands (two concurrent ones both miss the
    /// UPDATE, one INSERTs and the other takes `DO UPDATE`, so neither is lost) and an unknown
    /// currency is 23503 → 400.
    ///
    /// A DEBIT never reaches that fallback: with no row the outcome is already decided, and
    /// the tentative negative row trips `balances_amount_check` BEFORE the FK trigger runs, so
    /// an unknown currency would answer 409 where the contract (and the credit direction)
    /// promises 400. The catalog probe therefore decides both verdicts explicitly, and it runs
    /// HERE — after an UPDATE that matched nothing and so left the caller's transaction
    /// usable, never after a statement that could have aborted it into 25P02. A debit racing
    /// the FIRST-EVER credit for its `(player, currency)` is still [`BalanceError::OutOfRange`]
    /// (409) even if that credit commits in between — no key is consumed, so the caller
    /// retries.
    ///
    /// This statement takes no lock of its own (the caller holds [`Store::lock_player_tx`]):
    /// a single `amount + $delta` means the row lock serializes concurrent movements on one
    /// `(player, currency)` and the CHECK rejects the loser.
    pub(crate) async fn apply_balance_tx(
        &self,
        conn: &mut PgConnection,
        player_id: &str,
        currency: &str,
        delta: i64,
    ) -> Result<i64, BalanceError> {
        let updated: Option<(i64,)> = sqlx::query_as(
            "UPDATE wallet.balances SET amount = amount + $3, updated_at = now() \
              WHERE player_id = $1::uuid AND currency = $2 \
             RETURNING amount",
        )
        .bind(player_id)
        .bind(currency)
        .bind(delta)
        .fetch_optional(&mut *conn)
        .await
        .map_err(BalanceError::Sql)?;
        if let Some((amount,)) = updated {
            return Ok(amount);
        }

        if delta < 0 {
            let known = self
                .currency_exists_tx(conn, currency)
                .await
                .map_err(BalanceError::Sql)?;
            return Err(if known {
                BalanceError::OutOfRange
            } else {
                BalanceError::UnknownCurrency
            });
        }

        let (amount,): (i64,) = sqlx::query_as(
            "INSERT INTO wallet.balances (player_id, currency, amount) VALUES ($1::uuid, $2, $3) \
             ON CONFLICT (player_id, currency) DO UPDATE \
                SET amount = wallet.balances.amount + $3, updated_at = now() \
             RETURNING amount",
        )
        .bind(player_id)
        .bind(currency)
        .bind(delta)
        .fetch_one(&mut *conn)
        .await
        .map_err(BalanceError::Sql)?;
        Ok(amount)
    }

    /// Stamps the balance the movement produced, so a replay of the key answers with the
    /// ORIGINAL result instead of a live read — the latter is what would break
    /// `#[retry_safe]`.
    ///
    /// It ALSO stamps `seq`, and that is why the statement sits HERE: it runs after
    /// [`Store::apply_balance_tx`], i.e. under the balance row lock, so `nextval` is drawn
    /// in balance-application order. The `bigserial` default is assigned during the ledger
    /// INSERT, a full round trip before that lock, so two concurrent credits could order as
    /// (`seq=1`, balance 200), (`seq=2`, balance 100) — a running balance going DOWN on a
    /// credit.
    ///
    /// The sequence is resolved through `pg_get_serial_sequence`, never a literal: the name
    /// a `bigserial` derives is not guaranteed (Postgres deconflicts it, so an existing
    /// `ledger_seq_seq` leaves the column defaulting from `ledger_seq_seq1`) and a hardcoded
    /// name would silently draw from an unrelated counter. It also survives a rename.
    pub(crate) async fn set_balance_after_tx(
        &self,
        conn: &mut PgConnection,
        ledger_id: &str,
        balance_after: i64,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "UPDATE wallet.ledger \
                SET balance_after = $1, \
                    seq = nextval(pg_get_serial_sequence('wallet.ledger', 'seq')) \
              WHERE id = $2::uuid",
        )
        .bind(balance_after)
        .bind(ledger_id)
        .execute(&mut *conn)
        .await?;
        Ok(())
    }

    /// Catalog membership check on a HANDED connection, used by [`Store::apply_balance_tx`]'s
    /// missing-row debit and by the durable starter-grant handler: the pre-check is REQUIRED
    /// there, not defensive. Letting the FK fire aborts the DELIVERY transaction, and then
    /// neither posture is safe — an `Ok` on an aborted transaction fails the plane's
    /// checkpoint `UPDATE` with 25P02, and an `Err` (which the plane's `ROLLBACK TO SAVEPOINT
    /// deliver` does recover) backs the subscription off and pauses it for every subsequent
    /// player. Not firing the FK is the only way to satisfy both; the handler itself lands
    /// with wallet's grant path.
    pub(crate) async fn currency_exists_tx(
        &self,
        conn: &mut PgConnection,
        code: &str,
    ) -> Result<bool, sqlx::Error> {
        let row: Option<i32> = sqlx::query_scalar("SELECT 1 FROM wallet.currencies WHERE code = $1")
            .bind(code)
            .fetch_optional(&mut *conn)
            .await?;
        Ok(row.is_some())
    }

    /// The uuid a purged player's ledger rows are re-owned to. It is an OVERWRITE, never a
    /// NULL (`player_id` is `uuid NOT NULL`: a NULL raises 23502 inside the delivery
    /// transaction and pauses the subscription) and never a DELETE: the ledger is also the
    /// dedup registry ([`Store::insert_ledger_tx`]'s `ON CONFLICT (idempotency_key)`), and
    /// the starter grant's key is `starter:{player_id}` — dropping the row frees that key,
    /// so a `player.registered` redelivery would grant the currency a second time. The nil
    /// uuid can never name a real player: every player id is minted by `gen_random_uuid()`,
    /// which only ever emits version-4 uuids, and nil is version 0.
    pub(crate) const PURGE_SENTINEL: &str = "00000000-0000-0000-0000-000000000000";

    /// Erases one purged player's money: balances go, ledger rows stay under
    /// [`Store::PURGE_SENTINEL`]. Runs on the sweep's handed delivery tx.
    pub(crate) async fn purge_player_tx(
        &self,
        conn: &mut PgConnection,
        player_id: &str,
    ) -> Result<(), sqlx::Error> {
        sqlx::query("DELETE FROM wallet.balances WHERE player_id = $1::uuid")
            .bind(player_id)
            .execute(&mut *conn)
            .await?;
        sqlx::query("UPDATE wallet.ledger SET player_id = $2::uuid WHERE player_id = $1::uuid")
            .bind(player_id)
            .bind(Store::PURGE_SENTINEL)
            .execute(&mut *conn)
            .await?;
        Ok(())
    }

    pub(crate) async fn plant_purged_player_tx(
        &self,
        conn: &mut PgConnection,
        player_id: &str,
        handle: &str,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "INSERT INTO wallet.purged_players (player_id, handle) VALUES ($1::uuid, $2) \
             ON CONFLICT DO NOTHING",
        )
        .bind(player_id)
        .bind(handle)
        .execute(&mut *conn)
        .await?;
        Ok(())
    }

    /// EVERY row, including a currency debited back to zero: the row survives, and hiding
    /// it would make `GET /wallet/me` disagree with the ledger. A malformed id is a miss
    /// (empty list), matching the contract's "an unknown player holds nothing".
    ///
    /// No cursor: the list is bounded by the operator-curated catalog, not by anything a
    /// caller controls, so there is no surplus to silently truncate.
    pub(crate) async fn list_balances(&self, player_id: &str) -> Result<Vec<Balance>, sqlx::Error> {
        let res = sqlx::query_as::<_, (String, i64)>(
            "SELECT currency, amount FROM wallet.balances WHERE player_id = $1::uuid \
              ORDER BY currency",
        )
        .bind(player_id)
        .fetch_all(&self.pool)
        .await;
        match res {
            Ok(rows) => Ok(rows
                .into_iter()
                .map(|(currency, amount)| Balance { currency, amount })
                .collect()),
            Err(e) if is_invalid_uuid(&e) => Ok(Vec::new()),
            Err(e) => Err(e),
        }
    }

    /// No cursor, for the reason in [`Store::list_balances`].
    pub(crate) async fn list_currencies(&self) -> Result<Vec<Currency>, sqlx::Error> {
        let rows: Vec<(String, String, String, i32)> = sqlx::query_as(
            "SELECT code, display_name, kind, decimals FROM wallet.currencies ORDER BY code",
        )
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|(code, display_name, kind, decimals)| Currency {
                code,
                display_name,
                kind,
                decimals,
            })
            .collect())
    }

    /// Every catalog currency in code order with its supply (`sum(amount)`) and holders
    /// (`count(*)` of balances above zero); a currency no one holds reads "0" and 0.
    ///
    /// Exact and unindexed: no index on `wallet.balances` leads with `currency` (its PK is
    /// `(player_id, currency)`), so each call scans every balance row. A
    /// `balances (currency)` index is the missing piece (`docs/todo/wallet.md`).
    pub(crate) async fn currency_stats(&self) -> Result<Vec<CurrencyStats>, sqlx::Error> {
        let rows: Vec<(String, String, String, String, i64)> = sqlx::query_as(
            "SELECT c.code, c.display_name, c.kind, COALESCE(sum(b.amount), 0)::text, \
                    count(*) FILTER (WHERE b.amount > 0) \
               FROM wallet.currencies c \
               LEFT JOIN wallet.balances b ON b.currency = c.code \
              GROUP BY c.code \
              ORDER BY c.code",
        )
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|(code, display_name, kind, supply, holders)| CurrencyStats {
                code,
                display_name,
                kind,
                supply,
                holders,
            })
            .collect())
    }

    /// One page of the movements `filter` selects, newest first by `seq` — drawn under the
    /// balance row lock of each movement's own `(player, currency)`, so it is the exact order
    /// money moved for one pair and statement-execution order across currencies; `at` is
    /// descriptive only (`clock_timestamp()` of the INSERT, a round trip before that lock).
    /// `seq` is monotonic but GAPPED, so the keyset is "below `after`", never an offset.
    ///
    /// The page is [`LEDGER_PAGE_SIZE`] rows. The statement asks for one row more and drops
    /// it, so the page carries whether older movements exist. A one-player page reads
    /// `ledger_player_seq_idx`; without a player it scans: no index leads with `seq`
    /// (`docs/todo/wallet.md`).
    ///
    /// A malformed id is a miss (an empty page), the same answer [`Store::list_balances`]
    /// gives, so a tab on a bad uuid renders empty instead of a 500.
    pub(crate) async fn ledger(
        &self,
        filter: &LedgerFilter<'_>,
        after: Option<i64>,
    ) -> Result<LedgerPage, sqlx::Error> {
        let mut qb = QueryBuilder::<Postgres>::new(
            "SELECT seq, id::text, player_id::text, \
                    to_char(at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI'), \
                    currency, delta, balance_after, reason \
               FROM wallet.ledger",
        );
        filter.push_where(&mut qb);
        if let Some(after) = after {
            qb.push(" AND seq < ").push_bind(after);
        }
        qb.push(" ORDER BY seq DESC LIMIT ").push_bind(LEDGER_PAGE_SIZE + 1);
        let res = qb
            .build_query_as::<(i64, String, String, String, String, i64, i64, String)>()
            .fetch_all(&self.pool)
            .await;
        match res {
            Ok(mut rows) => {
                let more = rows.len() as i64 > LEDGER_PAGE_SIZE;
                rows.truncate(LEDGER_PAGE_SIZE as usize);
                let rows: Vec<LedgerEntry> = rows
                    .into_iter()
                    .map(|(seq, id, player_id, at, currency, delta, balance_after, reason)| LedgerEntry {
                        seq,
                        id,
                        player_id,
                        at,
                        currency,
                        delta,
                        balance_after,
                        reason,
                    })
                    .collect();
                let next_after = if more { rows.last().map(|e| e.seq) } else { None };
                Ok(LedgerPage { rows, next_after })
            }
            Err(e) if is_invalid_uuid(&e) => Ok(LedgerPage {
                rows: Vec::new(),
                next_after: None,
            }),
            Err(e) => Err(e),
        }
    }

    /// How many movements `filter` selects, all pages: an exact `count(*)`, which without a
    /// player or tx id scans the whole ledger. A malformed id counts 0, as [`Store::ledger`]
    /// reads it empty.
    pub(crate) async fn ledger_count(&self, filter: &LedgerFilter<'_>) -> Result<i64, sqlx::Error> {
        let mut qb = QueryBuilder::<Postgres>::new("SELECT count(*) FROM wallet.ledger");
        filter.push_where(&mut qb);
        match qb.build_query_scalar::<i64>().fetch_one(&self.pool).await {
            Ok(n) => Ok(n),
            Err(e) if is_invalid_uuid(&e) => Ok(0),
            Err(e) => Err(e),
        }
    }

    /// An over-long `code`/`display_name`/`kind` or an out-of-range `decimals` is one of the
    /// named `currencies_*` CHECKs as 23514; an existing `code` under [`OnConflict::Refuse`] is
    /// [`is_duplicate_currency`]. None can be mistaken for
    /// insufficient funds: `is_out_of_range` is constraint-named to `balances_amount_check`.
    pub(crate) async fn write_currency_tx(
        &self,
        conn: &mut PgConnection,
        code: &str,
        display_name: &str,
        kind: &str,
        decimals: i32,
        on_conflict: OnConflict,
    ) -> Result<(), sqlx::Error> {
        let stmt = format!(
            "INSERT INTO wallet.currencies (code, display_name, kind, decimals) \
             VALUES ($1, $2, $3, $4) {}",
            on_conflict.clause()
        );
        sqlx::query(sqlx::AssertSqlSafe(stmt))
            .bind(code)
            .bind(display_name)
            .bind(kind)
            .bind(decimals)
            .execute(&mut *conn)
            .await?;
        Ok(())
    }
}

//! The SQL layer for the `accounts` schema — pure persistence, no event/bus
//! knowledge (port of Go's `modules/accounts/store.go`). Write paths that must be
//! atomic with the `user.registered` durable event append take `&mut PgConnection` so the
//! caller (the service) owns the transaction; reads use the pool.

use base64::Engine as _;
use rand::RngCore as _;
use sqlx::{PgConnection, PgPool};

mod agents;
mod pats;
mod profile;
mod sessions;
pub(crate) use agents::{AccountState, AgentInsert, AgentRow, Suspender, SUSPENDED_BY_OPERATOR, SUSPENDED_BY_PARENT};
pub(crate) use pats::{ActivePat, NewPat};

/// The access token lifetime as the `int4` the SQL intervals bind. Short on purpose: a
/// leaked bearer dies within minutes and the client renews through its rotating refresh
/// token.
pub(crate) const ACCESS_TTL_MINUTES: i32 = accountsapi::ACCESS_TTL_MINUTES as i32;

/// The HARD life of a refresh family, applied in SQL when a family is born. A rotation
/// never extends it — see [`Store::insert_refresh_successor_tx`].
pub(crate) const REFRESH_TTL_DAYS: i32 = 30;

/// How long after its rotation a consumed refresh token still answers with the
/// successor it recorded instead of being treated as theft. The failure this covers is
/// a client that rotated and lost the RESPONSE (mobile handoff, a 429 from the
/// gateway's rate limiter), not two racing dials. `f64` because Postgres'
/// `make_interval(secs => …)` takes double precision.
pub(crate) const REFRESH_GRACE_SECONDS: f64 = 30.0;

/// How long a `begin_delete` confirmation ticket stays live. Short for the same reason
/// the OAuth state store's window is: it exists to carry one user confirmation across a
/// couple of screens, not to be stored.
pub(crate) const DELETE_TICKET_TTL_MINUTES: i32 = 10;

/// The lifetime the API reports for a freshly minted access token, derived from the
/// SAME constant the token's `exp` and its family's `access_expires_at` apply, so the
/// number a client schedules against cannot drift from the token's.
pub(crate) fn access_expires_in_secs() -> i64 {
    i64::from(ACCESS_TTL_MINUTES) * 60
}

/// The product-scoped identity row (`accounts.users`). Module-private: the wire
/// types (`Session`/`MeView`) live in `accountsapi`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct User {
    pub id: String,
    pub display_name: String,
    pub profile_name: Option<String>,
    pub show_profile_name: bool,
}

/// Typed store outcomes the service maps onto `opsapi::Status` (Go's ErrEmailTaken /
/// ErrInvalidCredentials / ErrIdentityLinked, as enums instead of sentinel errors).
#[derive(Debug, thiserror::Error)]
pub(crate) enum StoreError {
    /// A `(provider, subject)` unique violation on registration/linking.
    #[error("identity already registered")]
    Taken,
    /// Every minting attempt for this display name collided on the handle index.
    #[error("no free handle for this display name")]
    HandleExhausted,
    #[error(transparent)]
    Db(#[from] sqlx::Error),
}

/// `true` for a Postgres unique violation (23505) — a duplicate email / an already
/// linked external identity (Go's `isUniqueViolation`).
pub(crate) fn is_unique_violation(e: &sqlx::Error) -> bool {
    matches!(e, sqlx::Error::Database(db) if db.code().as_deref() == Some("23505"))
}

/// `true` for a Postgres foreign-key violation (23503) — on the delete-ticket upsert or
/// a browser session insert, a user that no longer exists.
pub(crate) fn is_foreign_key_violation(e: &sqlx::Error) -> bool {
    matches!(e, sqlx::Error::Database(db) if db.code().as_deref() == Some("23503"))
}

/// `true` for a Postgres invalid-text-representation (22P02) — an id the `::uuid` cast
/// could not parse. The delete path folds it into the same `NotFound` an unknown user
/// gets, rather than a 500 (friends' precedent).
pub(crate) fn is_invalid_uuid(e: &sqlx::Error) -> bool {
    matches!(e, sqlx::Error::Database(db) if db.code().as_deref() == Some("22P02"))
}

/// How many discriminators one display name may try before minting fails. The primary
/// key of `accounts.handles` is the mint-time freeness check: each attempt INSERTs a
/// claim and reads back whether the key accepted it, so there is no window between a
/// check and the write for a concurrent registration — or for a deletion's permanent
/// reservation — to slip through. `accounts.users`' `accounts_handle_idx` is a second,
/// DB-level constraint on the same pair (`Module::migrate` asserts every user is
/// claimed so it can never trip). A name whose free discriminators are thinned by
/// reservations fails minting sooner; that is the cost of never recycling a handle.
const HANDLE_MINT_ATTEMPTS: usize = 8;

/// One four-digit discriminator candidate, `"0000"`..=`"9999"`.
fn new_discriminator() -> String {
    format!("{:04}", rand::rngs::OsRng.next_u32() % 10_000)
}

/// True for the canonical 8-4-4-4-12 hex spelling — a STRICT subset of what the uuid
/// cast parses, so an id rejected here is one Postgres could still have parsed (a
/// braced spelling), never the reverse. The batch lookup filters with this before
/// binding: ONE malformed element fails the whole statement (22P02), which would turn
/// a caller's stale id into an error instead of an omission.
pub(crate) fn is_canonical_uuid(s: &str) -> bool {
    s.len() == 36
        && s.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_hexdigit(),
        })
}

/// Splits `"Name#1234"` into its name and discriminator halves. The LAST `'#'` divides
/// them — a display name may contain one. `None` for anything that is not a name plus
/// exactly four digits.
fn split_handle(handle: &str) -> Option<(&str, &str)> {
    let (name, disc) = handle.rsplit_once('#')?;
    if name.is_empty() || disc.len() != 4 || !disc.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some((name, disc))
}

/// The one projection every [`accountsapi::UserSummary`] read shares: the summary
/// columns plus the newest live access token's expiry over the user's token families,
/// rendered RFC3339 (empty when none). `max(...)` over a join FILTERED to live families,
/// so one statement answers for a whole batch — never a per-user follow-up query.
const SUMMARY_SELECT: &str = "SELECT p.id::text, p.display_name, p.discriminator, \
     p.profile_name, p.show_profile_name, \
     coalesce(to_char(max(f.access_expires_at) AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"'), '') \
       FROM accounts.users p \
       LEFT JOIN accounts.token_families f ON f.user_id = p.id AND f.access_expires_at > now() ";

/// `(client_id, iat, audience, root_domains, display_name, discriminator)` of one mint.
type MintRow = (String, i64, String, Vec<String>, String, String);

/// What [`Store::mint_access_tx`] stamped for one access token, with the claims read in the
/// same statement: the family's client and that client's audience and root domains, and the
/// family user's handle.
pub(crate) struct MintedAccess {
    pub(crate) client_id: String,
    /// Unix seconds.
    pub(crate) iat: i64,
    pub(crate) audience: String,
    pub(crate) root_domains: Vec<String>,
    pub(crate) handle: String,
}

/// The outcome of [`Store::mint_access_tx`].
pub(crate) enum MintAccess {
    Minted(MintedAccess),
    /// The user or its parent is suspended ([`Store::suspended_tx`]); nothing was stamped.
    Suspended,
}

/// The ONE rendering of a `"Name#1234"` handle.
pub(crate) fn render_handle(display_name: &str, discriminator: &str) -> String {
    format!("{display_name}#{discriminator}")
}

/// A `timestamptz` column rendered as the RFC3339 instant the wire types here carry.
fn rfc3339(column: &str) -> String {
    format!("to_char({column} AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"')")
}

type SummaryColumns = (String, String, String, Option<String>, bool, String);

fn summary_of(row: SummaryColumns) -> accountsapi::UserSummary {
    let (user_id, display_name, discriminator, profile_name, show_profile_name, online_until) = row;
    accountsapi::UserSummary {
        handle: render_handle(&display_name, &discriminator),
        user_id,
        display_name,
        profile_name,
        show_profile_name,
        online_until,
    }
}

/// Domain-separated stable FNV-1a key for serializing every writer of one external
/// `(provider, subject)` identity. Hash collisions only add serialization.
pub(crate) fn identity_lock_key(provider: &str, subject: &str) -> i64 {
    const OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0000_0100_0000_01b3;
    let mut hash = OFFSET_BASIS;
    for byte in b"accounts.identity.v1\0"
        .iter()
        .chain(provider.as_bytes())
        .chain([0].iter())
        .chain(subject.as_bytes())
    {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(PRIME);
    }
    hash as i64
}

/// Domain-separated stable FNV-1a key for serializing every writer of one USER's
/// identity set. Distinct from [`identity_lock_key`] on purpose: that one serializes
/// writers of a single `(provider, subject)`, which two links of DIFFERENT providers
/// to the same user never share — only this key makes them mutually exclusive.
pub(crate) fn user_lock_key(user_id: &str) -> i64 {
    const OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0000_0100_0000_01b3;
    let mut hash = OFFSET_BASIS;
    for byte in b"accounts.user.v1\0".iter().chain(user_id.as_bytes()) {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(PRIME);
    }
    hash as i64
}

/// What a link attempt did to `accounts.identities`, so the caller decides whether
/// anything happened without asking the database a second time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LinkOutcome {
    /// The identity row was inserted by this call.
    Linked,
    /// The identity already belonged to this user; nothing was written.
    AlreadyLinked,
}

/// A fresh opaque bearer token: 32 random bytes, base64url without padding — Go's
/// `newToken` byte-for-byte (43 chars).
pub(crate) fn new_token() -> String {
    let mut b = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut b);
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b)
}

/// The stored facts about one presented refresh token, read after a rotation attempt
/// declined it. Booleans are evaluated by Postgres against the SAME `now()` the failed
/// UPDATE used, so the classification cannot disagree with the predicate that produced
/// it.
pub(crate) struct RefreshRow {
    pub user_id: String,
    pub family_id: String,
    /// The successor recorded when this token was consumed.
    pub replaced_by: Option<String>,
    pub used: bool,
    pub used_within_grace: bool,
    pub expired: bool,
}

/// What a presented refresh token earns. The ONE decision every refresh outcome comes
/// from — deliberately pure, so the theft branch is executable without a database.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum RefreshVerdict {
    /// The token was live and unused: it is now consumed in favour of `successor`.
    Rotate { user_id: String, family_id: String },
    /// A consumed token presented within the grace window — the lost-response case.
    /// The recorded successor is handed back; nothing is revoked.
    GraceReplay {
        user_id: String,
        family_id: String,
        successor: String,
    },
    /// A consumed token presented too late to be a lost response: a stolen credential.
    /// The family dies and the caller still gets the plain 401.
    Revoke { family_id: String },
    /// Unknown or expired — 401, and nothing to revoke.
    Deny,
}

/// Classifies one presentation from the rotation attempt's outcome and the row behind
/// it. `rotated` is [`Store::rotate_refresh_tx`]'s return, `row` is
/// [`Store::refresh_row_tx`]'s, read on the same transaction.
///
/// Every ambiguous state falls through to [`RefreshVerdict::Deny`]: a row that is
/// neither used nor expired yet refused to rotate, and a consumed row with no recorded
/// successor, are both states a single-transaction rotation cannot produce, so the
/// answer is the fail-closed one rather than a guess that hands out a session.
pub(crate) fn classify_presentation(
    rotated: Option<(String, String)>,
    row: Option<RefreshRow>,
) -> RefreshVerdict {
    if let Some((user_id, family_id)) = rotated {
        return RefreshVerdict::Rotate {
            user_id,
            family_id,
        };
    }
    let Some(row) = row else {
        return RefreshVerdict::Deny;
    };
    if row.expired || !row.used {
        return RefreshVerdict::Deny;
    }
    match row.replaced_by {
        Some(successor) if row.used_within_grace => RefreshVerdict::GraceReplay {
            user_id: row.user_id,
            family_id: row.family_id,
            successor,
        },
        Some(_) => RefreshVerdict::Revoke {
            family_id: row.family_id,
        },
        None => RefreshVerdict::Deny,
    }
}

/// One user as the admin portal lists it.
pub(crate) struct UserListRow {
    pub id: String,
    pub display_name: String,
    pub discriminator: String,
    /// `YYYY-MM-DD`, UTC.
    pub created: String,
    pub created_at_micros: i64,
    /// The linked providers, sorted and distinct.
    pub providers: Vec<String>,
    /// Seconds since the user's last token mint, login or refresh, on the database clock;
    /// `None` once every family of the user is revoked or pruned.
    pub last_seen_secs: Option<i64>,
}

/// [`UserListRow`]'s columns, in field order; the providers comma-joined, then the
/// seconds since the newest access token of the user's families expires (negative while
/// it is live).
type UserListColumns = (String, String, String, String, i64, String, Option<i64>);

pub(crate) type MeColumns = (String, String, String, Option<String>, bool, Vec<String>, Vec<String>);

pub(crate) fn me_view_of(row: MeColumns) -> accountsapi::MeView {
    let (user_id, display_name, discriminator, profile_name, show_profile_name, providers, subjects) = row;
    accountsapi::MeView {
        handle: render_handle(&display_name, &discriminator),
        user_id,
        display_name,
        profile_name,
        show_profile_name,
        identities: providers
            .into_iter()
            .zip(subjects)
            .map(|(provider, subject)| accountsapi::IdentityRef { provider, subject })
            .collect(),
    }
}

/// [`UserListRow`]'s projection. The two correlated reads use `identities_user_idx` and
/// `token_families_user_idx`. Every mint, login or refresh, moves its family's
/// `access_expires_at` to [`ACCESS_TTL_MINUTES`] past the mint, so the newest expiry less
/// that TTL is the user's last mint; [`user_list_row`] adds the TTL back.
const USER_LIST_SELECT: &str = "SELECT p.id::text, p.display_name, p.discriminator, \
        to_char(p.created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD'), \
        (EXTRACT(EPOCH FROM p.created_at) * 1000000)::int8, \
        coalesce((SELECT string_agg(DISTINCT i.provider, ',' ORDER BY i.provider) \
                    FROM accounts.identities i WHERE i.user_id = p.id), ''), \
        (SELECT floor(EXTRACT(EPOCH FROM (now() - max(f.access_expires_at))))::int8 \
           FROM accounts.token_families f WHERE f.user_id = p.id) \
   FROM accounts.users p ";

fn user_list_row(row: UserListColumns) -> UserListRow {
    let (id, display_name, discriminator, created, created_at_micros, providers, since_expiry) = row;
    let last_seen_secs = since_expiry.map(|secs| secs + access_expires_in_secs());
    UserListRow {
        id,
        display_name,
        discriminator,
        created,
        created_at_micros,
        providers: providers
            .split(',')
            .filter(|p| !p.is_empty())
            .map(str::to_string)
            .collect(),
        last_seen_secs,
    }
}

/// One page of the admin users list, newest first.
pub(crate) struct UserListing<'a> {
    /// Matches an exact user id, an exact `Name#1234` handle, an exact `dev` email, or a
    /// substring of the display name.
    pub needle: Option<&'a str>,
    /// Only users with an identity of this provider.
    pub provider: Option<&'a str>,
    /// The `(created_at µs, id)` keyset of the last row already shown.
    pub after: Option<(i64, &'a str)>,
    pub limit: i64,
    /// Only "user" or only "agent" accounts.
    pub kind: Option<&'a str>,
    /// Only "active" or only "suspended" accounts (a suspended parent suspends its agents).
    pub status: Option<&'a str>,
}

/// One identity as the admin portal shows it.
pub(crate) struct IdentityRow {
    pub provider: String,
    pub subject: String,
    /// `YYYY-MM-DD`, UTC.
    pub linked: String,
    /// Whole seconds since the newest session minted through it; `None` when none was.
    pub last_used_secs: Option<i64>,
}

/// One refresh family that still grants access: a login on one device, whatever its
/// token rotations.
pub(crate) struct FamilyRow {
    pub family_id: String,
    /// The family's first issue, `YYYY-MM-DD HH24:MI` UTC.
    pub started: String,
    /// The same instant in microseconds since the epoch: the Sessions panel's sort key.
    pub started_us: i64,
    /// Seconds until the last of the family's tokens expires, on the database clock.
    pub expires_in_secs: i64,
    /// The display name of the client the family was minted for.
    pub client: String,
}

/// The tables whose rows each belong to one token family and die at `expires_at`, the
/// children [`Store::prune_expired_token_rows`] drains (alias `c` in [`EXPIRED_CHILD`]).
const PRUNED_FAMILY_CHILDREN: [&str; 1] = ["accounts.refresh_tokens"];

/// A child row (alias `c`) the prune deletes: an expired one, consumed or not.
const EXPIRED_CHILD: &str = "c.expires_at <= now()";

/// [`accountsapi::ACCESS_EXP_LEEWAY`] in whole seconds, as a literal `concat!` can splice into
/// SQL; the assert below keeps it equal to the contract's constant.
macro_rules! access_exp_leeway_secs {
    () => {
        30
    };
}
const _: () = assert!(access_exp_leeway_secs!() == accountsapi::ACCESS_EXP_LEEWAY.as_secs());

/// SQL that holds while the newest access token of a family whose `access_expires_at` is
/// `$col` can still verify. Every verifier floors its clock to whole seconds and accepts a
/// token while that second is at most `exp` plus [`accountsapi::ACCESS_EXP_LEEWAY`]; for the
/// whole-second `exp` [`Store::mint_access_tx`] stores, that is until `exp` plus the leeway
/// plus one second. Revoke all and the prune read this one predicate, so a family is neither
/// skipped by the one nor deleted by the other while its token verifies.
macro_rules! access_verifies {
    ($col:literal) => {
        concat!(
            $col,
            " > now() - interval '",
            access_exp_leeway_secs!(),
            " seconds' - interval '1 second'"
        )
    };
}

/// A family (alias `f`) that no longer grants access ([`granting_families`]): its newest
/// access token can no longer verify and it holds no unexpired refresh token.
const STALE_FAMILY: &str = concat!(
    "NOT (",
    access_verifies!("f.access_expires_at"),
    ") AND NOT EXISTS (SELECT 1 FROM accounts.refresh_tokens t \
                        WHERE t.family_id = f.id AND t.expires_at > now())"
);

/// Negation of [`STALE_FAMILY`] for alias `f`: matches [`granting_families`] for own-session reads.
pub(crate) const LIVE_FAMILY: &str = concat!(
    "(",
    access_verifies!("f.access_expires_at"),
    " OR EXISTS (SELECT 1 FROM accounts.refresh_tokens t \
                   WHERE t.family_id = f.id AND t.expires_at > now()))"
);

pub(crate) const ACCESS_EXPIRES_AT_VERIFIES: &str = access_verifies!("access_expires_at");

/// The token families of user `$1` that still grant access, as one statement
/// selecting `$select` per family and ending in `$tail`. A family grants access while its
/// newest access token can still verify ([`access_verifies`]) or it holds an unexpired
/// refresh token; per family,
/// `since` is when its rows were minted and `expires_at` when they expire. The Sessions panel
/// and Revoke all both read this one predicate, so the panel lists what the modal counts.
macro_rules! granting_families {
    ($select:literal, $tail:literal) => {
        concat!(
            "SELECT ", $select, " FROM (\
               SELECT family_id, issued_at AS since, expires_at, expires_at > now() AS live \
                 FROM accounts.refresh_tokens \
                WHERE user_id = $1::uuid \
               UNION ALL \
               SELECT id, created_at, access_expires_at, ",
            access_verifies!("access_expires_at"),
            " FROM accounts.token_families \
                WHERE user_id = $1::uuid\
             ) AS family_rows \
             GROUP BY family_id HAVING bool_or(live) ",
            $tail,
        )
    };
}

/// How long a revocation row is kept: past it, every token it could refuse has expired.
const REVOCATION_LIFETIME_SECS: i64 = (accountsapi::ACCESS_TTL_MINUTES * 60
    + accountsapi::ACCESS_EXP_LEEWAY.as_secs()
    + accountsapi::REVOCATION_SKEW_MARGIN.as_secs()) as i64;

/// The subject of one `token_revocations` row: every token of a family, or the tokens of a
/// user or client issued at or before the row's `revoked_at`.
pub(crate) enum Revocation<'a> {
    Family(&'a str),
    User(&'a str),
    Client(&'a str),
}

/// Metadata persisted on a newly created `accounts.token_families` row.
#[derive(Clone, Copy, Debug)]
pub(crate) struct SessionMeta<'a> {
    pub(crate) grant_kind: &'a str,
    pub(crate) user_agent: Option<&'a str>,
    pub(crate) ip: Option<&'a str>,
}

impl<'a> SessionMeta<'a> {
    pub(crate) const fn kind(grant_kind: &'a str) -> Self {
        Self { grant_kind, user_agent: None, ip: None }
    }
}

pub(crate) struct Store {
    pub pool: PgPool,
}

type PasswordIdentityRow = (String, String, Option<String>, bool, Option<String>);

impl Store {
    /// Creates a user and its first identity ON THE GIVEN CONNECTION (the caller's
    /// tx), so a failed identity insert rolls back the orphaned user AND the
    /// caller can ride its `user.registered` durable event append on the same tx. A
    /// `(provider, subject)` collision is [`StoreError::Taken`].
    pub async fn insert_user_with_identity_tx(
        &self,
        conn: &mut PgConnection,
        provider: &str,
        subject: &str,
        display_name: &str,
        secret_hash: Option<&str>,
    ) -> Result<User, StoreError> {
        let id = self.mint_user_row_tx(&mut *conn, display_name).await?;
        let display_name = display_name.to_string();
        let res = sqlx::query(
            "INSERT INTO accounts.identities (provider, subject, user_id, secret_hash) \
             VALUES ($1, $2, $3::uuid, $4)",
        )
        .bind(provider)
        .bind(subject)
        .bind(&id)
        .bind(secret_hash)
        .execute(&mut *conn)
        .await;
        match res {
            Ok(_) => Ok(User {
                id,
                display_name,
                profile_name: None,
                show_profile_name: false,
            }),
            Err(e) if is_unique_violation(&e) => Err(StoreError::Taken),
            Err(e) => Err(e.into()),
        }
    }

    /// Claims a free handle for `display_name` and inserts the user row holding it,
    /// answering the new user's id.
    async fn mint_user_row_tx(
        &self,
        conn: &mut PgConnection,
        display_name: &str,
    ) -> Result<String, StoreError> {
        for _ in 0..HANDLE_MINT_ATTEMPTS {
            let discriminator = new_discriminator();
            let Some(id) = self
                .claim_handle_tx(&mut *conn, display_name, &discriminator)
                .await?
            else {
                continue;
            };
            sqlx::query(
                "INSERT INTO accounts.users (id, display_name, discriminator) \
                 VALUES ($1::uuid, $2, $3)",
            )
            .bind(&id)
            .bind(display_name)
            .bind(&discriminator)
            .execute(&mut *conn)
            .await?;
            return Ok(id);
        }
        Err(StoreError::HandleExhausted)
    }

    /// Claims one `(lower(display_name), discriminator)` pair, answering the user id
    /// minted with it, or `None` when the pair is already claimed — by a live user OR
    /// by a deletion's permanent reservation, which are the same row shape and the same
    /// refusal. The id is minted HERE so the claim can precede the user row it belongs
    /// to; the caller inserts that row on the same transaction, so a rollback frees the
    /// claim with it.
    ///
    /// ON CONFLICT DO NOTHING, not a caught 23505: a raised unique violation would abort
    /// the caller's whole transaction, leaving nothing to retry into.
    async fn claim_handle_tx(
        &self,
        conn: &mut PgConnection,
        display_name: &str,
        discriminator: &str,
    ) -> Result<Option<String>, sqlx::Error> {
        let row: Option<(String,)> = sqlx::query_as(
            "INSERT INTO accounts.handles (display_name_lower, discriminator, user_id) \
             VALUES (lower($1), $2, gen_random_uuid()) \
             ON CONFLICT (display_name_lower, discriminator) DO NOTHING \
             RETURNING user_id::text",
        )
        .bind(display_name)
        .bind(discriminator)
        .fetch_optional(&mut *conn)
        .await?;
        Ok(row.map(|(id,)| id))
    }

    /// Mints or re-reads the ONE live delete ticket of a user, answering
    /// `(ticket, expires_at)`. A user already holding a live ticket gets that same
    /// ticket and its original expiry back: the conflict arm keeps the stored values
    /// while they are live and replaces them only once they are not, so a repeated
    /// `begin_delete` can neither invalidate an outstanding confirmation nor extend one
    /// indefinitely. One statement, so two concurrent calls cannot each mint.
    ///
    /// `None` is a `user_id` that names no user — the foreign key's rejection, or an
    /// id the uuid cast could not parse at all; the caller answers `NotFound` for both.
    pub async fn upsert_delete_ticket(
        &self,
        user_id: &str,
        ticket: &str,
    ) -> Result<Option<(String, String)>, sqlx::Error> {
        let res: Result<(String, String), sqlx::Error> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "INSERT INTO accounts.delete_tickets (user_id, ticket, expires_at) \
             VALUES ($1::uuid, $2, now() + make_interval(mins => $3)) \
             ON CONFLICT (user_id) DO UPDATE SET \
               ticket = CASE WHEN accounts.delete_tickets.expires_at > now() \
                             THEN accounts.delete_tickets.ticket ELSE excluded.ticket END, \
               expires_at = CASE WHEN accounts.delete_tickets.expires_at > now() \
                             THEN accounts.delete_tickets.expires_at ELSE excluded.expires_at END \
             RETURNING ticket, {}",
            rfc3339("expires_at")
        )))
        .bind(user_id)
        .bind(ticket)
        .bind(DELETE_TICKET_TTL_MINUTES)
        .fetch_one(&self.pool)
        .await;
        match res {
            Ok(row) => Ok(Some(row)),
            Err(e) if is_foreign_key_violation(&e) || is_invalid_uuid(&e) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Consumes the caller's live delete ticket on the caller's transaction, answering
    /// the DB-canonical spelling of the user id (wallet's precedent: what the receipt
    /// and the event carry is the database's spelling, never the caller's). A ticket
    /// belonging to another user is simply not this user's row, so it reads the same
    /// as an unknown one — the caller owes both the same `NotFound`.
    pub async fn consume_delete_ticket_tx(
        &self,
        conn: &mut PgConnection,
        user_id: &str,
        ticket: &str,
    ) -> Result<Option<String>, sqlx::Error> {
        let row: Option<(String,)> = sqlx::query_as(
            "DELETE FROM accounts.delete_tickets \
              WHERE user_id = $1::uuid AND ticket = $2 AND expires_at > now() \
             RETURNING user_id::text",
        )
        .bind(user_id)
        .bind(ticket)
        .fetch_optional(&mut *conn)
        .await?;
        Ok(row.map(|(id,)| id))
    }

    /// The `"Name#1234"` of a user on the caller's transaction, read from the two
    /// columns the claim was minted against so the reserved pair and the reported handle
    /// cannot disagree.
    pub async fn handle_of_tx(
        &self,
        conn: &mut PgConnection,
        user_id: &str,
    ) -> Result<Option<String>, sqlx::Error> {
        let row: Option<(String, String)> = sqlx::query_as(
            "SELECT display_name, discriminator FROM accounts.users WHERE id = $1::uuid",
        )
        .bind(user_id)
        .fetch_optional(&mut *conn)
        .await?;
        Ok(row.map(|(display_name, discriminator)| render_handle(&display_name, &discriminator)))
    }

    /// Reserves a user's handle FOREVER on the caller's transaction, from the user's
    /// own row — so the reserved pair is by construction the pair the claim holds. The
    /// claim row survives the user: `user_id` goes NULL (the deleted user is not
    /// named by the registry that outlives it) and the pair stays unmintable, since
    /// [`Store::claim_handle_tx`] asks the same primary key.
    ///
    /// The INSERT arm covers a user whose claim predates this table; the UPDATE arm is
    /// the ordinary release. Run BEFORE the user row is deleted — it reads it.
    pub async fn reserve_handle_tx(
        &self,
        conn: &mut PgConnection,
        user_id: &str,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "INSERT INTO accounts.handles (display_name_lower, discriminator, user_id) \
             SELECT lower(display_name), discriminator, NULL \
               FROM accounts.users WHERE id = $1::uuid \
             ON CONFLICT (display_name_lower, discriminator) DO UPDATE SET user_id = NULL",
        )
        .bind(user_id)
        .execute(&mut *conn)
        .await?;
        Ok(())
    }

    /// Writes the permanent deletion receipt on the caller's transaction and answers it.
    pub async fn insert_deletion_receipt_tx(
        &self,
        conn: &mut PgConnection,
        user_id: &str,
        handle: &str,
        ticket: &str,
    ) -> Result<accountsapi::DeleteReceipt, sqlx::Error> {
        let (deleted_at,): (String,) = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "INSERT INTO accounts.deletion_receipts (user_id, handle, ticket) \
             VALUES ($1::uuid, $2, $3) RETURNING {}",
            rfc3339("deleted_at")
        )))
        .bind(user_id)
        .bind(handle)
        .bind(ticket)
        .fetch_one(&mut *conn)
        .await?;
        Ok(accountsapi::DeleteReceipt {
            user_id: user_id.to_string(),
            handle: handle.to_string(),
            deleted_at,
        })
    }

    /// The receipt of an ALREADY completed deletion, matched on the ticket that produced
    /// it — what an internal-edge replay is answered from once the user, and with it
    /// the ticket row, are gone. A different ticket answers nothing, so the receipt can
    /// only be re-read by the call that wrote it.
    pub async fn deletion_receipt_tx(
        &self,
        conn: &mut PgConnection,
        user_id: &str,
        ticket: &str,
    ) -> Result<Option<accountsapi::DeleteReceipt>, sqlx::Error> {
        let row: Option<(String, String, String)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT user_id::text, handle, {} FROM accounts.deletion_receipts \
              WHERE user_id = $1::uuid AND ticket = $2",
            rfc3339("deleted_at")
        )))
        .bind(user_id)
        .bind(ticket)
        .fetch_optional(&mut *conn)
        .await?;
        Ok(row.map(|(user_id, handle, deleted_at)| accountsapi::DeleteReceipt {
            user_id,
            handle,
            deleted_at,
        }))
    }

    /// Deletes the user row on the caller's transaction, answering whether it was
    /// there. Its token families end first through [`Store::kill_user_families_tx`] — THE
    /// user revocation, committing with whatever else this transaction carries — and
    /// the schema's `ON DELETE CASCADE`s take its identities and delete ticket.
    pub async fn delete_user_tx(
        &self,
        conn: &mut PgConnection,
        user_id: &str,
    ) -> Result<bool, sqlx::Error> {
        if self.kill_user_families_tx(conn, user_id).await?.is_none() {
            return Ok(false);
        }
        let res = sqlx::query("DELETE FROM accounts.users WHERE id = $1::uuid")
            .bind(user_id)
            .execute(&mut *conn)
            .await?;
        Ok(res.rows_affected() > 0)
    }

    /// The user and stored hash for a dev identity, or `Ok(None)` when there is no
    /// such identity OR no stored hash — the same "invalid credentials" answer as a
    /// bad password, so the endpoint doesn't leak which emails exist.
    pub async fn password_identity(
        &self,
        email: &str,
    ) -> Result<Option<(User, String)>, sqlx::Error> {
        let row: Option<PasswordIdentityRow> = sqlx::query_as(
            "SELECT p.id::text, p.display_name, p.profile_name, p.show_profile_name, i.secret_hash \
               FROM accounts.identities i \
               JOIN accounts.users p ON p.id = i.user_id \
              WHERE i.provider = $1 AND i.subject = $2",
        )
        .bind(crate::providers::PASSWORD)
        .bind(email)
        .fetch_optional(&self.pool)
        .await?;
        Ok(match row {
            Some((id, display_name, profile_name, show_profile_name, Some(hash))) => Some((
                User {
                    id,
                    display_name,
                    profile_name,
                    show_profile_name,
                },
                hash,
            )),
            _ => None,
        })
    }

    /// Replaces the stored hash of every `password` identity of a user on the caller's
    /// tx, answering their emails (sorted); empty when the user signs in with no password.
    pub async fn set_password_hash_tx(
        &self,
        conn: &mut PgConnection,
        user_id: &str,
        secret_hash: &str,
    ) -> Result<Vec<String>, sqlx::Error> {
        let mut emails: Vec<String> = sqlx::query_scalar(
            "UPDATE accounts.identities SET secret_hash = $3 \
              WHERE provider = $1 AND user_id = $2::uuid \
             RETURNING subject",
        )
        .bind(crate::providers::PASSWORD)
        .bind(user_id)
        .bind(secret_hash)
        .fetch_all(&mut *conn)
        .await?;
        emails.sort_unstable();
        Ok(emails)
    }

    /// The emails of a user's `password` identities, sorted; empty when it has none.
    pub async fn password_emails(&self, user_id: &str) -> Result<Vec<String>, sqlx::Error> {
        sqlx::query_scalar(
            "SELECT subject FROM accounts.identities \
              WHERE provider = $1 AND user_id = $2::uuid ORDER BY subject",
        )
        .bind(crate::providers::PASSWORD)
        .bind(user_id)
        .fetch_all(&self.pool)
        .await
    }

    /// Whether `subject` names a guest identity whose stored digest is exactly
    /// `secret_hash`. Subject and digest are matched in ONE predicate on purpose: an
    /// unknown subject and a wrong secret must be the same answer, and a lookup that
    /// returned the row first would hand its caller the oracle. A SIBLING of
    /// [`Store::password_identity`] rather than a widening of it — that one resolves a
    /// password identity by EMAIL, and a guest subject must never match it.
    pub async fn guest_identity_matches(
        &self,
        subject: &str,
        secret_hash: &str,
    ) -> Result<bool, sqlx::Error> {
        let row: Option<(i32,)> = sqlx::query_as(
            "SELECT 1 FROM accounts.identities \
              WHERE provider = $1 AND subject = $2 AND secret_hash = $3",
        )
        .bind(crate::providers::GUEST)
        .bind(subject)
        .bind(secret_hash)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.is_some())
    }

    /// Takes the transaction-scoped writer lock for one external identity. Callers
    /// make this the first statement after BEGIN, then re-read under the lock.
    pub async fn lock_identity_tx(
        &self,
        conn: &mut PgConnection,
        provider: &str,
        subject: &str,
    ) -> Result<(), sqlx::Error> {
        sqlx::query("SELECT pg_advisory_xact_lock($1)")
            .bind(identity_lock_key(provider, subject))
            .execute(&mut *conn)
            .await?;
        Ok(())
    }

    /// The user an external identity maps to on the caller's locked transaction.
    pub async fn user_by_identity_tx(
        &self,
        conn: &mut PgConnection,
        provider: &str,
        subject: &str,
    ) -> Result<Option<User>, sqlx::Error> {
        let row: Option<(String, String, Option<String>, bool)> = sqlx::query_as(
            "SELECT p.id::text, p.display_name, p.profile_name, p.show_profile_name \
               FROM accounts.identities i \
               JOIN accounts.users p ON p.id = i.user_id \
              WHERE i.provider = $1 AND i.subject = $2",
        )
        .bind(provider)
        .bind(subject)
        .fetch_optional(&mut *conn)
        .await?;
        Ok(row.map(|(id, display_name, profile_name, show_profile_name)| User {
            id,
            display_name,
            profile_name,
            show_profile_name,
        }))
    }

    /// Takes the transaction-scoped writer lock for one USER's identity set. A
    /// caller that takes this AND [`Store::lock_identity_tx`] takes this one FIRST.
    pub async fn lock_user_tx(
        &self,
        conn: &mut PgConnection,
        user_id: &str,
    ) -> Result<(), sqlx::Error> {
        sqlx::query("SELECT pg_advisory_xact_lock($1)")
            .bind(user_lock_key(user_id))
            .execute(&mut *conn)
            .await?;
        Ok(())
    }

    /// Whether `user_id` already holds an identity from a provider other than
    /// `guest`, on the caller's locked transaction. Read BEFORE the link insert:
    /// after it, the answer would include the row being written.
    pub async fn has_real_identity_tx(
        &self,
        conn: &mut PgConnection,
        user_id: &str,
    ) -> Result<bool, sqlx::Error> {
        let row: Option<(i32,)> = sqlx::query_as(
            "SELECT 1 FROM accounts.identities \
              WHERE user_id = $1::uuid AND provider <> $2 LIMIT 1",
        )
        .bind(user_id)
        .bind(crate::providers::GUEST)
        .fetch_optional(&mut *conn)
        .await?;
        Ok(row.is_some())
    }

    /// Attaches an already-verified external identity ON THE CALLER'S transaction,
    /// under the locks the caller took. Same-owner re-link writes nothing
    /// ([`LinkOutcome::AlreadyLinked`]); another owner is [`StoreError::Taken`].
    pub async fn link_identity_tx(
        &self,
        conn: &mut PgConnection,
        user_id: &str,
        provider: &str,
        subject: &str,
    ) -> Result<LinkOutcome, StoreError> {
        if let Some(owner) = self
            .user_by_identity_tx(&mut *conn, provider, subject)
            .await?
        {
            if owner.id == user_id {
                return Ok(LinkOutcome::AlreadyLinked);
            }
            return Err(StoreError::Taken);
        }
        let res = sqlx::query(
            "INSERT INTO accounts.identities (provider, subject, user_id) VALUES ($1, $2, $3::uuid)",
        )
        .bind(provider)
        .bind(subject)
        .bind(user_id)
        .execute(&mut *conn)
        .await;
        match res {
            Ok(_) => Ok(LinkOutcome::Linked),
            Err(e) if is_unique_violation(&e) => Err(StoreError::Taken),
            Err(e) => Err(e.into()),
        }
    }

    /// Stamps identity `(provider, subject)` of `user_id` as used now, on the caller's
    /// tx, answering whether it did. With `secret_hash` the identity must still store that
    /// hash: a password verified against a hash an operator reset has since replaced
    /// stamps nothing, and the caller mints nothing. The UPDATE re-checks the row it
    /// waited on, so a reset committing first is always seen.
    pub async fn stamp_identity_used_tx(
        &self,
        conn: &mut PgConnection,
        provider: &str,
        subject: &str,
        user_id: &str,
        secret_hash: Option<&str>,
    ) -> Result<bool, sqlx::Error> {
        let done = sqlx::query(
            "UPDATE accounts.identities SET last_used_at = now() \
              WHERE provider = $1 AND subject = $2 AND user_id = $3::uuid \
                AND ($4::text IS NULL OR secret_hash = $4)",
        )
        .bind(provider)
        .bind(subject)
        .bind(user_id)
        .bind(secret_hash)
        .execute(&mut *conn)
        .await?;
        Ok(done.rows_affected() == 1)
    }

    /// Starts a NEW token family of `user_id` for `client_id` on the caller's tx, with an
    /// access expiry [`Store::mint_access_tx`] then moves to its first token's `exp`, and
    /// answers its id: `family_id` when given (a code redemption chose it), else a fresh one.
    pub async fn insert_family_tx(
        &self,
        conn: &mut PgConnection,
        user_id: &str,
        client_id: &str,
        family_id: Option<&str>,
        meta: SessionMeta<'_>,
    ) -> Result<String, sqlx::Error> {
        let user_agent = crate::device_codes::sanitize_user_agent(meta.user_agent);
        let ip = meta
            .ip
            .map(|ip| crate::device_codes::bounded(ip, crate::device_codes::MAX_REQUESTED_IP_BYTES));
        sqlx::query_scalar(
            "INSERT INTO accounts.token_families \
               (id, user_id, client_id, grant_kind, user_agent, ip, access_expires_at) \
             VALUES (coalesce($4::uuid, gen_random_uuid()), $1::uuid, $2, $5, $6, $7, \
                     now() + make_interval(mins => $3)) \
             RETURNING id::text",
        )
        .bind(user_id)
        .bind(client_id)
        .bind(ACCESS_TTL_MINUTES)
        .bind(family_id)
        .bind(meta.grant_kind)
        .bind(user_agent.as_deref())
        .bind(ip)
        .fetch_one(&mut *conn)
        .await
    }

    /// Stamps the access token family `family_id` mints next for `user_id`, on the caller's tx:
    /// [`MintAccess::Suspended`] with nothing stamped while `user_id` is suspended
    /// ([`Store::suspended_tx`]), else its [`MintedAccess`], and moves the family's `access_expires_at` to that token's `exp`. A
    /// vanished family surfaces as `RowNotFound`.
    ///
    /// `iat` is the database clock in whole seconds, raised past every live user and
    /// client cut-off of the family ([`Revocation`]): verifiers refuse `iat <= revoked_at`
    /// rounded up, so a token minted after a revocation must carry a later second even when
    /// the revocation was stamped in the same second or ahead of the clock. The caller has
    /// already locked the user row FOR KEY SHARE (and on a login the client row), so this
    /// statement sees every revocation committed before its mint could proceed, and a
    /// revocation still waiting on those locks stamps itself after this mint commits.
    pub async fn mint_access_tx(
        &self,
        conn: &mut PgConnection,
        user_id: &str,
        family_id: &str,
    ) -> Result<MintAccess, sqlx::Error> {
        if self.suspended_tx(&mut *conn, user_id).await? {
            return Ok(MintAccess::Suspended);
        }
        let (client_id, iat, audience, root_domains, display_name, discriminator): MintRow = sqlx::query_as(
            "WITH mint AS ( \
               SELECT f.id, c.audience, c.root_domains, p.display_name, p.discriminator, greatest( \
                        floor(extract(epoch FROM clock_timestamp())), \
                        (SELECT ceil(extract(epoch FROM max(r.revoked_at))) + 1 \
                           FROM accounts.token_revocations r \
                          WHERE r.user_id = f.user_id AND r.expires_at > now()), \
                        (SELECT ceil(extract(epoch FROM max(r.revoked_at))) + 1 \
                           FROM accounts.token_revocations r \
                          WHERE r.client_id = f.client_id AND r.expires_at > now()) \
                      )::int8 AS iat \
                 FROM accounts.token_families f \
                 JOIN accounts.oidc_clients c ON c.client_id = f.client_id \
                 JOIN accounts.users p ON p.id = f.user_id \
                WHERE f.id = $1::uuid \
             ) \
             UPDATE accounts.token_families f \
                SET access_expires_at = to_timestamp(mint.iat) + make_interval(mins => $2), \
                    last_used_at = now() \
               FROM mint \
              WHERE f.id = mint.id \
              RETURNING f.client_id, mint.iat, mint.audience, mint.root_domains, \
                        mint.display_name, mint.discriminator",
        )
        .bind(family_id)
        .bind(ACCESS_TTL_MINUTES)
        .fetch_one(&mut *conn)
        .await?;
        let handle = render_handle(&display_name, &discriminator);
        Ok(MintAccess::Minted(MintedAccess { client_id, iat, audience, root_domains, handle }))
    }

    /// Inserts the first refresh token of family `family_id` on the caller's tx: the only
    /// place a 30-day expiry is ever written.
    pub async fn insert_refresh_root_tx(
        &self,
        conn: &mut PgConnection,
        token: &str,
        user_id: &str,
        family_id: &str,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "INSERT INTO accounts.refresh_tokens (token, user_id, family_id, expires_at) \
             VALUES ($1, $2::uuid, $3::uuid, now() + make_interval(days => $4))",
        )
        .bind(token)
        .bind(user_id)
        .bind(family_id)
        .bind(REFRESH_TTL_DAYS)
        .execute(&mut *conn)
        .await?;
        Ok(())
    }

    /// Consumes `token` and records `successor` as its replacement, returning the
    /// `(user_id, family_id)` it belonged to. Zero rows — an absent, expired or
    /// ALREADY CONSUMED token — is `Ok(None)`, which the caller resolves by re-reading
    /// the row in this same transaction ([`Store::refresh_row_tx`]).
    ///
    /// The predicate is the whole concurrency story: two dials with the same token
    /// serialize on this row, and only the one that finds `used_at IS NULL` rotates.
    ///
    /// Lock order: the token's user row and family row FOR KEY SHARE first, then the
    /// token row. The successor insert and family touch that follow need that user
    /// row too, and an operator revocation ([`Store::lock_user_row_tx`]) and a
    /// self-delete take the user row before the token rows, as a client delete takes
    /// the family row before its tokens; a refresh holding its token while it waits for
    /// either would deadlock with them.
    pub async fn rotate_refresh_tx(
        &self,
        conn: &mut PgConnection,
        token: &str,
        successor: &str,
    ) -> Result<Option<(String, String)>, sqlx::Error> {
        sqlx::query(
            "SELECT 1 FROM accounts.users p \
               JOIN accounts.refresh_tokens t ON t.user_id = p.id \
               JOIN accounts.token_families f ON f.id = t.family_id \
              WHERE t.token = $1 \
                FOR KEY SHARE OF p, f",
        )
        .bind(token)
        .execute(&mut *conn)
        .await?;
        sqlx::query_as(
            "UPDATE accounts.refresh_tokens \
                SET used_at = now(), replaced_by = $2 \
              WHERE token = $1 AND used_at IS NULL AND expires_at > now() \
             RETURNING user_id::text, family_id::text",
        )
        .bind(token)
        .bind(successor)
        .fetch_optional(&mut *conn)
        .await
    }

    /// Whether user `user_id` and its family `family_id` both exist, taking both rows FOR
    /// KEY SHARE on the caller's tx in [`Store::rotate_refresh_tx`]'s order: a token exchange's
    /// subject, so a revocation that deletes either row waits for the exchange's mint, or
    /// commits first and refuses it.
    pub async fn key_share_subject_tx(
        &self,
        conn: &mut PgConnection,
        user_id: &str,
        family_id: &str,
    ) -> Result<bool, sqlx::Error> {
        let row: Option<(i32,)> = sqlx::query_as(
            "SELECT 1 FROM accounts.users p \
               JOIN accounts.token_families f ON f.user_id = p.id \
              WHERE p.id = $1::uuid AND f.id = $2::uuid \
                FOR KEY SHARE OF p, f",
        )
        .bind(user_id)
        .bind(family_id)
        .fetch_optional(&mut *conn)
        .await?;
        Ok(row.is_some())
    }

    /// Inserts the successor of an already-consumed `parent` on the caller's tx. The
    /// user, the family AND the expiry are copied from the parent row rather than
    /// passed in, so a rotation cannot slide the family's hard 30-day bound forward —
    /// a family that renewed its own expiry would never expire at all. A vanished
    /// parent inserts nothing and surfaces as `RowNotFound`.
    pub async fn insert_refresh_successor_tx(
        &self,
        conn: &mut PgConnection,
        token: &str,
        parent: &str,
    ) -> Result<(), sqlx::Error> {
        let _: (String,) = sqlx::query_as(
            "INSERT INTO accounts.refresh_tokens (token, user_id, family_id, expires_at) \
             SELECT $1, user_id, family_id, expires_at \
               FROM accounts.refresh_tokens WHERE token = $2 \
             RETURNING token",
        )
        .bind(token)
        .bind(parent)
        .fetch_one(&mut *conn)
        .await?;
        Ok(())
    }

    /// The facts a failed rotation is classified from, read on the SAME transaction as
    /// the failed UPDATE so no other writer can move the row in between.
    pub async fn refresh_row_tx(
        &self,
        conn: &mut PgConnection,
        token: &str,
    ) -> Result<Option<RefreshRow>, sqlx::Error> {
        let row: Option<(String, String, Option<String>, bool, bool, bool)> = sqlx::query_as(
            "SELECT user_id::text, family_id::text, replaced_by, \
                    used_at IS NOT NULL, \
                    coalesce(used_at > now() - make_interval(secs => $2), false), \
                    expires_at <= now() \
               FROM accounts.refresh_tokens WHERE token = $1",
        )
        .bind(token)
        .bind(REFRESH_GRACE_SECONDS)
        .fetch_optional(&mut *conn)
        .await?;
        Ok(row.map(
            |(user_id, family_id, replaced_by, used, used_within_grace, expired)| RefreshRow {
                user_id,
                family_id,
                replaced_by,
                used,
                used_within_grace,
                expired,
            },
        ))
    }

    /// Revokes one token FAMILY on the caller's tx: its family row, whose deletion takes
    /// every refresh token descended from that login by cascade, and
    /// nothing belonging to the user's other logins, plus a family revocation when the row
    /// existed. Deletion, not a flag: with the rows gone every token of the family answers
    /// as unknown, so a replay can never resurrect the family through the grace window.
    pub async fn kill_family_tx(
        &self,
        conn: &mut PgConnection,
        family_id: &str,
    ) -> Result<(), sqlx::Error> {
        if self.delete_family_tx(conn, family_id).await? {
            self.insert_revocation_tx(conn, Revocation::Family(family_id)).await?;
        }
        Ok(())
    }

    /// Whether the family row existed; deleting it takes its tokens by cascade.
    pub(crate) async fn delete_family_tx(&self, conn: &mut PgConnection, family_id: &str) -> Result<bool, sqlx::Error> {
        let deleted = sqlx::query("DELETE FROM accounts.token_families WHERE id = $1::uuid")
            .bind(family_id)
            .execute(&mut *conn)
            .await?;
        Ok(deleted.rows_affected() > 0)
    }

    /// Writes one `token_revocations` row on the caller's tx, after the locks the caller's
    /// revoke holds and before it deletes the families the row covers. A user or client row
    /// refuses that subject's tokens with `iat <= revoked_at` rounded up to the second (the
    /// verifiers' rule), so every token minted before those locks must fall under it, and
    /// `revoked_at` is the latest of:
    /// - `clock_timestamp()`;
    /// - the newest `iat` any family of the subject was minted with, its `access_expires_at`
    ///   less [`ACCESS_TTL_MINUTES`]: [`Store::mint_access_tx`] raises an `iat` past the
    ///   live cut-offs of BOTH kinds, so it can lead the clock, and a row of the other kind
    ///   stamped by the clock alone would let that token through;
    /// - one second past the ceiling of any live cut-off of the other kind that could have
    ///   raised a PAT JWT via [`Store::lock_active_pat_tx`] for a verifying exchanged PAT;
    /// - one second past the subject's latest live cut-off of the same kind, the `iat` a mint
    ///   after that cut-off carries.
    ///
    /// A family row refuses every token of its family whatever its `iat`, so its stamp
    /// orders nothing.
    pub(crate) async fn insert_revocation_tx(
        &self,
        conn: &mut PgConnection,
        revocation: Revocation<'_>,
    ) -> Result<(), sqlx::Error> {
        let (family, user, client) = match revocation {
            Revocation::Family(id) => (Some(id), None, None),
            Revocation::User(id) => (None, Some(id), None),
            Revocation::Client(id) => (None, None, Some(id)),
        };
        let sql = concat!(
            "INSERT INTO accounts.token_revocations \
                    (family_id, user_id, client_id, revoked_at, expires_at) \
             SELECT $1::uuid, $2::uuid, $3::text, t, t + $4::bigint * interval '1 second' \
               FROM (SELECT greatest( \
                              clock_timestamp(), \
                              (SELECT max(r.revoked_at) + interval '1 second' \
                                 FROM accounts.token_revocations r \
                                WHERE (r.user_id = $2::uuid OR r.client_id = $3::text) \
                                  AND r.expires_at > now()), \
                              (SELECT max(f.access_expires_at) - make_interval(mins => $5) \
                                 FROM accounts.token_families f \
                                WHERE f.user_id = $2::uuid OR f.client_id = $3::text), \
                              (SELECT to_timestamp(ceil(extract(epoch FROM max(r.revoked_at))) + 1) \
                                 FROM accounts.token_revocations r \
                                WHERE $2::uuid IS NOT NULL \
                                  AND r.client_id IS NOT NULL \
                                  AND r.expires_at > now() \
                                  AND EXISTS (SELECT 1 FROM accounts.personal_access_tokens p \
                                               WHERE p.user_id = $2::uuid \
                                                 AND p.revoked_at IS NULL \
                                                 AND p.last_used_at IS NOT NULL \
                                                 AND ",
            access_verifies!("p.access_expires_at"),
            ")), \
                              (SELECT to_timestamp(ceil(extract(epoch FROM max(r.revoked_at))) + 1) \
                                 FROM accounts.token_revocations r \
                                 JOIN accounts.personal_access_tokens p ON p.user_id = r.user_id \
                                WHERE $3::text IS NOT NULL \
                                  AND r.expires_at > now() \
                                  AND p.revoked_at IS NULL \
                                  AND p.last_used_at IS NOT NULL \
                                  AND ",
            access_verifies!("p.access_expires_at"),
            ") \
                            ) AS t) stamp",
        );
        sqlx::query(sql)
            .bind(family)
            .bind(user)
            .bind(client)
            .bind(REVOCATION_LIFETIME_SECS)
            .bind(ACCESS_TTL_MINUTES)
            .execute(&mut *conn)
            .await?;
        Ok(())
    }

    /// Deletes every revocation past its `expires_at` on the delivery tx: no token it could
    /// refuse is still accepted.
    pub async fn prune_expired_revocations(&self, conn: &mut PgConnection) -> Result<u64, sqlx::Error> {
        let res = sqlx::query("DELETE FROM accounts.token_revocations WHERE expires_at <= now()")
            .execute(&mut *conn)
            .await?;
        Ok(res.rows_affected())
    }

    /// Takes the user row FOR UPDATE on the caller's tx, answering whether the user
    /// exists. FOR UPDATE conflicts with the FOR KEY SHARE every login and refresh takes on
    /// that row as its FIRST lock (a login through its family insert's FK, a refresh in
    /// [`Store::rotate_refresh_tx`] before it touches its token), so either one commits
    /// before the lock is granted or waits for the locking transaction to end while it
    /// holds nothing the locker needs next.
    pub async fn lock_user_row_tx(
        &self,
        conn: &mut PgConnection,
        user_id: &str,
    ) -> Result<bool, sqlx::Error> {
        let row: Option<(i32,)> =
            sqlx::query_as("SELECT 1 FROM accounts.users WHERE id = $1::uuid FOR UPDATE")
                .bind(user_id)
                .fetch_optional(&mut *conn)
                .await?;
        Ok(row.is_some())
    }

    /// Whether `family_id` names a token family of `user_id` that has not been revoked.
    pub async fn family_of_user_tx(
        &self,
        conn: &mut PgConnection,
        user_id: &str,
        family_id: &str,
    ) -> Result<bool, sqlx::Error> {
        let row: Option<(i32,)> = sqlx::query_as(
            "SELECT 1 FROM accounts.token_families WHERE id = $1::uuid AND user_id = $2::uuid",
        )
        .bind(family_id)
        .bind(user_id)
        .fetch_optional(&mut *conn)
        .await?;
        Ok(row.is_some())
    }

    /// Revokes every token family of a user on the caller's tx: all its family rows (and
    /// by cascade their refresh tokens), its browser sessions, its authorization codes, and
    /// every access token issued so far through one user revocation. `None`
    /// when there is no such user; otherwise a "did anything end" signal only: deleted
    /// family rows (expired ones included) plus the browser sessions that were still live.
    /// Not a session count.
    ///
    /// Lock order: the user row first ([`Store::lock_user_row_tx`]), then its families
    /// in ascending id (the order every delete of several families takes them, so two such
    /// deletes cannot deadlock), then their token rows — the order every login
    /// and refresh takes them (FOR KEY SHARE on the user, then their own rows). Holding
    /// the user row makes the two deletes one cut: a login or refresh racing this either
    /// committed before the lock was granted and both deletes see its rows, or waits on the
    /// lock and commits after, whole.
    pub async fn kill_user_families_tx(
        &self,
        conn: &mut PgConnection,
        user_id: &str,
    ) -> Result<Option<u64>, sqlx::Error> {
        if !self.lock_user_row_tx(conn, user_id).await? {
            return Ok(None);
        }
        sqlx::query(
            "SELECT 1 FROM accounts.token_families WHERE user_id = $1::uuid ORDER BY id FOR UPDATE",
        )
        .bind(user_id)
        .execute(&mut *conn)
        .await?;
        self.insert_revocation_tx(conn, Revocation::User(user_id)).await?;
        let families = sqlx::query("DELETE FROM accounts.token_families WHERE user_id = $1::uuid")
            .bind(user_id)
            .execute(&mut *conn)
            .await?;
        let browsers = self.delete_user_browser_sessions_tx(conn, user_id).await?;
        // The session delete only sets the codes' session_digest NULL (a redeemed row stays
        // for replay detection): these deletes are what remove the user's codes.
        self.delete_user_oidc_codes_tx(conn, user_id).await?;
        self.delete_user_device_codes_tx(conn, user_id).await?;
        Ok(Some(families.rows_affected() + browsers))
    }

    /// Deletes every browser session of a user, expired ones included, on the caller's
    /// tx, answering how many of them were still live.
    pub async fn delete_user_browser_sessions_tx(
        &self,
        conn: &mut PgConnection,
        user_id: &str,
    ) -> Result<u64, sqlx::Error> {
        let live: i64 = sqlx::query_scalar(
            "WITH gone AS (DELETE FROM accounts.browser_sessions WHERE user_id = $1::uuid \
                           RETURNING expires_at) \
             SELECT count(*) FILTER (WHERE expires_at > now()) FROM gone",
        )
        .bind(user_id)
        .fetch_one(&mut *conn)
        .await?;
        Ok(live as u64)
    }

    /// How many unexpired browser sessions a user holds: what Revoke all ends besides
    /// its families.
    pub async fn live_browser_sessions_tx(
        &self,
        conn: &mut PgConnection,
        user_id: &str,
    ) -> Result<u64, sqlx::Error> {
        let live: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM accounts.browser_sessions \
              WHERE user_id = $1::uuid AND expires_at > now()",
        )
        .bind(user_id)
        .fetch_one(&mut *conn)
        .await?;
        Ok(live as u64)
    }

    /// The token families of a user that still grant access ([`granting_families`]), in
    /// ascending id: those whose newest access token can still verify or that hold an
    /// unexpired refresh token. A family past both grants nothing; the prune sweeps remove
    /// its rows.
    pub async fn revocable_families_tx(
        &self,
        conn: &mut PgConnection,
        user_id: &str,
    ) -> Result<Vec<String>, sqlx::Error> {
        sqlx::query_scalar(granting_families!("family_id::text", "ORDER BY family_rows.family_id"))
        .bind(user_id)
        .fetch_all(&mut *conn)
        .await
    }

    /// Revokes every family of a user that still grants access
    /// ([`Store::revocable_families_tx`]), every browser session and authorization code, and
    /// every access token issued so far through one user revocation, on the caller's tx:
    /// `None` when there is no such user, otherwise how many families and live browser
    /// sessions it revoked. The set it counts is the set it deletes, read after the user
    /// row lock ([`Store::lock_user_row_tx`], the lock order of
    /// [`Store::kill_user_families_tx`]), so no login or refresh can add a family between
    /// the two. It deletes the families one at a time in ascending id, the family lock order
    /// of [`Store::kill_user_families_tx`].
    pub async fn revoke_user_families_tx(
        &self,
        conn: &mut PgConnection,
        user_id: &str,
    ) -> Result<Option<usize>, sqlx::Error> {
        if !self.lock_user_row_tx(conn, user_id).await? {
            return Ok(None);
        }
        let families = self.revocable_families_tx(conn, user_id).await?;
        self.insert_revocation_tx(conn, Revocation::User(user_id)).await?;
        for family in &families {
            self.delete_family_tx(conn, family).await?;
        }
        let browsers = self.delete_user_browser_sessions_tx(conn, user_id).await?;
        // The session delete only sets the codes' session_digest NULL (a redeemed row stays
        // for replay detection): these deletes are what remove the user's codes.
        self.delete_user_oidc_codes_tx(conn, user_id).await?;
        self.delete_user_device_codes_tx(conn, user_id).await?;
        Ok(Some(families.len() + browsers as usize))
    }

    /// Deletes every EXPIRED browser session on the delivery tx; an expired one is
    /// already absent to every lookup.
    pub async fn prune_expired_browser_sessions(
        &self,
        conn: &mut PgConnection,
    ) -> Result<u64, sqlx::Error> {
        let res = sqlx::query("DELETE FROM accounts.browser_sessions WHERE expires_at <= now()")
            .execute(&mut *conn)
            .await?;
        Ok(res.rows_affected())
    }

    /// Deletes every EXPIRED delete ticket on the delivery tx, the third table this
    /// module's daily prune drains. An expired ticket can no longer be consumed, so
    /// removing it changes no answer.
    pub async fn prune_expired_delete_tickets(
        &self,
        conn: &mut PgConnection,
    ) -> Result<u64, sqlx::Error> {
        let res = sqlx::query("DELETE FROM accounts.delete_tickets WHERE expires_at <= now()")
            .execute(&mut *conn)
            .await?;
        Ok(res.rows_affected())
    }

    /// Deletes every expired refresh token and every token family that
    /// no longer grants access ([`granting_families`]) on the delivery tx, so the prune
    /// commits with the subscription's checkpoint. A CONSUMED refresh token is the reuse
    /// detector and stays until it expires; an expired one can only answer `Deny`. Every
    /// family these deletes reach is locked first, in one ascending-id pass (the order of
    /// [`Store::kill_user_families_tx`]): a token deleted before its family is locked would
    /// be held while a family delete's cascade waits on it, and that delete holds the family.
    /// The deletes reach only the families that pass locked: a row committed after it is left
    /// to the next prune.
    pub async fn prune_expired_token_rows(&self, conn: &mut PgConnection) -> Result<(), sqlx::Error> {
        // Each delete and the lock clause naming its families come from one predicate, so
        // no delete can exist without the lock that covers it.
        let mut reached: Vec<String> = PRUNED_FAMILY_CHILDREN
            .iter()
            .map(|child| {
                format!(
                    "EXISTS (SELECT 1 FROM {child} c WHERE c.family_id = f.id AND {EXPIRED_CHILD})"
                )
            })
            .collect();
        reached.push(format!("({STALE_FAMILY})"));
        let locked: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT f.id::text FROM accounts.token_families f WHERE {} ORDER BY f.id FOR UPDATE OF f",
            reached.join(" OR ")
        )))
        .fetch_all(&mut *conn)
        .await?;
        if locked.is_empty() {
            return Ok(());
        }
        for child in PRUNED_FAMILY_CHILDREN {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "DELETE FROM {child} c WHERE c.family_id = ANY($1::text[]::uuid[]) AND {EXPIRED_CHILD}"
            )))
            .bind(&locked)
            .execute(&mut *conn)
            .await?;
        }
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "DELETE FROM accounts.token_families f WHERE f.id = ANY($1::text[]::uuid[]) AND {STALE_FAMILY}"
        )))
        .bind(&locked)
        .execute(&mut *conn)
        .await?;
        Ok(())
    }

    /// The summaries for `ids` in ONE statement, for the batched
    /// [`accountsapi::Directory::users_by_id`]. Ids that name no user are simply
    /// absent from the result, so the caller gets a short vector, never an error;
    /// non-canonical spellings are filtered out before binding and read as unknown.
    /// The `text[]` half of `$1::text[]::uuid[]` is spelled out so the bound array's
    /// type never depends on parameter inference.
    pub async fn users_by_id(
        &self,
        ids: &[String],
    ) -> Result<Vec<accountsapi::UserSummary>, sqlx::Error> {
        let ids: Vec<&str> = ids
            .iter()
            .map(String::as_str)
            .filter(|id| is_canonical_uuid(id))
            .collect();
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let rows: Vec<SummaryColumns> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "{SUMMARY_SELECT} WHERE p.id = ANY($1::text[]::uuid[]) \
              GROUP BY p.id, p.display_name, p.discriminator, p.profile_name, p.show_profile_name ORDER BY p.id"
        )))
        .bind(ids)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.into_iter().map(summary_of).collect())
    }

    /// One user by id, as the SAME summary the batch answers with. A malformed id
    /// is `Ok(None)`, like a genuine miss.
    pub async fn user_summary(
        &self,
        id: &str,
    ) -> Result<Option<accountsapi::UserSummary>, sqlx::Error> {
        let ids = [id.to_owned()];
        Ok(self.users_by_id(&ids).await?.into_iter().next())
    }

    /// The user one `"Name#1234"` handle names, matched case-insensitively on the name
    /// half — the same `(lower(display_name), discriminator)` pair `claim_handle_tx`
    /// claims, with `accounts_handle_idx` still enforcing uniqueness on `users` itself,
    /// so exactly one row can ever match. A handle that does not parse is `Ok(None)`,
    /// indistinguishable from an unknown one.
    pub async fn user_by_handle(
        &self,
        handle: &str,
    ) -> Result<Option<accountsapi::UserSummary>, sqlx::Error> {
        let Some((name, discriminator)) = split_handle(handle) else {
            return Ok(None);
        };
        let row: Option<SummaryColumns> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "{SUMMARY_SELECT} WHERE lower(p.display_name) = lower($1) AND p.discriminator = $2 \
              GROUP BY p.id, p.display_name, p.discriminator, p.profile_name, p.show_profile_name"
        )))
        .bind(name)
        .bind(discriminator)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(summary_of))
    }

    /// One user's `me` view in a single statement: the summary's id and handle plus
    /// every credential mapping ordered by provider, subject. A malformed id is
    /// `Ok(None)`, like a genuine miss.
    pub async fn me_row(&self, id: &str) -> Result<Option<accountsapi::MeView>, sqlx::Error> {
        if !is_canonical_uuid(id) {
            return Ok(None);
        }
        let row: Option<MeColumns> = sqlx::query_as(
            "SELECT p.id::text, p.display_name, p.discriminator, \
               p.profile_name, p.show_profile_name, \
               coalesce((SELECT array_agg(i.provider ORDER BY i.provider, i.subject) \
                           FROM accounts.identities i WHERE i.user_id = p.id), '{}'), \
               coalesce((SELECT array_agg(i.subject ORDER BY i.provider, i.subject) \
                           FROM accounts.identities i WHERE i.user_id = p.id), '{}') \
              FROM accounts.users p WHERE p.id = $1::uuid",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(me_view_of))
    }

    /// Every user, for the admin total and nav counter. An exact `count(*)` scans the
    /// whole table on each call: no estimate is kept (plan R1 adds no table or index).
    pub async fn user_count(&self) -> Result<i64, sqlx::Error> {
        sqlx::query_scalar("SELECT count(*) FROM accounts.users")
            .fetch_one(&self.pool)
            .await
    }

    /// Users with a token minted in the last 24 hours, on the pool.
    pub async fn active_users_24h(&self) -> Result<i64, sqlx::Error> {
        let mut conn = self.pool.acquire().await?;
        self.active_users_24h_tx(&mut conn).await
    }

    /// Users with a token minted in the last 24 hours, login or refresh, on `conn`. A
    /// family's last mint is its `access_expires_at` less [`ACCESS_TTL_MINUTES`] (see
    /// [`USER_LIST_SELECT`]), so the bound is on `access_expires_at` itself and the scan
    /// goes through `token_families_access_expires_idx`. A revoked or pruned family no
    /// longer counts.
    pub async fn active_users_24h_tx(&self, conn: &mut PgConnection) -> Result<i64, sqlx::Error> {
        sqlx::query_scalar(
            "SELECT count(DISTINCT user_id) FROM accounts.token_families \
              WHERE access_expires_at > now() - interval '24 hours' + make_interval(mins => $1)",
        )
        .bind(ACCESS_TTL_MINUTES)
        .fetch_one(&mut *conn)
        .await
    }

    /// One page of users, `(created_at, id)` descending, resumed after `listing.after`.
    /// No index covers `users.created_at` (plan R1), so each page sorts every matching
    /// user, and a needle that is not an exact id, handle or email scans the table.
    pub async fn users_page(
        &self,
        listing: &UserListing<'_>,
    ) -> Result<Vec<UserListRow>, sqlx::Error> {
        let needle = listing.needle;
        let id = needle.filter(|n| is_canonical_uuid(n));
        let handle = needle.and_then(split_handle);
        let rows: Vec<UserListColumns> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "{USER_LIST_SELECT} \
              WHERE ($1::text IS NULL \
                     OR p.id = $2::uuid \
                     OR (lower(p.display_name) = lower($3) AND p.discriminator = $4) \
                     OR EXISTS (SELECT 1 FROM accounts.identities d \
                                 WHERE d.user_id = p.id AND d.provider = $5 AND d.subject = $10) \
                     OR strpos(lower(p.display_name), lower($1)) > 0) \
                AND ($6::text IS NULL \
                     OR EXISTS (SELECT 1 FROM accounts.identities f \
                                 WHERE f.user_id = p.id AND f.provider = $6)) \
                AND ($7::int8 IS NULL \
                     OR (p.created_at, p.id) < (to_timestamp(0) + $7 * interval '1 microsecond', $8::uuid)) \
                AND ($11::text IS NULL \
                     OR (CASE WHEN EXISTS (SELECT 1 FROM accounts.agents ag WHERE ag.agent_id = p.id) \
                              THEN 'agent' ELSE 'user' END) = $11) \
                AND ($12::text IS NULL \
                     OR {suspended} = ($12 = 'suspended')) \
              ORDER BY p.created_at DESC, p.id DESC \
              LIMIT $9",
            suspended = agents::suspended_sql("p.id")
        )))
        .bind(needle)
        .bind(id)
        .bind(handle.map(|(name, _)| name))
        .bind(handle.map(|(_, discriminator)| discriminator))
        .bind(crate::providers::PASSWORD)
        .bind(listing.provider)
        .bind(listing.after.map(|(micros, _)| micros))
        .bind(listing.after.map(|(_, id)| id))
        .bind(listing.limit)
        .bind(needle.map(crate::normalize_email))
        .bind(listing.kind)
        .bind(listing.status)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.into_iter().map(user_list_row).collect())
    }

    /// One user as the list shows it; a malformed id is `Ok(None)`, like a miss.
    pub async fn user_row(&self, id: &str) -> Result<Option<UserListRow>, sqlx::Error> {
        if !is_canonical_uuid(id) {
            return Ok(None);
        }
        let row: Option<UserListColumns> =
            sqlx::query_as(sqlx::AssertSqlSafe(format!("{USER_LIST_SELECT} WHERE p.id = $1::uuid")))
                .bind(id)
                .fetch_optional(&self.pool)
                .await?;
        Ok(row.map(user_list_row))
    }

    /// A user's identities, oldest link first; a malformed id has none.
    pub async fn identity_rows(&self, user_id: &str) -> Result<Vec<IdentityRow>, sqlx::Error> {
        if !is_canonical_uuid(user_id) {
            return Ok(Vec::new());
        }
        let rows: Vec<(String, String, String, Option<i64>)> = sqlx::query_as(
            "SELECT provider, subject, to_char(created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD'), \
                    floor(EXTRACT(EPOCH FROM (now() - last_used_at)))::int8 \
               FROM accounts.identities WHERE user_id = $1::uuid \
              ORDER BY created_at, provider, subject",
        )
        .bind(user_id)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|(provider, subject, linked, last_used_secs)| IdentityRow {
                provider,
                subject,
                linked,
                last_used_secs,
            })
            .collect())
    }

    /// The newest `limit` refresh families of a user that still grant access, plus how
    /// many do: the set [`Store::revocable_families_tx`] counts and the families Revoke all
    /// deletes ([`granting_families`]). A revoked family has no rows left.
    pub async fn live_families(
        &self,
        user_id: &str,
        limit: i64,
    ) -> Result<(Vec<FamilyRow>, i64), sqlx::Error> {
        if !is_canonical_uuid(user_id) {
            return Ok((Vec::new(), 0));
        }
        let rows: Vec<(String, String, i64, i64, String, i64)> = sqlx::query_as(
            granting_families!(
                "family_id::text, \
                 to_char(min(since) AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI'), \
                 (EXTRACT(EPOCH FROM min(since)) * 1000000)::int8, \
                 greatest(0, floor(EXTRACT(EPOCH FROM (max(expires_at) - now()))))::int8, \
                 (SELECT c.display_name FROM accounts.token_families f \
                    JOIN accounts.oidc_clients c ON c.client_id = f.client_id \
                   WHERE f.id = family_rows.family_id), \
                 count(*) OVER ()",
                "ORDER BY min(since) DESC, family_rows.family_id LIMIT $2"
            ),
        )
        .bind(user_id)
        .bind(limit)
        .fetch_all(&self.pool)
        .await?;
        let live = rows.first().map_or(0, |row| row.5);
        let families = rows
            .into_iter()
            .map(|(family_id, started, started_us, expires_in_secs, client, _)| FamilyRow {
                family_id,
                started,
                started_us,
                expires_in_secs,
                client,
            })
            .collect();
        Ok((families, live))
    }
}

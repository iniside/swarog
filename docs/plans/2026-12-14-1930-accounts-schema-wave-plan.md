# Accounts schema wave: profile display name, session/device metadata, and Personal Access Tokens

Status: in progress

Parent: [2026-12-14-1652-lore-portal-schema-wave-summary.md](../design/2026-12-14-1652-lore-portal-schema-wave-summary.md) (Wave B: `accounts`) and [2026-12-12-0000-lore-portal-mockup-inventory.md](../design/2026-12-12-0000-lore-portal-mockup-inventory.md).

## Context

**Requested outcome (owner, 2026-12-14):** Implement Wave B (`accounts`) from the Lore portal Bucket C schema-wave backlog — backend (`modules/accounts`, `api/accounts/api`, `api/accounts/rpc`, small additive `lorehubapi::UserProfile` projection) and `portal/` UI (new `/profile` page + 2-line sidebar foot) in one plan:
1. **Editable profile display name & display preference** (`accounts.users.profile_name`, `show_profile_name`) beside the immutable `Name#1234` handle, exposed on `accountsapi::MeView`, `accountsapi::UserSummary`, and `lorehubapi::UserProfile`, plus `accounts.updateProfile`.
2. **Session/device metadata & own-session management** (`accounts.token_families.grant_kind`, `user_agent`, `ip`, `last_used_at`; `accounts.oidc_codes.requested_ip`, `user_agent`; `IdClaims.sid`), plus `accounts.listSessions` and `accounts.revokeSession`.
3. **Personal Access Tokens (PAT)** (`accounts.personal_access_tokens` + `accounts.createPat`, `accounts.listPats`, `accounts.revokePat`) exchanged at `POST /accounts/oidc/token` (`grant_type=urn:ietf:params:oauth:grant-type:token-exchange`, `subject_token_type=urn:swarog:params:oauth:token-type:pat`) for a standard ES256 `at+jwt` (`exp = pat.expires_at.min(now + ACCESS_TTL_SECS)`) whose `resources` grant is intersected with (narrowed from) the owning user's `authz` grants — zero `authz` schema changes and full compatibility with stock `loreserver`.
4. **Portal `/profile` page & 2-line sidebar foot** (`portal/`): Identity card + inline Display name / `Show as` form, *Signed-in devices and CLI sessions* panel with `"this browser"` badge and revoke confirmation, *Personal access tokens* panel with create modal, show-once secret banner, and revoke action, plus 2-line sidebar user badge (hydrated on `/callback`).
5. **Pre-existing `archcheck` cleanup:** Move inline `mod suspender_tests` out of `modules/accounts/src/store/agents.rs:34-47` into `modules/accounts/src/store/agents_tests.rs` so `verifyctl --stage fortress` is green.

**Explicit exclusions (owner, 2026-12-14):**
- No `authz` schema changes or new `PrincipalKind::Pat` (PATs narrow the owning user's `authz` grants in `accounts` at token exchange time).
- No direct `Bearer lore_pat_...` acceptance in `modules/gateway` or `modules/lorehub` gRPC (PATs are exchanged at `/accounts/oidc/token` for standard ES256 `at+jwt`).
- No `Groups` property on `/profile` (blocked on future `authz` groups; owner decision 2026-12-12).
- No non-schema `accounts` items (device approval template polish / User-Agent OS parsing / self-registration switch) — those remain in the non-schema wave.
- Live `splitproof` execution is held until Waves A–D finish (per owner instruction); this plan writes and compiles the splitproof assertions and runs static gates (`fortress`, `public-api`, `contract-golden`, `conformance`).
- Schema rollout follows wipe-is-migration (`DROP SCHEMA accounts CASCADE` + `refuse_stale_*` boot checks), never `ALTER TABLE` or data backfills.
- **Pre-existing oversized files waiver:** `modules/accounts/src/lib.rs` (2,818 lines) and `modules/accounts/src/store.rs` (1,722 lines) are already over 1,000 lines before Wave B. All new Wave B logic lives in dedicated new files (`store/profile.rs`, `store/sessions.rs`, `store/pats.rs`, `service_profile.rs`, `service_pats.rs`), each `<= 1000` lines, keeping edits to `lib.rs` and `store.rs` minimal (DDL, wiring, and signature hooks). Splitting the pre-existing `lib.rs` / `store.rs` monoliths is deferred unless the owner requests it now.

### Overlap and ownership (why extend, not build)

- **PAT storage & exchange in `modules/accounts` vs `modules/apikeys` vs `modules/authz`:**
  - *Extend `modules/accounts` (`accounts.personal_access_tokens` + `web/token.rs` exchange):* `accounts` already owns users, `token_revocations`, JWKS/ES256 signing, `authz` `resource_access` exchange (`exchange_grant`), and `delete_user_tx`. Narrowing `authz`'s `ResourceGrant` (`read` -> `["read", "presign"]`; `write` -> `["read", "presign", "write"]`) inside `accounts` guarantees a PAT never exceeds or outlives its owner's permissions and requires zero changes to `authz` or `gateway`.
  - *Why not `modules/apikeys`:* `apikeys` models operator-managed client-class gateway policies (`method` CSVs, no user owner, no `expires_at`, no `last_used_at`, no `authz` resource linkage).
  - *Why not `PrincipalKind::Pat` in `modules/authz`:* Would require dropping/altering `authz` tables, adding a third principal kind + purge tombstone pipeline, and duplicating/syncing user role revocation onto every PAT.
- **Profile, sessions, and PAT ops on a new `accountsapi::Profile` trait vs `accountsapi::Auth`:**
  - *Add `accountsapi::Profile` (`#[rpc(prefix = "accounts")]`, all `auth = "user"`):* Mirrors `accountsapi::AgentAccounts`, keeping `SWAROG_PORTAL_API_POLICY` clean and explicit without pulling `register`, `login`, `link`, or `delete_account` into Portal's API key policy. `Auth::me` is also added to `SWAROG_PORTAL_API_POLICY` so Portal reads the caller's profile.
- **Preserving `accounts.users.display_name` as the immutable handle base:**
  - Keeping `accounts.users.display_name` unchanged and adding nullable `profile_name` + `show_profile_name` preserves `accounts_handle_idx (lower(display_name), discriminator)`, `accounts.handles` reservation, `splitproof [A3]` (`me_handle.starts_with(&format!("{me_display}#"))`), and all existing `UserSummary` / `MeView` consumers (`review`, `lorehub` gRPC, `tracker`, `csharp-client-gen`).

### Invariants

- Every write invariant (`update_profile`, `revoke_session`, `create_pat`, `revoke_pat`, PAT `exchange_grant`) is enforced inside `modules/accounts`'s own DB transaction under the existing lock order (`oidc_clients` -> `users` via `lock_user_row_tx` `FOR UPDATE` or `FOR KEY SHARE` -> `token_families` / `personal_access_tokens`), checking user suspension and non-revocation after locking.
- Agent accounts are refused (`self.refuse_agent(pid)`) on `update_profile` and `create_pat` (matching `link`, `begin_delete`, `delete_account`, so an agent cannot mint PATs for itself or alter profile fields); `list_pats`/`revoke_pat` naturally see zero rows for agents.
- `accounts.personal_access_tokens.user_id` has `ON DELETE CASCADE` to `accounts.users(id)`. `revoke_pat` calls the existing `Store::insert_revocation_tx(conn, Revocation::Family(&pat_id))` (which applies `REVOCATION_LIFETIME_SECS` covering `ACCESS_EXP_LEEWAY`) whenever `access_expires_at` satisfies `access_verifies!("access_expires_at")`, so revoking a PAT or deleting/suspending its owner immediately invalidates active PAT-minted JWTs.
- A PAT's minted `ResourceGrant.permission` is strictly a subset of the owner's `authz.resource_access` answer AND strictly bounded by `scope_access`:
  - `read` -> retains only `["read", "presign"]` (matching `lorehub`'s `viewer` / `public-viewer` preset so presigned blob downloads work on `loreserver`).
  - `write` -> retains only `["read", "presign", "write"]` (matching `lorehub`'s `developer` preset — push and lock files, never `push-protected`, `admin`, `owner`, `migrate`, or `obliterate`).
  - If the narrowed `permission` vec does not contain `"read"` (or is empty), exchange returns `access_denied`.
- `scope_resource` stores the exact `authz` `ResourceGrant.resource_id` (e.g. `urc-<repo_id>` for Lorehub) or `NULL` for all resources. `accounts` NEVER parses resource URLs: it calls `authz.resource_access(...)` first and verifies `pat.scope_resource.as_deref().is_none_or(|scoped| scoped == grant.resource_id)`, returning `access_denied` on mismatch.
- `Accounts::migrate_with` refuses to boot against stale `accounts.users`, `accounts.oidc_codes`, or `accounts.token_families` tables missing any Wave B column.
- Every new `accounts.*` op is wired through BOTH monolith (`opsapi::SLOT`, `BINDING_SLOT`, `LOCAL_SLOT`) and split (`api/accounts/rpc`, `EDGE_SLOT`, `DESCRIBE_SLOT`, `Accounts::register`), plus `opscatalog/src/generated.rs`, `modules/apikeys/src/lib.rs` (`DEV_CLIENT_POLICY`), `scripts/lib/portal.sh` (`SWAROG_PORTAL_API_POLICY`), `tools/conformance/src/policy.rs`, and `tools/conformance/input-fields.golden.tsv`.
- All new files stay `<= 1000` lines; no inline `#[cfg(test)] mod *tests` bodies under `modules/`.

## Steps

### Step 1: Extract inline `suspender_tests` from `modules/accounts/src/store/agents.rs` [core-implementer, flash, mechanical]

- **Touched:** `modules/accounts/src/store/agents.rs`, `modules/accounts/src/store/agents_tests.rs`.
- **Why now:** Fixes the single pre-existing `archcheck` failure (`modules/accounts/src/store/agents.rs:35`) so `fortress` is clean before any Wave B edits land.
- **How:**
  - Move `mod suspender_tests` (`modules/accounts/src/store/agents.rs:34-47`) into `modules/accounts/src/store/agents_tests.rs` and include it via `#[cfg(test)] #[path = "agents_tests.rs"] mod suspender_tests;` in `agents.rs`.
- **Tests:** Existing `only_the_exact_parent_value_is_the_parent` test runs unchanged.
- **Verification:** `cargo test -p accounts --lib suspender_tests` and `verifyctl --stage fortress`.

### Step 2: Add `accountsapi::Profile` contract, split/monolith RPC wiring, additive profile fields, opscatalog, and policies [core-implementer, flash, independent]

- **Touched:** `api/accounts/api/src/lib.rs`, `api/accounts/rpc/src/lib.rs`, `api/lorehub/api/src/lib.rs`, `modules/lorehub/src/users.rs`, `modules/accounts/src/ops.rs`, `modules/accounts/src/lib.rs`, `modules/accounts/src/service_profile.rs` (new, compile-clean stub impls replaced in Steps 3–5), `opscatalog/src/generated.rs`, `modules/apikeys/src/lib.rs`, `scripts/lib/portal.sh`, `tools/apikeysctl/src/tests.rs`.
- **Why now:** Locks the shared wire & HTTP contracts and both monolith + split registration seams first so backend (`modules/accounts`), `lorehub`, `conformance`, `splitproof`, and `portal/` all compile against the same types.
- **How:**
  - `api/accounts/api/src/lib.rs`:
    - Add constants: `MAX_PROFILE_NAME_BYTES = 128`, `MAX_PAT_NAME_BYTES = 80`, `MAX_PAT_RESOURCE_BYTES = 128`, `MAX_PATS_PER_USER = 50`, `MIN_PAT_TTL_DAYS = 1`, `MAX_PAT_TTL_DAYS = 365`, `PAT_PREFIX = "lore_pat_"`, `PAT_ACCESS_READ = "read"`, `PAT_ACCESS_WRITE = "write"`.
    - Add additive `#[serde(default)]` fields to `MeView` and `UserSummary`: `pub profile_name: Option<String>` and `pub show_profile_name: bool`.
    - Add DTOs:
      - `RevokeResult { pub revoked: bool }`
      - `SessionSummary { pub id: String, pub client_id: String, pub client_name: String, pub grant_kind: String, pub user_agent: Option<String>, pub ip: Option<String>, pub created_at: String, pub last_used_at: String, pub access_expires_at: String }`
      - `PatSummary { pub id: String, pub name: String, pub prefix: String, pub access: String, pub resource: Option<String>, pub created_at: String, pub expires_at: String, pub last_used_at: Option<String> }`
      - `CreatedPat { pub token: String, pub summary: PatSummary }`
    - Add `#[rpc(prefix = "accounts")] #[async_trait] pub trait Profile: Send + Sync` using the repo's exact `#[http(...)]` macro syntax (matching `AgentAccounts` at `api/accounts/api/src/lib.rs:618-657`):
      - `#[http(verb = "POST", path = "/accounts/profile", auth = "user", success = 200)] async fn update_profile(&self, identity: Identity, profile_name: Option<String>, show_profile_name: bool) -> Result<MeView, Error>;`
      - `#[retry_safe] #[http(verb = "GET", path = "/accounts/sessions", auth = "user", success = 200)] async fn list_sessions(&self, identity: Identity) -> Result<Vec<SessionSummary>, Error>;`
      - `#[retry_safe] #[http(verb = "POST", path = "/accounts/sessions/revoke", auth = "user", success = 200)] async fn revoke_session(&self, identity: Identity, family_id: String) -> Result<RevokeResult, Error>;`
      - `#[http(verb = "POST", path = "/accounts/pats", auth = "user", success = 201)] async fn create_pat(&self, identity: Identity, name: String, access: String, resource: Option<String>, expires_in_days: u32) -> Result<CreatedPat, Error>;`
      - `#[retry_safe] #[http(verb = "GET", path = "/accounts/pats", auth = "user", success = 200)] async fn list_pats(&self, identity: Identity) -> Result<Vec<PatSummary>, Error>;`
      - `#[retry_safe] #[http(verb = "POST", path = "/accounts/pats/revoke", auth = "user", success = 200)] async fn revoke_pat(&self, identity: Identity, pat_id: String) -> Result<RevokeResult, Error>;`
  - **Split & monolith RPC wiring (topology-blind):**
    - `api/accounts/rpc/src/lib.rs`: expand `accountsapi::accounts_profile_meta!(rpc_macro::generate_glue);` (module `profile_rpc`) and register `profile_rpc::remote_factory` in `remote_factories()`.
    - `modules/accounts/src/ops.rs`: chain `accountsapi::profile_rpc::operations(profile)` / `route_bindings()` into `SLOT`, `BINDING_SLOT`, and `LOCAL_SLOT` alongside `auth_rpc` and `agent_accounts_rpc`.
    - `modules/accounts/src/lib.rs`: provide `Arc<dyn accountsapi::Profile>` in `Accounts::register()`, register `accountsrpc::profile_rpc::register_server` in `EDGE_SLOT`, and concat `accountsrpc::profile_rpc::describe()` in `DESCRIBE_SLOT`.
    - `modules/accounts/src/service_profile.rs`: compile-clean `impl accountsapi::Profile for Service` placeholder returning `Error::Internal` (replaced in Steps 3–5).
  - `api/lorehub/api/src/lib.rs` & `modules/lorehub/src/users.rs`:
    - Add additive `#[serde(default)] pub profile_name: Option<String>` and `#[serde(default)] pub show_profile_name: bool` to `lorehubapi::UserProfile`, populated from `UserSummary` in `modules/lorehub/src/users.rs:44-49`.
  - Regenerate `opscatalog/src/generated.rs` via `cargo run -p opscatalog-gen` (or the existing `verifyctl` / `opscatalog` generator test/command).
  - Update `DEV_CLIENT_POLICY` (`modules/apikeys/src/lib.rs`), `SWAROG_PORTAL_API_POLICY` (`scripts/lib/portal.sh`: add `accounts.me` + the 6 `accountsapi::Profile` ops), and `tools/apikeysctl/src/tests.rs:185-224` (pinning `accounts.me` + `accountsapi::profile_rpc::route_bindings()`).
- **Tests:** `cargo test -p accountsapi -p lorehubapi -p lorehub -p apikeys -p apikeysctl`.
- **Verification:** Workspace `cargo check --tests` passes with zero errors.

### Step 3: `modules/accounts` DDL, stale-schema guards, profile fields, and `IdClaims.sid` [core-implementer, flash, independent]

- **Touched:** `modules/accounts/src/lib.rs`, `modules/accounts/src/store.rs`, `modules/accounts/src/store/profile.rs` (new), `modules/accounts/src/service_profile.rs`, `modules/accounts/src/jwt.rs`, `modules/accounts/src/web/token.rs`, `modules/accounts/src/profile_tests.rs` (new).
- **Why now:** Lands the entire Wave B Postgres DDL in one `DROP SCHEMA accounts CASCADE` so subsequent steps don't need repeated drops, and implements editable `profile_name` / `show_profile_name` and `IdClaims.sid`.
- **How:**
  - **DDL (`modules/accounts/src/lib.rs`):**
    - `accounts.users`: add `profile_name text CHECK (profile_name IS NULL OR (octet_length(profile_name) <= 128 AND btrim(profile_name) <> ''))`, `show_profile_name boolean NOT NULL DEFAULT false`.
    - `accounts.oidc_codes`: add `requested_ip text CHECK (requested_ip IS NULL OR octet_length(requested_ip) <= 64)`, `user_agent text CHECK (user_agent IS NULL OR octet_length(user_agent) <= 256)`.
    - `accounts.token_families`: add `grant_kind text NOT NULL DEFAULT 'other' CHECK (grant_kind IN ('authorization_code', 'device_code', 'password', 'federated', 'guest', 'agent', 'other'))`, `user_agent text CHECK (user_agent IS NULL OR octet_length(user_agent) <= 256)`, `ip text CHECK (ip IS NULL OR octet_length(ip) <= 64)`, `last_used_at timestamptz NOT NULL DEFAULT now()`.
    - `accounts.personal_access_tokens`: new table `(id uuid PRIMARY KEY DEFAULT gen_random_uuid(), user_id uuid NOT NULL REFERENCES accounts.users(id) ON DELETE CASCADE, name text NOT NULL CHECK (octet_length(name) <= 80 AND btrim(name) <> ''), prefix text NOT NULL CHECK (octet_length(prefix) <= 32), secret_hash bytea NOT NULL UNIQUE, scope_access text NOT NULL CHECK (scope_access IN ('read', 'write')), scope_resource text CHECK (scope_resource IS NULL OR (octet_length(scope_resource) <= 128 AND btrim(scope_resource) <> '')), created_at timestamptz NOT NULL DEFAULT now(), expires_at timestamptz NOT NULL, last_used_at timestamptz, access_expires_at timestamptz, revoked_at timestamptz)`, plus index `personal_access_tokens_user_idx ON accounts.personal_access_tokens (user_id, created_at DESC)`.
    - Add `refuse_stale_wave_b_columns` in `Accounts::migrate_with` checking `information_schema.columns` for the new columns on `users`, `oidc_codes`, and `token_families` so stale schemas fail boot loudly.
  - **Profile fields & `Profile::update_profile` (`store/profile.rs`, `service_profile.rs`):**
    - Update `Store` user queries (`User`, `users_by_id`, `find_by_handle`, `me`) to select and return `profile_name` and `show_profile_name`.
    - Implement `Profile::update_profile`: call `self.refuse_agent(pid)` (agents cannot alter profile fields), validate `profile_name` (trim; empty becomes `None`; reject control chars and `> MAX_PROFILE_NAME_BYTES`), lock user row via `lock_user_row_tx` (`FOR UPDATE`), reject suspended/missing user, update `profile_name` and `show_profile_name`, return updated `MeView`.
  - **`IdClaims.sid` (`modules/accounts/src/jwt.rs` & `web/token.rs`):**
    - Add `#[serde(default, skip_serializing_if = "Option::is_none")] pub(crate) sid: Option<String>` to `IdClaims`, populated with `Some(family_id.to_string())` when minting an ID token in `web/token.rs` (`authorization_code` and `device_code` grants).
- **Tests:** DB tests in `modules/accounts/src/profile_tests.rs` proving: `update_profile` sets/clears `profile_name` and toggles `show_profile_name`, rejects control chars / over-long names / agent accounts, `me` and `Directory` (`users_by_id`, `find_by_handle`) reflect updates while keeping `display_name` and `handle` unchanged, `IdClaims` carries `sid == family_id`, and `refuse_stale_wave_b_columns` rejects a schema missing the new columns.
- **Verification:** `DROP SCHEMA IF EXISTS accounts CASCADE;` + `cargo test -p accounts`.

### Step 4: `modules/accounts` session/device metadata and own-sessions ops (`list_sessions`, `revoke_session`) [core-implementer, flash, independent]

- **Touched:** `modules/accounts/src/lib.rs`, `modules/accounts/src/store.rs`, `modules/accounts/src/store/sessions.rs` (new), `modules/accounts/src/service_profile.rs`, `modules/accounts/src/codes.rs`, `modules/accounts/src/device_codes.rs`, `modules/accounts/src/web/authorize.rs`, `modules/accounts/src/web/token.rs`, `modules/accounts/src/sessions_tests.rs` (new).
- **Why now:** Populates the new `token_families` metadata across all mint/refresh paths and implements `Profile::list_sessions` and `Profile::revoke_session`.
- **How:**
  - In `modules/accounts/src/web/authorize.rs`: accept `headers: HeaderMap` and `peer: Option<ConnectInfo<SocketAddr>>` (using `Option<ConnectInfo<_>>` so existing `oneshot` unit tests without `ConnectInfo` keep passing without breakage); extract truncated `User-Agent` (max 256 bytes, stripping control chars) and `peer.map(|ConnectInfo(addr)| limiter.client_ip(addr, &headers))` and persist them on `accounts.oidc_codes` (`requested_ip`, `user_agent`) in `modules/accounts/src/codes.rs`.
  - In `modules/accounts/src/device_codes.rs`: include `requested_ip` and `user_agent` on `RedeemedDevice` so `RedeemedGrant` in `web/token.rs` receives them without an extra query.
  - Pass `SessionMeta { grant_kind, user_agent, ip }` into `Store::insert_family_tx` / `Service::mint_session_tx`:
    - `authorization_code` (`web/token.rs`): `grant_kind = "authorization_code"`, copy `oidc_codes.user_agent` and `oidc_codes.requested_ip`.
    - `device_code` (`web/token.rs`): `grant_kind = "device_code"`, copy `device_codes.user_agent` and `device_codes.requested_ip`.
    - `Auth::register` / `login` -> `"password"`; `login_federated` / `epic_oauth` -> `"federated"`; `create_guest` -> `"guest"`; `issue_agent_session` -> `"agent"`.
  - In `Store::mint_access_tx` (`store.rs:978-1016`), update `last_used_at = now()` alongside `access_expires_at = GREATEST(...)`.
  - Implement `Profile::list_sessions` (`store/sessions.rs`, `service_profile.rs`): query `accounts.token_families f JOIN accounts.oidc_clients c ON c.client_id = f.client_id` for `f.user_id = $1::uuid` filtered by the live-family predicate matching `granting_families!` (`access_verifies!("f.access_expires_at") OR EXISTS (SELECT 1 FROM accounts.refresh_tokens t WHERE t.family_id = f.id AND t.expires_at > now())`), ordered by `f.last_used_at DESC, f.created_at DESC`, returning `Vec<SessionSummary>`.
  - Implement `Profile::revoke_session`: validate canonical UUID `family_id`, open tx, lock `users` `FOR KEY SHARE` (reject suspended/missing), check `token_families` row belongs to `caller` (if missing or owned by another user, return `RevokeResult { revoked: false }` — no existence oracle for other users' family IDs), call `kill_family_tx`, commit, return `RevokeResult { revoked: true }`.
- **Tests:** DB tests in `modules/accounts/src/sessions_tests.rs` proving: `authorization_code` and `device_code` populate `grant_kind`, `user_agent`, `ip`; refresh updates `last_used_at`; `list_sessions` returns only the caller's live families (excluding expired/stale unpruned families) with client name; `revoke_session` kills the caller's family, inserts a `token_revocations` row, is idempotent on repeat, and cannot revoke another user's family.
- **Verification:** `cargo test -p accounts`.

### Step 5: `modules/accounts` Personal Access Tokens (`create_pat`, `list_pats`, `revoke_pat`) and OIDC PAT token-exchange [core-implementer, flash, independent]

- **Touched:** `modules/accounts/src/store/pats.rs` (new), `modules/accounts/src/service_pats.rs` (new), `modules/accounts/src/service_profile.rs`, `modules/accounts/src/jwt.rs`, `modules/accounts/src/web/token.rs`, `modules/accounts/src/lib.rs`, `modules/accounts/src/pats_tests.rs` (new).
- **Why now:** Completes the backend for Wave B by adding PAT lifecycle ops and RFC 8693 PAT exchange with owner-grant narrowing.
- **How:**
  - **Token format & storage (`store/pats.rs`, `service_pats.rs`):**
    - Generate 32 random bytes from `OsRng`, format as `lore_pat_<base64url_no_pad>`, compute `sha256` digest for `secret_hash`, store `prefix` as `lore_pat_` + first 8 chars of the random suffix (matching UI `pat:...` display without leaking secret entropy).
    - `create_pat`: call `self.refuse_agent(pid)`, validate `name` (trimmed, non-empty, `<= 80` bytes, no control chars), `access` (`"read"` or `"write"`), `resource` (`None` or trimmed non-empty `<= 128` bytes, no control chars — storing exact `authz` `resource_id` such as `urc-<repo_id>`), `expires_in_days` (`1..=365`). Lock user row via `Store::lock_user_row_tx` (`SELECT 1 FROM accounts.users WHERE id = $1::uuid FOR UPDATE`, serializing against `suspend_user` and `delete_user_tx`), check not suspended, enforce `MAX_PATS_PER_USER` active (non-revoked, non-expired) PATs, insert row, commit, return `CreatedPat { token, summary }`.
    - `list_pats`: return caller's non-revoked PATs ordered by `created_at DESC` (never returning `secret_hash` or plaintext).
    - `revoke_pat`: validate canonical UUID `pat_id`, lock user `FOR KEY SHARE` + PAT `FOR UPDATE` (`WHERE id = $1::uuid AND user_id = $2::uuid`), set `revoked_at = COALESCE(revoked_at, now())`; whenever `access_expires_at` satisfies `access_verifies!("access_expires_at")` (covers `ACCESS_EXP_LEEWAY`), call `Store::insert_revocation_tx(conn, Revocation::Family(&pat_id))` (writing `accounts.token_revocations(family_id, expires_at)` with `REVOCATION_LIFETIME_SECS`) so already-minted JWTs are rejected immediately. Idempotent; returns `RevokeResult { revoked: false }` for unknown or other user's PAT.
  - **PAT JWT minting (`modules/accounts/src/jwt.rs`):**
    - Add `Tokens::mint_pat_resource(&self, user_id, pat_id, client_id, handle, pat_expires_at_unix, answer, now)` producing an ES256 `at+jwt` (`AccessClaims`) with `sub = user_id`, `sid = pat_id`, `client_id`, `preferred_username = handle`, `exp = pat_expires_at_unix.min(now + ACCESS_TTL_SECS)` (clamped so a JWT never outlives its PAT), `aud = answer.audience`, `root_domains`, and narrowed `resources`.
  - **PAT exchange (`modules/accounts/src/web/token.rs`):**
    - Define `TOKEN_TYPE_PAT: &str = "urn:swarog:params:oauth:token-type:pat"`.
    - In `exchange_grant`: branch on `subject_token_type`:
      - `TOKEN_TYPE_ACCESS` -> existing access-token exchange unchanged.
      - `TOKEN_TYPE_PAT` -> new `exchange_pat_grant`:
        1. Require `subject_token` starting with `lore_pat_` and `resource` param; reject `scope` param.
        2. Look up PAT by `sha256(subject_token)` where `revoked_at IS NULL AND expires_at > now()` (else `invalid_grant`).
        3. Call `authz.resource_access(Principal { kind: User, id: pat.user_id }, resource)` OUTSIDE any accounts tx (`NotAResource` -> `invalid_target`, `Denied` -> `access_denied`, `Listing` -> `ListOnly`).
        4. Check `pat.scope_resource`: if `Some(scoped)` and `grant.resource_id != scoped`, return `TokenError::AccessDenied` (zero URL parsing in `accounts`).
        5. Narrow `grant.permission`:
           - `pat.scope_access == "read"` -> retain only actions in `["read", "presign"]`.
           - `pat.scope_access == "write"` -> retain only actions in `["read", "presign", "write"]`.
           - If the narrowed `permission` does not contain `"read"`, return `TokenError::AccessDenied`.
        6. In one tx (preserving lock order `oidc_clients` -> `users` -> `personal_access_tokens`): lock client `FOR KEY SHARE`, lock user `FOR KEY SHARE` (reading `handle` and checking not suspended), lock `personal_access_tokens` `FOR UPDATE` (re-verifying `revoked_at IS NULL AND expires_at > now()`); check `refuse_unsafe_audience`; mint JWT via `Tokens::mint_pat_resource` with clamped `exp`; update `personal_access_tokens SET last_used_at = now(), access_expires_at = GREATEST(COALESCE(access_expires_at, $exp), $exp)`; commit and return `TokenResponse`.
- **Tests:** DB + HTTP `/accounts/oidc/token` tests in `modules/accounts/src/pats_tests.rs` proving:
  - Create/list/revoke lifecycle, `refuse_agent`, cap enforcement under `lock_user_row_tx`, plaintext returned only on create, cross-user revoke returns `revoked: false`.
  - PAT exchange for `read` narrows `["read", "presign", "write", "admin"]` -> `["read", "presign"]`; `write` narrows to `["read", "presign", "write"]`; `write` PAT for a read-only user only gets `["read", "presign"]` (never escalates).
  - `scope_resource` (`urc-<repo_id>`) succeeds for its repo and returns `access_denied` for another repo.
  - `exp` is clamped when `pat.expires_at < now + ACCESS_TTL_SECS`.
  - Expired, revoked, or suspended-user PAT returns `invalid_grant`; `revoke_pat` writes a `token_revocations(family_id)` row (including during `ACCESS_EXP_LEEWAY`) that invalidates an already-minted JWT in `TokenState`; `delete_user_tx` cascades PAT rows.
- **Verification:** `cargo test -p accounts`.

### Step 6: Conformance probes, splitproof assertions (code), and blessed baselines [test-author, flash, independent]

- **Touched:** `modules/accounts/src/conformance.rs`, `tools/conformance/src/policy.rs`, `tools/conformance/input-fields.golden.tsv`, `tools/splitproof/src/accounts_profile_checks.rs` (new), `tools/splitproof/src/main.rs`, `docs/reference/public-api-baseline/{accountsapi,lorehubapi}.txt`, `docs/reference/contract-golden/contracts.txt`, `tools/csharp-client-gen/testdata/*` (if `accounts.me` / `MeView` golden updates).
- **Why now:** Pins every new external input field, public API surface, contract golden, and splitproof assertion before portal wiring.
- **How:**
  - Add conformance probes in `modules/accounts/src/conformance.rs` and policies/`CapCase`s in `tools/conformance/src/policy.rs` for all 6 `accountsapi::Profile` ops (`update_profile`, `list_sessions`, `revoke_session`, `create_pat`, `list_pats`, `revoke_pat`), and bless `input-fields.golden.tsv`.
  - Add `tools/splitproof/src/accounts_profile_checks.rs` asserting end-to-end through `gateway-svc` -> `accounts-svc` (split & monolith):
    - `[AP1]` `updateProfile` sets `profile_name` + `show_profile_name`, reflected in `accounts.me` and `lorehub.users`, while `handle` stays unchanged (`[A3]` stays green).
    - `[AP2]` `listSessions` lists the caller's live session with metadata; `revokeSession` revokes a second session and invalidates its token while cross-user revoke returns `revoked: false`.
    - `[AP3]` `createPat` -> `listPats` -> `/accounts/oidc/token` PAT exchange returns narrowed JWT (`read` -> `["read", "presign"]`, `write` -> `["read", "presign", "write"]`, repo-scoped `urc-<id>` denial) -> `revokePat` invalidates further exchange and live JWT.
  - Bless `public-api` and `contract-golden` baselines (and `csharp-client-gen` if needed).
- **Tests:** Static verification gates ONLY (live `splitproof` execution held per owner instruction until Waves A–D finish).
- **Verification:** `verifyctl --stage fortress`, `verifyctl --stage conformance`, `verifyctl --stage public-api`, `verifyctl --stage contract-golden`, `cargo check -p splitproof`, and `cargo test -p csharp-client-gen`.

### Step 7: `portal/` gateway client, `Session` profile/sid state, and 2-line sidebar foot [core-implementer, flash, mechanical]

- **Touched:** `portal/src/gateway/accounts.rs`, `portal/src/gateway/accounts_tests.rs`, `portal/src/fake_gateway/accounts.rs`, `portal/src/auth/mod.rs`, `portal/src/auth/routes.rs`, `portal/src/fake_issuer.rs`, `portal/src/session.rs`, `portal/src/views.rs`, `portal/src/browse_pages.rs`, `portal/src/templates/shell.html`, `tools/apikeysctl/src/tests.rs`.
- **Why now:** Wires `accounts.me` and the 6 `accountsapi::Profile` ops into `portal`'s gateway client and fake gateway, captures `sid` from the verified ID token, hydrates `profile_name` on `/callback`, and upgrades the sidebar foot to 2 lines (`profile_name` + `handle`) when set.
- **How:**
  - Add `accounts.me`, `accounts.updateProfile`, `accounts.listSessions`, `accounts.revokeSession`, `accounts.createPat`, `accounts.listPats`, `accounts.revokePat` to `portal/src/gateway/accounts.rs` (`ROUTES` table + typed methods + DTOs) and `portal/src/fake_gateway/accounts.rs`.
  - Update `tools/apikeysctl/src/tests.rs:473-498` (`the_portal_agent_routes_and_limit_match_the_contract`) so its assertion over `portal/src/gateway/accounts.rs`'s `ROUTES` matches `agent_accounts_rpc` (minus `issueAgentSession`) + `accounts.me` + `profile_rpc::route_bindings()`.
  - In `portal/src/auth/mod.rs` (`IdClaims` + `SignedIn`) and `portal/src/fake_issuer.rs`, decode optional `sid` from the verified ID token and store `sid: Option<String>` on `Session` (`portal/src/session.rs`).
  - Store `profile: Mutex<Option<ProfileCache>>` (`profile_name: Option<String>`, `show_profile_name: bool`) on `Session`. In `portal/src/auth/routes.rs` (`/callback`), perform a best-effort `accounts.me` call (falling back to `None` on outage without failing sign-in) so the 2-line sidebar renders immediately on `/` and every other page; keep it updated on `GET /profile` and `POST /profile`.
  - Update `views::User` and `portal/src/templates/shell.html:64-69`:
    - When `user.profile_name` is present, render 2 lines in `.sidebar-foot > .me` (`profile_name` bold + `handle` in `.dim.mono`) and link `.me` to `/profile`; when absent, render `handle` as today (linked to `/profile`).
    - Add a `"Profile and devices"` link to `/profile` in the topbar `.acct` menu (`shell.html:102-113`).
- **Tests:** `portal/src/gateway/accounts_tests.rs` covering all 7 new gateway ops (success, refusal, outage) + `/callback` hydration + shell sidebar rendering tests (with and without `profile_name`).
- **Verification:** `cargo test -p portal` and `cargo test -p apikeysctl`.

### Step 8: `portal/` `/profile` page (Identity + edit form, Devices & CLI sessions, Personal access tokens) [core-implementer, flash, independent]

- **Touched:** `portal/src/profile_pages.rs` (new), `portal/src/profile_pages_tests.rs` (new), `portal/src/templates/profile.html` (new), `portal/src/views.rs`, `portal/src/main.rs`.
- **Why now:** Delivers the full Profile page matching `UILayout/portal/profile.html` plus the owner-requested inline display-name / `Show as` edit form.
- **How:**
  - Mount routes in `portal/src/main.rs` (all under `require_session`):
    - `GET /profile` -> renders `profile.html` by fetching `accounts.me`, `accounts.listSessions`, `accounts.listPats`, and `lorehub.list` (for the PAT repository selector) under `READS_TIME` / `read_budget`, marking panels stale on individual outage rather than failing the whole page.
    - `POST /profile` -> CSRF check, calls `accounts.updateProfile`, updates `session` profile cache, PRG `303 See Other` to `/profile` (or renders refusal banner on `OpError::Refused`).
    - `POST /profile/sessions/revoke` -> CSRF check, calls `accounts.revokeSession(family_id)`, PRG `303` to `/profile`.
    - `POST /profile/pats` -> CSRF check, maps selected repo `id` to `Some(format!("urc-{id}"))` (or `None` for all repos), calls `accounts.createPat`, renders the `"Token created"` show-once secret banner on the response (never logged, never stored in session/URL) with copyable `lore_pat_...` value.
    - `POST /profile/pats/revoke` -> CSRF check, calls `accounts.revokePat(pat_id)`, PRG `303` to `/profile`.
  - Template `portal/src/templates/profile.html` following `UILayout/portal/profile.html`:
    - Header: `"Profile and devices"`, optional `"Open Swarog account"` link when issuer URL is configured.
    - Identity card: avatar initials, `profile_name` (or `handle`), handle, `Identity: Swarog OIDC · user:<id>`, Theme `.seg` controls (`Light` / `Dark` / `System`), and inline edit form (`Display name` input + `Show as` radio/select: `Handle (Name#1234)` vs `Display name` + `Save`).
    - *Signed-in devices and CLI sessions* panel: table (`Device` / `Kind` / `Last used` / `Revoke`), `"this browser"` badge + disabled `Revoke` button when `session.sid == Some(row.id)`, and revoke confirmation dialog/form.
    - *Personal access tokens* panel: table (`Name` + prefix / `Scope` / `Expires` / `Last used` / `Revoke`), `"Create token"` modal/form (`Name`, `Repositories` select [`All repositories` + user's repos], `Access` [`Read` / `Write`], `Expires` [`30 d` / `90 d` / `180 d` / `365 d`]), and show-once `"Token created"` banner on creation.
- **Tests:** `portal/src/profile_pages_tests.rs` proving: anonymous redirects to `/login`; `GET /profile` renders identity, sessions (with `"this browser"` disabled revoke), and PATs; `POST /profile` updates display name & preference and updates sidebar; `POST /profile/sessions/revoke` revokes and redirects; `POST /profile/pats` maps repo id to `urc-<id>`, renders plaintext token once, and lists summary; `POST /profile/pats/revoke` revokes and redirects; CSRF mismatch returns 403; backend outage degrades cleanly to stale state.
- **Verification:** `cargo test -p portal`.

### Step 9: Update TODOs, inventory, schema-wave summary, and plan status [docs-writer, flash, mechanical]

- **Touched:** `docs/todo/accounts.md`, `docs/todo/lorehub.md`, `docs/design/2026-12-12-0000-lore-portal-mockup-inventory.md`, `docs/design/2026-12-14-1652-lore-portal-schema-wave-summary.md`, `docs/plans/2026-12-14-1930-accounts-schema-wave-plan.md`.
- **Why now:** Keeps design notes, TODOs, and plan status in sync with the landed Wave B implementation.
- **How:**
  - Close the completed Profile fields, own-sessions ops, and PAT items in `docs/todo/accounts.md`, `docs/todo/lorehub.md`, and `docs/design/2026-12-12-0000-lore-portal-mockup-inventory.md`, noting any remaining non-schema / Wave C / Wave D items (`Groups`, device approval template polish, live `splitproof` held until Waves A–D finish).
  - Mark Wave B (`accounts`) as Done in `docs/design/2026-12-14-1652-lore-portal-schema-wave-summary.md` and set `Status: done` on this plan.
- **Verification:** `.\target\debug\tracker.exe doc check docs/plans/2026-12-14-1930-accounts-schema-wave-plan.md`.

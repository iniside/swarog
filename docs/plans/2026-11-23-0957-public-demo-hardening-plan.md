# Public demo hardening — plan

Status: waiting for approval

Plan slug: `public-demo-hardening`.

## Context

Owner request (2026-11-23): "bede robil publiczne demo swaroga. demo bedzie mialo admin
panel z loginem/haslem admin/admin i bedzie sie periodycznie resetowac np. co 24h do stanu
demo. [...] czy w samym swarog nie ma teraz jakis potencjalnych dziur ktore moga komus
pozwolic uzyc demo do przejecia mojego serwera albo jego zajechania zbyt duza iloscia
requestow."

Owner ruling after the audit (2026-11-23): "uprawienia publicznego konta w zasadzie mozemy
zmienic ale punktu 1-8 i tak poprawic, moze nowe konto w stylu demo/demo".

The audit found no route to a host takeover. It found eight availability and exposure
problems, and research for this plan confirmed a ninth:

1. Anyone can lock a known admin username out (the `user:<name>` lock is global).
2. The monolith has no HTTP rate limit unless `RATE_LIMIT_RPS` is set, and `compose.yaml`
   does not pass it.
3. Guest accounts are unlimited and each may hold 10,000 x 64 KiB in `storage`.
4. `/readyz` and `/metrics` are public, unthrottled, and `/readyz` runs a DB query per hit
   and returns raw error strings.
5. `demoseed` needs the dev flags; `APIKEYS_DEV_SEED` leaves the well-known
   `dev-key-server` (`full` policy) valid after the flag is removed.
6. A public account with the `admin` or `operator` role can break the demo until reset.
7. Mail test-send accepts any recipient.
8. `compose.yaml` sets no resource limits.
9. (new, outside the owner's list) The HTTP listener has no header-read timeout, so a
   slow-header client holds a connection forever. Step 3; the owner may strike it.

Out of scope:
- Any new module, event, capability or schema. No public contract signature changes.
- Split topology in compose, a real player-QUIC certificate (GATEWAY-07), TOTP.
- An HTTP connection cap, IPv6 /64 limiter keying, clean-up of abandoned guests. They are
  listed under **Leftovers for owner**.
- `verifyctl` runs. Owner 2026-11-13: admin splitproof/clippy failures are expected until
  the admin panel lands. Each step verifies with the crate tests it names, one cargo
  rollout at a time (`safe-verification` skill).

## Verified facts

Anchors were read by the lead this session unless marked (R), which means reported by a
`researcher` agent and to be re-read by the implementer.

**Admin login lock** (`core/admin/src/lib.rs`): `authenticate_and_mint` (~:658-765) keeps two
subjects in `admin.login_attempts`, `user:{name}` and `ip:{ip}`. A subject with
`locked_until > now()` denies even a correct password. `USER_LOCK_THRESHOLD = 5` (:86), `IP_LOCK_THRESHOLD = 20` (:87), `backoff_secs = min(2^fails, 900)` (:818). A success deletes
every subject it locked, the `ip:` row included (:763). Rows that are not locked and are
older than 24 hours are removed by `cleanup_login_attempts` (:641-649). `login-succeeded`
uses the user subject as its event target and `ip:<ip>` as detail (:783-787). Pinned by
`core/admin/src/tests.rs` (:437, :480, :518, :654, :793, :817) and splitproof `[AD2]`, `[AD2b]`, `[AD2c]` (`tools/splitproof/src/main.rs` ~:4984-5054). The global user lock is decision
[R2] of `docs/plans/2026-07-10-2314-admin-hardening-plan.md` (:105-106).

**Roles**: `controlplane::Role { Viewer < Operator < Admin }`. The portal's POST routes are
login, logout (`core/admin/src/lib.rs:529-530`) and `/admin/_action/:module/:action` (`core/admin/src/routes.rs:50`); a panel form's Save posts to that same action URL
(`routes.rs:277-288`). `action_submit` checks CSRF (:1056) and then `actions::admit`
(:1182, :1241), whose first test is the action's `min_role` (`core/admin/src/engine/actions.rs:103-107`). Not verified: that every action declaration in
every module has `min_role` of Operator or above; Step 13 checks it on the live panel.
`adminctl create-user` has no password length rule, defaults to role `admin`, and on an
existing user resets the password and keeps the role (R).

**HTTP rate limit** (`core/app/src/lib.rs:1164-1196`): the limiter mounts only when the
effective rps is above 0. `cmd/server` passes no default although its own comment says it
fronts the same two public planes as gateway-svc (`cmd/server/src/main.rs:83-85`); `cmd/gateway-svc`
sets (20.0, 40), and with a default set an explicit 0 fails startup
(`RateZeroPolicy::Reject`). No fleet profile, weles file or compose file sets
`RATE_LIMIT_RPS` today. The limiter and the metrics recorder skip
`INFRA_PATHS` (`core/httpmw/src/lib.rs:52-57`); `core/metrics/src/lib.rs:64` keeps a second
copy of that list although the crate already depends on `httpmw`.

**Client address** (`core/httpmw/src/client_ip.rs:61-90`): an untrusted peer is returned as
is; a trusted peer with no usable forwarding header is also returned as is. A same-host
reverse proxy that adds no `X-Forwarded-For` therefore makes every visitor resolve as
loopback.

**Infra endpoints**: `/healthz` and `/readyz` are mounted in `core/app/src/lib.rs:1073-1087`; `readyz_response` (:1609-1650) runs `SELECT 1` on every call (2 s bound) and on failure
returns 503 with a JSON map of check name to raw error string. `/metrics` is mounted by
`core/metrics/src/lib.rs:150`. Consumers (R): devctl, weles and verifyctl read only the
status code on `127.0.0.1`; splitproof reads the 503 body (`[RDY-DEAD]`, :6431-6450) and
`/metrics` text (`[MX1]`, `[MX2]`, :6248-6254), also on loopback; `core/app/src/tests.rs`
:782-815 asserts exact `readyz_response` bodies (R).

**HTTP server**: axum-server 0.8.0, hyper 1.10.1, hyper-util 0.1.20 are in `Cargo.lock`; `hyper-util`
is not a direct dependency of the workspace or of `core/app`. The three serve paths
(`core/app/src/lib.rs:1420, :1475, :1504`) set no timer, so hyper's header-read timeout is
inert. hyper starts that timer every time it waits for a request head, an idle keep-alive
connection included (`hyper-1.10.1/src/proto/h1/conn.rs:211-268`), so the value is also the
keep-alive idle limit. `core/app/src/tests.rs` already binds a loopback listener (:1060).

**Guests**: `POST /accounts/guest` is `auth = "none"` (`api/accounts/api/src/lib.rs:208`) and
still needs a valid `X-Api-Key`. `create_guest` (`modules/accounts/src/lib.rs:934`) has no
limit. Load-shed precedent in the same file: `Error::unavailable(...)` (:865). Consumers
(R, from the plan review): splitproof calls `create_guest` at about 20 sites, demoseed
creates 24 guests by default.

**Storage caps**: `storageapi::MAX_VALUE_BYTES = 65_536` (`api/storage/api/src/lib.rs:48`) and `MAX_OBJECTS_PER_OWNER = 10_000` (:51). Enforced in `modules/storage/src/service.rs:43` and
`:299`; displayed in `modules/storage/src/admin.rs:139, :228`. Env-knob precedent:
`modules/notifications/src/projection.rs` `retention_days_from_env` (:93).

**API keys**: authentication is decided by `Store::lookup` (`modules/apikeys/src/store.rs:248-260`),
one statement over `secret_hash`. The dev seed runs in `migrate` only when
`APIKEYS_DEV_SEED` is truthy (`modules/apikeys/src/lib.rs:271-292`) and nothing ever removes
the rows, so they keep authenticating after a restart without the flag. The flag is read
from process env by a private function (:315); no test calls `migrate`.

**Mail**: `TEST_SEND` is declared at `modules/mail/src/admin.rs:312` through the `act` helper,
which hardcodes `min_role: Role::Operator` (:233). admincheck does not record roles;
admindiff names `mail/test-send` as a drawn head action (`tools/admindiff/src/crawl_tests.rs:244`).

**Explicit-only flags**: each has its own private parser (`modules/apikeys/src/lib.rs:315`, `modules/wallet/src/lib.rs:114`, `modules/gateway/src/verifier.rs:155`, `modules/gateway/src/keys.rs:358`, `core/admin/src/lib.rs:1062`); there is no shared one.

**Demo tooling**: `demoseed` uses only the public HTTP API over plain HTTP, hardcodes the
dev keys, and ends the run if its one `GET /healthz` fails (R). The `Dockerfile` builds
`-p server -p adminctl` into a distroless image with no shell. `demos/webui` is mounted
unconditionally (`cmd/server/src/main.rs:91`); `README.md` names it at :185 and :395.
`compose.yaml` (project `swarog`) publishes HTTP and 9100/udp, has no server healthcheck,
and keeps `pgdata` and `acme` as named volumes. Compose appends `ports` lists across
files unless the overlay uses `!override`. One `adminctl` service creates one user
(`compose.dev.yaml:9-19`). Compose files have no automated check.

## Plan review

One `core-reviewer` review (model fable, 2026-11-23) rejected the first draft with 20
findings. All are addressed in this text; there is no second plan review. The structural
ones became owner decisions Q3 (lock reset), Q5, Q6 and Q7. Concerns the reviewer could not
verify and the lead did not close are listed under **Not checked**.

## Decisions proposed to the owner

Each has a recommendation; the steps below are written for the recommended answer.

- **Q1. What the public sees.** Recommended: the admin panel only. After seeding, the server
  restarts without any dev flag, so no API key exists and every player op answers 401.
  `GET /` stops serving the demo SPA (Step 8). The alternative (open player API with the
  SPA) keeps `ACCOUNTS_DEV_AUTH` and a client key public and needs a per-IP registration
  limit that does not exist yet; it would be a follow-up plan.
- **Q2. Role of `demo/demo`.** Recommended: `viewer`. A real `admin` account stays, with a
  password only the owner knows; the reset script refuses one shorter than 20 characters.
- **Q3. Lockout shape (reverses [R2]).** Recommended: lock the pair (username, client
  address) instead of the username, and a successful login no longer clears the address
  row. Without the second part a visitor logs in as `demo/demo` and resets his own
  address counter at will. Costs, to be read together: a guess spread over many addresses
  is no longer stopped at 5 per user, and the limiter keys full IPv6 addresses, so one /64
  holder has unlimited addresses. The `admin` password is then protected by its length,
  the two argon permits and the HTTP limiter. An honest operator who mistypes 20 times
  from one address within 24 hours is locked out for up to 15 minutes.
- **Q4. Guest limit shape.** Recommended: a creation budget inside `accounts` (Step 4),
  one bucket per process. It bounds growth; one abuser can use it up, and honest guests
  then get 503 until it refills. A per-IP limit needs the peer address threaded through
  the player front and the gateway dispatch; that is a separate plan if wanted.
- **Q5. Monolith rate limit default (product-wide).** Recommended: `cmd/server` gets the
  same always-on default as gateway-svc (20 rps, burst 40), so a bare binary is limited and
  `RATE_LIMIT_RPS=0` fails startup there too. The dev profiles that drive the monolith
  hard (devctl, weles, the compose dev overlay, the demo seed phase) set a high explicit
  rate. The alternative, setting the rate only in `compose.yaml`, leaves every other way
  of starting the monolith unlimited.
- **Q6. Who may read `/metrics` and readiness detail (product-wide).** Recommended: nobody
  by default; `INFRA_DETAIL_CIDRS` lists the client addresses that may, and the dev
  profiles set loopback. This closes the same-host-proxy case and makes a Prometheus
  scrape an explicit line of configuration. The alternative, loopback allowed by default,
  needs no profile edits but opens both endpoints to everyone behind a same-host proxy
  that sends no `X-Forwarded-For`.
- **Q7. Uncommitted files.** `tools/splitproof/src/main.rs`, `tools/splitproof/src/notifications_admin_checks.rs` and `cmd/admin-svc/src/lib.rs` carry uncommitted changes that are not this plan's. Step 11
  edits `tools/splitproof/src/main.rs` and cannot start until they are committed or the
  owner says how to treat them.
- **Q8. Step 3 (header-read timeout)** is outside the eight audit points. Recommended:
  keep it.

## Invariants

- I1. A failed login for user U from address A never denies a correct-password login for U
  from another address.
- I2. Five failures for (U, A) lock (U, A) with the existing backoff; twenty failures from A
  lock A for every user, and no login from A clears that count. Failed logins keep one
  identical generic 401. Unknown and invalid usernames still create no user-keyed row.
  Audit targets stay `user:<name>`; the address stays in the detail.
- I3. `/metrics` and the `/readyz` failure detail are served only to a client whose
  resolved address is inside `INFRA_DETAIL_CIDRS` (default empty). Everyone else gets 404
  for `/metrics` and a body-less 503 for a red `/readyz`. Status codes of `/healthz` and `/readyz`
  are unchanged for every client.
- I4. `/readyz` runs at most one `SELECT 1` per second per app instance, whatever the
  request rate. The cache is a field of the instance, not a static.
- I5. A process whose `APIKEYS_DEV_SEED` is not truthy never authenticates a dev seed
  secret, whatever the database holds and whatever another process wrote there.
- I6. Storage caps can only be lowered by configuration, never raised above the contract
  constants; every enforcement and display site reads the same configured value.
- I7. Both topologies behave the same: every code step is in a module or core crate that
  runs unchanged in `cmd/server` and in its `cmd/<name>-svc`, except Steps 8 and 9, which are
  the monolith main by definition.

## Steps

Every implementation brief says `comments: default NONE` and carries the step text plus
the invariants it names. `cargo fmt` is not safe in this repo; code is hand-formatted.
Verification is the named crate tests, one cargo rollout at a time.

### Step 1 — Lock the (user, address) pair instead of the user `[fable]`

- (a) `core/admin/src/lib.rs` (`authenticate_and_mint`, the subject construction, the
  success delete at :763, the two event emissions, the module header lines that describe
  the lock); `core/admin/src/tests.rs`.
- (b) First: it is the one defect that lets a visitor deny the owner his own panel.
- (c) The user subject becomes one row per (username, client address). The `ip:` subject
  and its threshold are unchanged, but the success path deletes only the pair row it
  locked (I2). Both subjects are still taken under the advisory locks in a fixed order.
  `login-locked` fires once when the pair row reaches the threshold. Both events keep
  `user:<name>` as target. Old `user:<name>` rows are never read again and age out
  through the existing cleanup. No DDL change, so no wipe. The commit message names the
  reversal of [R2]. Tests, in-step: rewrite `user_locks_at_five_and_unlocks_after_window`
  for the pair; a test for I1 (five failures from A, then the correct password from B
  succeeds and from A is still denied); a test that a success from A leaves A's address
  count; a test that the event target is `user:<name>`; the other pinned tests stay
  green. Bar: restoring the old subject makes the I1 test fail. Verify: `cargo test -p admin`.
- (d) `core-implementer`, model fable.

### Step 2a — `/metrics` and readiness detail only for listed addresses `[fable]`

- (a) `core/httpmw/src/lib.rs`, new `core/httpmw/src/infra_guard.rs` and its tests file;
  `core/app/src/lib.rs` (router assembly ~:1073-1087 and ~:1164-1196, the detail branch
  of `readyz_response`); `core/app/src/tests.rs`; `core/metrics/src/lib.rs` (:64, use
  `httpmw`'s list instead of its own copy); the dev profiles that read detail:
  `tools/processctl/src/fleet.rs`, `weles/fleet.monolith.toml`, `weles/fleet.split.toml`.
- (b) Independent of Step 1; before Step 10b because the demo overlay relies on it.
- (c) `httpmw` owns the infra path list and `client_ip`, so the rule lives there: one
  function that answers whether a resolved client address may see infra detail, and a
  layer `core/app` mounts on the whole router in every process, whether or not the rate
  limiter is on. `INFRA_DETAIL_CIDRS` is parsed once at startup beside
  `TRUSTED_PROXY_CIDRS`; unset is empty, an unusable value fails startup. The layer
  answers 404 for `/metrics` from an unlisted client and marks the request so the
  `/readyz` handler knows whether to include the failure map (I3). Every fleet profile
  gets `INFRA_DETAIL_CIDRS=127.0.0.1/32` on every process. Tests, in-step: layer tests
  with a listed and an unlisted `ConnectInfo`, a forged `X-Forwarded-For` from an
  untrusted peer, and the empty default; the exact-body tests at :782-815 stay for the
  listed case. Verify: `cargo test -p httpmw`, `cargo test -p metrics`, `cargo test -p app`, `cargo test -p processctl`, in that order.
- (d) `core-implementer`, model fable.

### Step 2b — Cached database ping in `/readyz` `[fable]`

- (a) `core/app/src/lib.rs` (`readyz_response` :1609-1650 and the state it reads); `core/app/src/tests.rs`.
- (b) After Step 2a: same function.
- (c) The ping result is kept for one second behind a single-flight guard held in the app
  instance (I4); contributed checks are already cached verdicts and are still evaluated
  per call. Test, in-step: N calls inside the window issue one ping, counted through an
  injected clock and counter, not a sleep. Bar: removing the cache makes it fail. Verify:
  `cargo test -p app`.
- (d) `core-implementer`, model fable.

### Step 3 — HTTP header-read timeout `[fable]`

- (a) Root `Cargo.toml`, `core/app/Cargo.toml`, `Cargo.lock` (`hyper-util` becomes a direct
  dependency at the version already locked); `core/app/src/lib.rs` (the serve paths at
  :1420, :1475, :1504 and `Config`); `core/app/src/tests.rs`.
- (b) After Step 2b: same file, never two writers in it at once.
- (c) All three serve paths configure the hyper builder through `http_builder()` with a
  `hyper_util::rt::TokioTimer` and an HTTP/1 header-read timeout taken from a new `Config`
  field (default 30 s, a builder method for tests, no env knob). One helper applies it so
  the three paths cannot drift. The value is also the keep-alive idle limit; 30 s is
  chosen so pooled clients (gateway passthrough, splitproof, demoseed) see the ordinary
  idle close they already handle. Test, in-step, in `core/app/src/tests.rs`: a raw TCP
  client sends a partial request line to a server built with a short timeout and observes
  the close; it waits on the close event with a generous outer bound per
  `docs/reference/testing.md`. Bar: removing the helper from the plain-TCP path makes it
  fail. Verify: `cargo test -p app` and `cargo test -p server --test tls_front`.
- (d) `core-implementer`, model fable.

### Step 4 — Guest creation budget in `accounts` `[opus]`

- (a) `modules/accounts/src/lib.rs` (`create_guest` :934, the env read beside `dev_auth`
  :1230, the module header); new `modules/accounts/src/guest_budget.rs` with its tests;
  `tools/processctl/src/fleet.rs` (monolith and accounts-svc profiles),
  `weles/fleet.monolith.toml`, `weles/fleet.split.toml`, `compose.dev.yaml`.
- (b) Independent of Steps 1-3 in code; after Step 2a because it edits the same profile
  files.
- (c) A token bucket owned by the accounts module instance (not a static), checked at the
  top of `create_guest` before any database work; an empty bucket returns
  `Error::unavailable`, like the login admission at :865. `ACCOUNTS_GUEST_RPS` and
  `ACCOUNTS_GUEST_BURST`: unset takes the defaults (1.0 and 30); zero, negative or
  unparsable fails startup. There is no "off" and no "unlimited" value. The dev profiles
  set 1000 and 1000 so splitproof and demoseed are not throttled. The bucket takes its
  clock as a parameter. Federated first-sight login is not covered: it needs a valid
  provider token. Tests, in-step: refill and exhaustion with a fake clock; `create_guest`
  returns Unavailable when the budget is spent and writes no row; config parsing table.
  Verify: `cargo test -p accounts`, `cargo test -p processctl`.
- (d) `core-implementer`, model opus.

### Step 5 — Configurable storage caps `[opus]`

- (a) `modules/storage/src/service.rs` (:43, :299), `modules/storage/src/admin.rs` (:139,
  :228), `modules/storage/src/lib.rs` (config read and module header),
  `modules/storage/src/service_tests.rs`, `modules/storage/src/store_tests.rs`; the doc
  comments on the two constants in `api/storage/api/src/lib.rs` (:48, :51), which become
  "upper bound; a deployment may configure less".
- (b) Independent; touches no file of Steps 1-4.
- (c) `STORAGE_MAX_VALUE_BYTES` and `STORAGE_MAX_OBJECTS_PER_OWNER`, parsed once at module
  construction into one config value that the service and the admin provider both read
  (I6). Unset takes the contract constant; zero, non-numeric or above the constant fails
  startup. The constants keep their names, types and values, so the public-API baseline
  must not change; a changed baseline is a stop-and-report, not a re-bless. Tests,
  in-step: a service built with lower caps rejects a value and an object count that the
  defaults accept; config parsing table. Verify: `cargo test -p storage`.
- (d) `core-implementer`, model opus.

### Step 6 — Dev API keys do not authenticate without the flag `[opus]`

- (a) `modules/apikeys/src/lib.rs` (module construction, `migrate` :271-292, the flag
  read :315, module header), `modules/apikeys/src/store.rs` (`lookup` :248-260), `modules/apikeys/src/tests.rs`.
- (b) Independent; Step 10b's reset procedure depends on it.
- (c) The authority is `lookup`. The flag is read once at module construction and
  carried as data to the store. With the flag off, a presented secret whose digest equals
  the digest of a `DEV_SEED_KEYS` secret resolves to "unknown key" before the query, so
  rows left by an earlier boot or written by another process never authenticate (I5).
  The match is by digest, so an operator key that happens to be named `dev-client`
  is unaffected. `migrate` keeps seeding only with the flag and deletes nothing. Tests,
  in-step, with the flag passed as a value and no env mutation: seed the keys, look both
  up through a flag-off store and get none, look an unrelated key up and get it, look
  both up through a flag-on store and get them. Bar: removing the refusal makes the first
  assertion fail. Verify: `cargo test -p apikeys`.
- (d) `core-implementer`, model opus.

### Step 7 — Mail test-send requires `Admin` `[sonnet]`

- (a) `modules/mail/src/admin.rs` (:233 helper, :312 `TEST_SEND` declaration), `modules/mail/src/admin_tests.rs`.
- (b) Independent.
- (c) The `TEST_SEND` declaration carries `min_role: Role::Admin`; the other mail actions
  stay `Operator`. It is the first Admin-only action. The refusal itself is the
  engine's (`actions::admit`), already covered in `core/admin`; the test here asserts the
  manifest: `test-send` is `Admin` and every other mail action is `Operator`. No
  admincheck or admindiff baseline records roles. Verify: `cargo test -p mail`.
- (d) Mechanical lane, model sonnet.

### Step 8 — Demo SPA mounts only on request `[sonnet]` (only if Q1 = admin panel only)

- (a) `cmd/server/src/main.rs` (:91), `tools/processctl/src/fleet.rs` (monolith profile),
  `weles/fleet.monolith.toml`, `compose.dev.yaml`, `README.md` (:185).
- (b) After Step 4 (shared profile files); before Step 10b.
- (c) `cmd/server` pushes `webui::WebUi` only when `WEBUI_DEMO` is explicitly truthy. The
  parser is a private function in `cmd/server` with the same truth table as the five
  existing private ones; sharing them is listed under leftovers. The three monolith dev
  profiles set the flag. Test, in-step: the parser's truth table. Verify:
  `cargo test -p server` and `cargo test -p processctl`.
- (d) Mechanical lane, model sonnet.

### Step 9 — The monolith is rate-limited by default `[opus]` (only if Q5 = yes)

- (a) `cmd/server/src/main.rs` (:96), `tools/processctl/src/fleet.rs` (monolith profile),
  `weles/fleet.monolith.toml`, `compose.dev.yaml`, the comment block at
  `core/app/src/lib.rs` ~:1161-1169 that says only the gateway is always on.
- (b) After Step 8 (same files) and after Step 3 (`core/app/src/lib.rs`).
- (c) `cmd/server` calls `with_rate_limit_default(20.0, 40)` as gateway-svc does, so the
  decision at `core/app/src/lib.rs:1170-1176` applies unchanged: on by default, an
  explicit zero fails startup. The three monolith dev profiles set
  `RATE_LIMIT_RPS=10000` and `RATE_LIMIT_BURST=10000`. Test, in-step: the existing
  `core/app` tests already cover the default-set branch; this step adds a `cmd/server`
  test that the config it builds carries the default. Verify: `cargo test -p server`, `cargo test -p processctl`.
- (d) `core-implementer`, model opus.

### Step 10a — Image and base compose: limits and pass-throughs `[sonnet]`

- (a) `Dockerfile` (:7-12), `compose.yaml`.
- (b) After Steps 2a, 4, 5 and 9: it passes their knobs through.
- (c) `Dockerfile`: add `-p demoseed` to the build and the binary to the copy lines.
  `compose.yaml`: bare pass-throughs for `RATE_LIMIT_RPS`, `RATE_LIMIT_BURST`, `INFRA_DETAIL_CIDRS`, `ACCOUNTS_GUEST_RPS`, `ACCOUNTS_GUEST_BURST`, `STORAGE_MAX_VALUE_BYTES`, `STORAGE_MAX_OBJECTS_PER_OWNER`, `WEBUI_DEMO`. Both services gain `mem_limit`, `cpus`, `pids_limit` (1g / 2 / 512 for
  server, 1g / 2 / 256 for postgres, each overridable through a `SWAROG_*` variable) and
  `logging` with `json-file`, `max-size: 10m`, `max-file: "5"`. Verify:
  `docker compose -f compose.yaml config` and `-f compose.yaml -f compose.dev.yaml config`.
- (d) Mechanical lane, model sonnet.

### Step 10b — Demo overlays and the reset script `[opus]`

- (a) New `compose.demo.yaml`, new `compose.demo-seed.yaml`, new `scripts/demo-reset.sh`.
- (b) After Steps 6, 8 and 10a.
- (c) Every command in the script passes `-p swarog-demo`, so both phases share one
  `pgdata` volume. Every `ports` override uses `!override`.
  - `compose.demo.yaml`: no dev flag; `MAIL_PROVIDER=log`, `MAIL_FROM=demo@localhost`; `STORAGE_MAX_VALUE_BYTES=4096`, `STORAGE_MAX_OBJECTS_PER_OWNER=100`; server ports only
    `${SWAROG_BIND}:443:8080`, so 9100/udp is not public; `TLS_MODE=acme` with `ACME_DOMAINS` and `ACME_CONTACT` from the host `.env`; two one-shot services shaped like
    `admin-seed`: `demo-user` (`create-user demo --role viewer`, `ADMINCTL_PASSWORD=demo`) and `owner-user` (`create-user admin --role admin`, `ADMINCTL_PASSWORD=${DEMO_ADMIN_PASSWORD:?}`); the
    server depends on both completing.
  - `compose.demo-seed.yaml`: the four dev flags, `TLS_MODE=off`, `ADMIN_COOKIE_SECURE=0`, `RATE_LIMIT_RPS=10000`, `RATE_LIMIT_BURST=10000`, `ACCOUNTS_GUEST_RPS=1000`, `ACCOUNTS_GUEST_BURST=1000`, server ports only `127.0.0.1:8080:8080`, and a `demoseed`
    service (`entrypoint: /usr/local/bin/demoseed`, `--base-url http://server:8080`) under a `seed` profile.
  - `scripts/demo-reset.sh` (`set -euo pipefail`): refuse a `DEMO_ADMIN_PASSWORD` shorter
    than 20 characters; stop the project; remove only the `pgdata` volume (`acme` must
    survive, or every reset re-issues a certificate and hits the Let's Encrypt limit);
    start the seed phase; poll `http://127.0.0.1:8080/readyz` until 200 with a bounded
    number of attempts; run the `demoseed` service to completion; stop; start the demo
    phase. Any failure exits non-zero with the phase named and leaves the seed phase
    stopped, so dev keys are never left published. `.sh` only: it runs on the Linux
    host.
  No automated check exists for compose files. Verify: `docker compose ... config` for
  both combinations with `-p swarog-demo`, `bash -n scripts/demo-reset.sh`, and Step 13.
- (d) `core-implementer`, model opus.

### Step 11 — Splitproof: pair lock on the split `[test-author]` (blocked on Q7)

- (a) `tools/splitproof/src/main.rs` (`[AD2]`, `[AD2b]`, `[AD2c]`, ~:4984-5054).
- (b) After Step 1 has landed and compiles.
- (c) Landed behaviour: Step 1's commit. Previously-wrong branch: five failures for
  `prooflock` from one address denied a correct password from any address. `[AD2]` asserts
  the pair row (fails = 5, `locked_until = updated_at + 32s`) and that no global user row
  exists; a new assertion sends the correct password for the same user with a different
  resolved client address, through `X-Forwarded-For` from the trusted loopback peer, as
  `[AD2b]` already does, and expects success. Topology at risk: split (admin-svc behind
  gateway-svc). splitproof has no assertion filter, so the step runs the whole tool once,
  as the only rollout on the machine, and reports the `[AD2*]` lines; other admin
  failures are expected under the standing ruling. Until this step has run, I1 is proven
  on the monolith only, and the plan's report says so.
- (d) `test-author`, model fable; review adds `proof-auditor`.

### Step 12 — Docs `[docs]`

- (a) New `docs/reference/public-demo.md` (deployment shape, reset procedure, cron line,
  what a visitor can and cannot do, residual risks); `docs/reference/hetzner-deploy-checklist.md`
  (pair lock in the spot-check, the monolith rate limit, `INFRA_DETAIL_CIDRS` for a
  Prometheus scrape, the same-host proxy rule, the dev-flag line extended with `WEBUI_DEMO`); `.claude/rules/domain-modules.md` (admin lock wording, the accounts and storage knobs,
  apikeys flag-off refusal, webui flag); an errata paragraph appended to
  `docs/plans/2026-07-10-2314-admin-hardening-plan.md` naming the [R2] reversal and this
  plan; `README.md` compose section and :395; `docs/todo/admin.md`, `docs/todo/accounts.md`, `docs/todo/core-app.md` for the leftovers the owner defers.
- (b) Last, against landed code.
- (d) `docs-writer`, model sonnet.

### Step 13 — Live acceptance on the demo host (owner, with the lead reporting)

Not an implementation step; a failure is reported with options, not fixed in a loop.

- The admin panel loads over HTTPS as `demo/demo`, shows seeded data and offers no enabled
  mutating action on any page; the real `admin` logs in.
- No page a viewer can open shows other visitors' addresses, secrets or configuration
  values the owner does not want public.
- Server logs show real client addresses over IPv4 and over IPv6, not the Docker bridge
  address. If they show the bridge address, every per-IP limit and the address lock
  collapse into one bucket and the overlay must change before the demo goes public.
- Five wrong passwords for `admin` from one machine do not stop `admin` logging in from
  another address.
- `curl https://<host>/metrics` answers 404; `/readyz` answers 200 with no detail.
- `curl -H "X-Api-Key: dev-key-server" https://<host>/leaderboard` answers 401; the push
  socket and `/accounts/epic` give nothing useful without a key.
- A page load of the busiest admin page stays under the rate limit (no 429).
- `scripts/demo-reset.sh` run twice in a row leaves a working demo and reuses the
  certificate; during the seed phase port 8080 is not reachable from outside.

## Review and commits

Each code step gets one `core-reviewer` pass (model fable) on its commit; Steps 1-3 may
get the second round the rules allow for `core/`. Order: 1, 2a, 2b, 3 serial; 5, 6, 7 may
run beside them (disjoint files); 4, 8, 9 serial after 2a (shared profile files); 10a,
10b, 11, 12 last. Commit subjects end `(public-demo-hardening step <id>)`.

## Not checked

- Whether a stalled TLS handshake is bounded on the ACME serve path; Step 3 covers
  HTTP/1 headers only, not the handshake and not HTTP/2.
- Whether the split gateway retries an `Unavailable` from `create_guest`.
- What every viewer-visible panel renders (Step 13 checks it by eye).
- `core/app/src/tests.rs` :782-815, splitproof :6431-6450 and the [R2] lines were located
  by search, not read in full.

## Leftovers for owner

- **HTTP connection cap.** Nothing bounds the number of open HTTP connections.
  Recommendation: defer, track in `docs/todo/core-app.md`.
- **IPv6 /64 keying.** `IpLimiter` and the lock subjects key the full address. See Q3.
  Recommendation: defer, track.
- **Abandoned guests are never removed.** Step 4 bounds the rate, not the total.
  Recommendation: defer.
- **Disk is not capped.** A full volume still stops Postgres. With Q1 = admin only the
  public writers are login attempts, sessions and the audit trail, all rate-limited.
- **Six private copies of the explicit-flag parser** after Step 8. Recommendation: defer.
- **Admin and Operator are the same role in practice.** Only mail test-send becomes
  Admin-only here. Recommendation: decide when the apikeys admin page lands.

# One function call per DB operation — research summary

Date: 2026-12-06. Basis for the plan of the owner direction recorded in
`docs/todo/performance.md` ("Every multi-round-trip DB operation as one SQL
function call", commit 4bb6d900): every op that takes more than one round trip
to Postgres becomes one call of a `CREATE OR REPLACE FUNCTION`, one pattern
everywhere, whatever its measured cost; redundant queries go in the same pass.
Precedent: `storage.create_object`.

Three read-only researcher agents mapped the code at commit 142d1f4a
(A: seven player-facing modules; B: the remaining modules; C: core).
Their reports are kept verbatim below. Anchors are path:line at that commit.

## Measurement (run `run/loadgen/20261206-100248`, pg_stat_statements)

- 3.41M client ops sent 4.97M top-level statements (1.46 per op).
- One round trip already: storage get/list/put, party get/heartbeat,
  notifications list/markRead, wallet, inventory listMine, characters list,
  leaderboard, accounts.me.
- Two round trips: party.create (create() + view re-read), party.leave
  (party_of + leave()), friends.list/pending (edges + Directory
  `players_by_id`, 431,607 calls).
- Event plane: 34,999 events; about 69k deliveries, each 6 plane statements
  (BEGIN, subscription lock, next event, SAVEPOINT, cursor UPDATE, COMMIT)
  plus the handler's.
- Setup ops: createGuest about 14, characters.create 7, friends.request 9,
  friends.accept 5.

## Conflict between the reports, resolved

Report A says the modules cannot emit a durable event from SQL. That is wrong:
`emit_tx` is already one statement, `SELECT asyncevents.emit_event(...)`
(`core/asyncevents/src/store.rs:478`), and config already calls
`asyncevents.append_event` from module SQL (`modules/config/src/lib.rs:213`,
allowed by `tools/archcheck/src/main.rs:148`). A module function can emit
when Rust encodes the payload and passes it as a jsonb parameter. Which plane
function a module may call is an open owner decision (below).

## Open owner decisions

1. Emit from SQL: add `emit_event` to the archcheck allowlist, or module
   functions call `append_event` + `ensure_history_contract`.
2. A cross-service call (Directory, authz, loreserver, SMTP) runs before the
   transaction and the rest is one function (friends accept, party invite,
   groups invite) — acceptable?
3. Event plane: a `claim_next` function in this sweep (6+N → 5+N)? Drop the
   SAVEPOINT (→ 4+N, changes failure semantics)?
4. `statement_timeout` cannot be set inside a function: connection-level
   timeout, or keep `SET LOCAL` (mail, party sweep, scheduler)?
5. Move request-path prunes (`/authorize`, `/device_authorization`, oauth
   state, admin login sessions) to the scheduler?
6. Cache the revocation snapshot in `verify_access_token`?
7. Budgeted sweeps as one plpgsql loop with `clock_timestamp()`?
8. Scheduler (session lock) and match (pre-check skips rating on replay) stay
   as they are unless the owner decides otherwise.

## Report A — player-facing modules

I've mapped every op in all seven modules. One finding changes the plan: in 6 of the 7 modules (all but leaderboard), the ops with the most round trips emit a durable event in the middle of their transaction, and nothing in the module can write that event from SQL today. Counts below are how many separate trips to Postgres an op makes. `BEGIN`, `COMMIT` and `ROLLBACK` count as one each. In event handlers the event plane owns the transaction, so only the handler's own statements are counted. JWT signing reads the signing key on the same connection when its cache has expired (`modules/accounts/src/jwt.rs:267`); I count that as at most one extra and leave it out of the tables.

## Answer
- **Storage already follows the pattern on its player ops.** Create is one `storage.create_object` call (`store.rs:62`), and update, read, delete and list are one statement each.
- **The other modules issue their checks one statement at a time.** Each op takes an advisory lock, reads the purge tombstone, checks existence, writes, then writes again. Wallet `credit`/`debit` takes 8 trips, characters `create` 7, the account and token flows 8 to 14, and device polling plus minting about 15.
- **What blocks a single function call:**
  - **B1, event emit.** `bus.emit_tx` is one call of `asyncevents.emit_event(...)` (`core/asyncevents/src/store.rs:478`), but the payload is a Rust struct encoded in Rust (`core/bus/src/lib.rs:321`). Folding it into a module function means either building the event JSON in SQL, which couples the module to core's event schema and to the event contract, or accepting "function + emit" (4 trips with `BEGIN`/`COMMIT`). This is your decision.
  - **B2, JWT signing.** Signing happens in Rust from what `mint_access_tx` returns (`lib.rs:700-711`) and writes nothing, so it can run after the function returns.
  - **B3, calls to another module or service before the transaction.** Authz, characters `Ownership` and the accounts `Directory` are called before any statement, so they don't block folding the database part.
  - **B4, the sweeps' Rust time budget.** It can become `clock_timestamp()` inside plpgsql.
- **Nothing else needs data back from Rust between statements.** Argon2 runs before the transaction, and the PKCE SHA-256 can be computed before the call and passed in.

## Request-path ops

**storage** (`modules/storage/src`)
| op | anchor | trips now | one function? | blocker | redundant |
|---|---|---|---|---|---|
| admin `saves` | admin.rs:54-55 | 2 | yes | none | the totals and page reads could be one query |
| already 1 | create (`store.rs:398`), put/update (`:430`), get (`:461`), delete (`:552`), list (`:506`), admin tile/purges | 1 | – | – | – |

**wallet** (`modules/wallet/src`)
| op | anchor | trips now | one function? | blocker | redundant |
|---|---|---|---|---|---|
| `credit`/`debit` (plus admin grant/revoke) | service.rs:392 → `apply_on` :268; store.rs:203, 226, 242, 310, 357, 384, 420, 446 | happy 8 (lock, purged?, ledger insert, balance update, `balance_after` update, emit); first balance of a currency 9; duplicate 6; insufficient funds 7 | yes except the emit | B1 | `set_balance_after_tx` (store.rs:420) re-updates the ledger row just inserted; inserting it after the balance is computed removes it. The lock and purge check could merge. |
| admin `move_currency` | admin.rs:250 | 1 call to accounts `Directory` (another service) + 8 | DB part yes | B3 (Directory is before the transaction), B1 | – |
| admin `create_currency` | service.rs:257 | 1 (`acquire` only, no transaction) | already | – | – |
| admin ledger/tiles | admin.rs:176, 204 | 2–3, run in parallel (`try_join!`) | yes | – | – |
| already 1 | `balances`, `currencies`, `my_balances`, `list_currencies`, admin fact/column/spent/purges | 1 | – | – | – |

**inventory** (`modules/inventory/src`)
| op | anchor | trips now | one function? | blocker | redundant |
|---|---|---|---|---|---|
| dev `grant` | service.rs:105-172 | 7 (`BEGIN`, item exists, lock, purged?, grant, `COMMIT`, list) | yes | none | the item-existence read could be the FK error; the list after commit could come back from the same function |
| `list_character` | service.rs:63 | characters `owner_of` call + 1 | DB part is 1 | B3 | possibly: the local projection `inventory.character_owners` (projection.rs:169) already maps character to player. Replacing the call is your decision (Open 3). |
| admin `grant` | admin.rs:141, 152-185 | 9 (`BEGIN`, claim request id, lock player, purged?, lock character, is-character-of, item exists, grant, `COMMIT`) | yes | none | – |
| admin `revoke` | admin.rs:188-198 | 3 (`BEGIN`, delete, `COMMIT`) | yes | – | **the transaction wraps a single statement; one auto-committed delete is enough** |
| admin `prepare_grant` | admin.rs:205-209 | 2 | yes | – | – |
| already 1 | `list_mine`, admin `prepare_revoke`/count/purges/kinds | 1 | – | – | – |

**characters** (`modules/characters/src`)
| op | anchor | trips now | one function? | blocker | redundant |
|---|---|---|---|---|---|
| `create` | service.rs:93-160 | 7 (`BEGIN`, lock, purged?, count, insert, emit, `COMMIT`); refused paths 4–5 | yes except the emit | B1 (`character.created` needs the new id) | the count could be inside the insert under the lock |
| `delete` | service.rs:182-213 | 4 (`BEGIN`, delete returning, emit, `COMMIT`); not found 3 | yes except the emit | B1 | – |
| already 1 | `list`, `Ownership::owner_of` (hypothesis: `store.get`, store.rs:137), admin panels | 1 | – | – | – |

**apikeys** (`modules/apikeys/src`)
| op | anchor | trips now | one function? | blocker | redundant |
|---|---|---|---|---|---|
| admin keys panel | admin.rs:90, 97, 103 | 3, one after another | yes | – | they could run in parallel or as one query |
| admin `change_role` | admin.rs:155-182 | 2 (read key, CAS update); conflict 3 | yes | none | the read exists for the no-op and revoked checks, which a function could return |
| admin `edit_role` | admin.rs:219-243 | 2; conflict 3 | yes | – | same pattern |
| admin `delete_role` | store.rs:420-440 | 1; FK conflict 2, retried up to `DELETE_ROLE_ATTEMPTS` | yes | – | – |
| already 1 | gateway key check `lookup` (store.rs:325, behind a 5 s cache), `create_key`, `create_role`, `revoke_key`, admin roles | 1 | – | – | – |

**accounts** (`modules/accounts/src`; "session mint" below means `client_allows`, `insert_family`, refresh root if granted, `mint_access`: lib.rs:635-697)
| op | anchor | trips now | one function? | blocker | redundant |
|---|---|---|---|---|---|
| `create_guest` | lib.rs:1755 → `external_login` :987 | 14 (`BEGIN`, identity lock, lookup, handle claim (+1 per collision), player insert, identity insert, emit `registered`, session mint (4), stamp, `COMMIT`) | yes except the emit | B1, B2 | **`stamp_identity_used_tx` updates the identity row inserted a moment earlier** |
| `login` (password) | lib.rs:1726 → :720 | 1 identity read, argon2, then 7 (`BEGIN`, session mint, stamp, `COMMIT`) | yes after argon2 | B2 | – |
| `login_federated` | lib.rs:1740 | provider HTTP check, then existing player 9, new player 14 | yes except the emit | B1, B2 | – |
| `register` | lib.rs:1690 → `register_hashed` :946 | argon2, then 11 | yes except the emit | B1, B2 | the stamp right after the identity insert |
| `refresh` (op path; `/token` adds 1 client read) | lib.rs:1276 | rotate 7 (`BEGIN`, KEY SHARE select, update, `family_client`, successor insert, `mint_access`, `COMMIT`); grace replay 7; reuse kills the family 8 | yes | B2 | the KEY SHARE select and update are separate (store.rs:1035-1053), and `family_client_tx` re-reads the family just joined |
| `link` | lib.rs:1785 → :1138 | provider check, then 6–7 (`BEGIN`, 2 locks, has-real, lookup, insert, [emit `promoted`], `COMMIT`) + `me` read | yes except the emit | B1 | `link_identity_tx` reads then inserts (store.rs:865); the trailing `me_view` read could be returned by the function |
| `delete_account` | lib.rs:1398-1490 | 9 (`BEGIN`, lock, consume ticket, handle, reserve, receipt, delete, emit `player.deleted`, `COMMIT`); replay 5 | yes except the emit | B1 | `handle_of_tx` could be returned by the delete |
| `/token` `authorization_code` | web/token.rs:560 → `mint_code_tx` :684 | 12 + key read: client read, auto-committed redeem, then `BEGIN`, family lock, revoked?, `client_allows`, player KEY SHARE, kept?, session mint (3), `COMMIT`. Replayed code: client read, redeem, lookup, `BEGIN`, revoke (2), `COMMIT` | yes, with PKCE hashed before the call | B2 | `client_allows_tx` re-reads the client just authenticated (it also takes the KEY SHARE lock); four separate checks before the mint |
| `/token` device grant | web/token.rs:588; device_codes.rs:322-400 | pending 4 (client, classify, slow-down update, stamp); approved 15 (+ redeem, + 10 mint); lost race repeats the check (:286) | yes | B2 | classify, slow-down, stamp and redeem are 4 auto-committed statements, and the redeem and mint run in two transactions |
| `/token` `client_credentials` and wire `mint_service_token` | web/token.rs:404-530 | client read, authz call (other service), then 4 (`BEGIN`, `client_allows`, audience check, `COMMIT`) | DB part yes | B3, B2 | `client_allows_tx` repeats the authenticated client read |
| `/token` token exchange | web/token.rs:299-358 | client read, subject check, authz call, then 5 | DB part yes | B3, B2 | same |
| `/revoke` | web/revoke.rs:60-102 | 8 (client, refresh lookup, `BEGIN`, player lock, `family_client`, family delete, revocation insert, `COMMIT`) | yes | none | – |
| `/authorize` | web/authorize.rs:186-235 | 3 (client, `prune_oidc_codes`, code insert) | yes | – | **the prune of expired codes runs on every request (:214)** |
| `/device_authorization` | web/device.rs:84-107 | 3 (client, `prune_device_codes`, insert) | yes | – | **prune on every request (:97)** |
| device approval page | web/device.rs:242-252, web/mod.rs:202 | 4 lookups (session, pending code, client, player) | yes, one join | – | 4 separate reads |
| hosted session pages | web/mod.rs:202, 367 | 2 (session, player summary) | yes | – | could be a join |
| OAuth `new_state` | oauth_flow.rs:144-169 | 2 (prune, insert) | yes | – | **prune on every request** |
| browser sign-in callback | oauth_flow.rs:415-460 | 2 transactions: 4 or 9, then 3–4 | yes except the emit | B1 | two transactions where one would do |
| hosted password login | lib.rs:749-788 | 1 read + argon2 + 4–5 | yes | – | – |
| `reset_password` (admin) | lib.rs:928 | argon2, then 10 (`BEGIN`, `kill_player_families_tx` = 7 statements, set hash, `COMMIT`) | yes | – | – |
| admin `revoke_session`/`revoke_all` | admin.rs:1192, 1232 | 6 / 3 + inner statements | yes | – | – |
| `delete_client` | lib.rs:1516, clients.rs:397 | 7 (`BEGIN`, 4 statements, emit, `COMMIT`) | yes except the emit | B1 | – |
| admin `rotate_signing_key` | signing_keys.rs:385 | 5 (`BEGIN`, `LOCK TABLE`, update, insert, `COMMIT`) | yes | key generation and sealing happen before the transaction | – |
| `TokenVerifier::verify_access_token` (lore over gRPC) | lib.rs:1580-1610, jwt.rs:417 | 2 (revocation snapshot, player or client summary) | yes | – | **rebuilds the whole revocation snapshot on every call, with no cache (JWKS keys are cached 60 s)** |
| already 1 | `me`, `begin_delete`, `players_by_id`, `find_by_handle`, `find_client`, `token_state` (plus the cached JWKS read), approve/deny device | 1 | – | – | – |

**leaderboard**: `top_scores` (`lib.rs:~45`) is 1.

## Event handlers (on the event plane's transaction)
| module | handler | statements | one function? | blocker / redundant |
|---|---|---|---|---|
| storage | `player.deleted` tombstone (lib.rs:125) | 1 | already | – |
| wallet | starter grant on registered/promoted (lib.rs:274, 293 → projection.rs:60) | 1 currency check + `apply_on` 6–7 | yes except the emit | B1. The currency check is repeated on the debit path. |
| wallet | `player.deleted` tombstone (lib.rs:322) | 1 | already | – |
| inventory | `character.created` starter (projection.rs:~95) | 4 (lock, wiped?, item exists, grant) | yes | none |
| inventory | `character.created` owner record (:162) | 2 (lock, insert) | yes | – |
| inventory | `character.deleted` wipe (:186) | 4 | yes | – |
| inventory | `player.deleted` tombstone | 1 | already | – |
| characters | `player.deleted` tombstone (lib.rs:236) | 1 | already | – |
| leaderboard | `match.finished` (lib.rs `record_win`) | 1 | already | – |

## Scheduled sweeps (on the event plane's transaction, triggered by `scheduler.fired`)
| module | sweep | statements | one function? | blocker |
|---|---|---|---|---|
| storage | player purge (projection.rs:62) | 1 + 3 per player, up to 64 per fire | yes | B4 |
| wallet | player purge (projection.rs:183) | 1 + 4 per player | yes | B4 |
| inventory | player purge (projection.rs:278) | 1 + 3 per player | yes | B4 |
| inventory | operator-grants prune (projection.rs:377) | 1 per batch of 256 | yes, already one statement per batch | B4 |
| characters | player purge (projection.rs:60) | 1 + per player: lock, delete, one emit per character, stamp | partly | B1 |
| accounts | prune (lib.rs:1880-1912) | 7 (token rows 3, tickets, browser sessions, revocations, retire keys) | yes | none. The OIDC-code and device-code prunes run on the request path instead (see above). |

## Risks against the hard constraints
- **Contract, B1:** writing event payloads with `jsonb_build_object` in a module function puts a second definition of each `*events` contract shape in SQL. A Rust-side change would then stop matching silently. Calling `asyncevents.emit_event` from module SQL also ties the module to core's private schema.
- **Both topologies:** in the split, every op that calls another service (wallet admin and Directory, inventory and Ownership, accounts and authz) still makes that call outside Postgres. Only the database part folds.
- **Schema:** functions added with `CREATE OR REPLACE` in each module's `SCHEMA_DDL` are additive. Changing a function's signature needs `DROP FUNCTION` first, which fits the "drop and boot fresh" rule.

## Open
1. Should module SQL emit durable events directly? (B1, your decision.) If not, ops that emit stay at about 4 trips.
2. Should JWT signing move after the function returns? It runs inside the transaction today.
3. Should inventory `list_character` use the local `inventory.character_owners` projection instead of calling characters? That projection can lag behind a newly created character.
4. Should the inline prunes move to the scheduled prune? That is a behaviour change.
5. Should `verify_access_token` cache the revocation snapshot? That changes how fresh revocations are.

## Not checked
- What pgpipe and sqlx do per statement (prepare and describe trips, statement cache); this can add trips to every count above.
- The event plane's own claim, checkpoint and commit statements around each handler.
- Inside some accounts functions: `insert_revocation_tx`, `delete_player_tx` (counted as 1), `insert_oidc_code`, `redeem_oidc_code`, `revoke_player_families_tx`, the inner body of `mint_service`/`mint_resource`, `verify_subject`, `take_state`.
- Boot-time seeding (apikeys, wallet, accounts) and the startup refusal checks, `lib.rs:407-492`.
- Admin read pages other than those listed, and the bodies of the accounts admin panels (`admin.rs`, 1720 lines).
- Characters `owner_of` (hypothesis only); `.agents/shared/gamebackend.md` (rules not re-read this session; the constraints above come from `AGENTS.md`).
- The grep that listed statements is a lower bound; ops are drawn from the files listed above.

## Report B — remaining modules

I counted the database round trips of every op in the 13 modules, separating request paths, event deliveries and sweeps. Few multi-trip ops are blocked from becoming one function call by the database itself. Every op that emits an event can already do so from SQL. What blocks the rest is a call to another service or to a remote server: either between database steps (friends accept/decline/remove, groups invite, party invite, lore register/unregister/reconcile, review merge-checks, mail drain), or before the transaction on request paths (match, review). The worst ops today are review writes (8 to 14 trips), friends `request` (9 to 12), party `promote` (11) and groups `join`/`invite` (9).

## Answer

- **Event emits are not a blocker.** `bus.emit_tx` is exactly one statement, `SELECT asyncevents.emit_event(...)` (`G:/Projects/swarog/core/asyncevents/src/store.rs:478`, reached from `transport.rs:105`). It is a SQL function, and config's trigger already calls the plane's append function from SQL. So a module function can emit its own event. This also settles every scout's "emit_tx assumed 1" caveat.
- **There are two precedents, not one.** Besides storage, party already has five plpgsql functions (`G:/Projects/swarog/modules/party/src/lib.rs:70,96,109,121,145`).
- **No-blocker multi-trip ops:** every event-delivery handler in scope, most sweeps and admin reads, and most request writes in authz, groups, mail, notifications and party.
- **The remaining blockers:**
  - Calls to another service mid-op: accounts `Directory`, authz stubs, lore `Revisions`, the loreserver gRPC, SMTP.
  - Rust logic that needs rows mid-op: config value-type validation, authz resource-server matching.
  - Deliberate designs: the scheduler's session lock on a dedicated connection, `SET LOCAL statement_timeout`.
- **Event deliveries carry a fixed cost from the event plane in core.** Each delivery runs 6 statements of its own plus the handler's: BEGIN, subscription row lock, next-event select, SAVEPOINT, cursor UPDATE, COMMIT (`G:/Projects/swarog/core/asyncevents/src/worker.rs:281-356`). Handler counts below exclude it.

## Per module

Counting rule: every statement, BEGIN, COMMIT and ROLLBACK is one trip. "DB part" means the transaction after an outside call that runs first. Anchors are relative to `G:/Projects/swarog/modules/&lt;module&gt;/src/`.

**party** (11 request ops, 1 delivery handler, 1 sweep)

| op | anchor | trips now | one fn? | blocker | redundant |
|---|---|---|---|---|---|
| create | service.rs:370 | 2 | yes | none | the `respond` `player_view` re-reads what `party.create` just wrote; return the view from the fn |
| accept | service.rs:494 | 3 | yes | none | `pending_invite_party` only feeds the lock key, and `party.accept` re-checks it; then `player_view` |
| invite | service.rs:402 | 8 | DB part | `resolve_target` (Directory) at service.rs:175 sits between `led_party` and the tx | `led_party` is repeated inside the tx; `is_member` + `renew` + upsert could merge |
| decline | service.rs:535 | 2 | yes | none | the renew is its own trip |
| leave | service.rs:548 | 2-3 | yes | none | `party_of` outside the lock; the trailing `party_view` |
| kick | service.rs:580 | 9 | yes | none | `begin_locked` reads `party_of` twice (service.rs:150); separate `led_party`, `renew`, `player_view` |
| promote | service.rs:611 | 11 | yes | none | `next_revision_tx` (store.rs:308) is a separate nextval; `is_member` could sit in the UPDATE |
| set_ready | service.rs:646 | 9 | yes | none | same nextval and `begin_locked` overhead |
| `player.deleted` handler | lib.rs:325 → service.rs:285 | 5-7 | yes | none | two invite/revision DELETEs could be one CTE |
| lease sweep pass | sweep.rs:113 | 4+4, plus `sweep_party` per party | per party | per-party commit, then a push | `SET LOCAL` costs a trip (see Risks) |
| `sweep_party` | service.rs:330 | 5-7 | yes | Directory call comes after the commit | trailing `party_view_tx` |

Already one trip: get, heartbeat, invites.

**friends**

| op | anchor | trips now | one fn? | blocker | redundant |
|---|---|---|---|---|---|
| request | service.rs:517 | 9 normally, 12 on race retry, 6-8 on refusals | DB part | 3 Directory calls, all before BEGIN | 2 advisory-lock statements (store.rs:112/114) and 2 purged reads could each be 1; cap count runs after the insert; accept-crossing miss + `find_pair` could merge |
| accept / decline / remove | service.rs:564 / 604 / 643 | 5 | no | `view_edge` → Directory `parties` → tx; the event needs handles inside the tx | `view_edge` exists only to learn `other_id` |
| operator_remove (admin) | service.rs:287, admin.rs:90 | 4-5 | no | Directory call | DELETE then ROLLBACK when the row is pending; add `AND state='accepted'` |
| purge sweep | projection.rs:57 | 1 + 3P + E (P players, E edges) | yes | none | per-player and per-edge N+1 |
| admin panel | admin.rs:47 | 2 | yes | none | counts + page could be one CTE |

Already one trip: list, pending (plus a Directory call), the `player.deleted` handler, admin count, admin purges.

**groups**

| op | anchor | trips now | one fn? | blocker | redundant |
|---|---|---|---|---|---|
| create | service.rs:560 | 8 | yes | none | purged pre-check could move into the INSERT; 2 emits |
| join | service.rs:646 | 6-9 | DB part | `my_handle` (Directory) before BEGIN, echoed in the reply only | 2 locks; purged, policy and counts are 3 separate reads |
| leave | service.rs:664 | 7, or 9+k on dissolve | yes | none | `membership_tx` read duplicates the DELETE's RETURNING; one emit per swept row (service.rs:745) |
| invite | service.rs:762 | 9 | no | `find_by_handle` (service.rs:785) sits mid-op | `visible_role` runs twice (pool, then in the tx) |
| respond | service.rs:799 | 6 | yes | none | `membership_tx` pre-read; the UPDATE/DELETE guards on state itself |
| decide | service.rs:891 | 7 | yes | none | actor role and subject reads could join |
| members / pending | service.rs:624 / 635 | 2 | no | `hydrate` (Directory) | role check + page could be one query |
| admin promote | admin.rs:123 | 7 | DB part | Directory call is after the commit | `group_name` + `membership` reads |
| prune handler | projection.rs:113 | 1 per batch + N emits | yes | wall-clock budget | per-row emit is an N+1 |
| purge sweep | projection.rs:274 | about 1 + 3P + 6G | partly | per-group SAVEPOINT error isolation (projection.rs:381) | per player, per group and per row loops |
| admin groups panel | admin.rs:48 | 2 | yes | none | count could be a window total |

Already one trip: `list_mine`, `role_of`, the `player.deleted` handler, admin count, purges and header.

**mail** (no player ops)

`bounded_tx` (worker.rs:311) costs BEGIN plus `SET LOCAL` = 2 trips (confirmed), so every pool op is at least 4 trips.

| op | anchor | trips now | one fn? | blocker | redundant |
|---|---|---|---|---|---|
| enqueue_from_admin | service.rs:258 | 4-5 | yes | none | the `existing_tx` re-read (store.rs:211) could fold into the upsert |
| cancel_pending, cancel_parked, requeue_parked, retry_now, park | service.rs:214 / 244 / 181 / 228 / 236 | 4 each | yes | none | BEGIN, SET LOCAL and COMMIT around a single statement |
| requeue_all_parked | service.rs:201 | 5 | yes | none | dead code (`#[expect(dead_code)]`) |
| `send_requested` handler | projection.rs:88 | 1-2 | yes | none | conflict re-read |
| prune handler | projection.rs:148 | 1 per batch | yes | none | none |
| drain_pass | worker.rs:364 | 8K + 8 | per half | SMTP send (worker.rs:341) between claim and finish | final empty claim + gauges are 8 trips per pass |
| admin outbox_stats / outbox_page / outbox_summary | service.rs:131 / 145 / 166 | 4 / 5 / 4 | yes | none | a read-only SELECT inside an explicit tx |

**notifications**

| op | anchor | trips now | one fn? | blocker | redundant |
|---|---|---|---|---|---|
| send_operator_mail (admin send) | service.rs:383 | 5, 6 on duplicate, 4 on purged player | yes (return an "appended" flag for the nudge) | none | purged read → `WHERE NOT EXISTS`; `matches_tx` (store.rs:304) could fold in |
| 4 content handlers via `deliver_on` | projection.rs:189 / 215 / 239 / 265 → service.rs:329 | 3 | yes | none | purged read |
| prune handler | projection.rs:320 | 1 per batch | yes | none | none |
| purge sweep | projection.rs:401 | 1 + 3P (up to 193) | yes | none | per-player N+1 |
| admin inbox | admin.rs:96 | 2 | yes | none | stats + page scan the same rows |

Already one trip: list, mark_read, delete, the `player.deleted` handler, admin count, admin purges.

**match**

| op | anchor | trips now | one fn? | blocker | redundant |
|---|---|---|---|---|---|
| report | lib.rs:211 | 5, 1 on duplicate, 5 on race | DB part | 2 `read_mmr` rating calls (lib.rs:217-218) between the pre-check and the tx; their results are only logged | the pre-check SELECT (lib.rs:165) and the conflict SELECT (lib.rs:176) could be one upsert-returning call, but the pre-check is also what skips rating on a replay |

**rating**

| op | anchor | trips now | one fn? | blocker | redundant |
|---|---|---|---|---|---|
| `match.finished` handler | lib.rs:182 → 56 | 2 | yes | none | two upserts could be one multi-row statement (unchecked: whether winner == loser is possible) |

Already one trip: `mmr` (lib.rs:96).

**review** (every op asks authz `may_read` first)

Shared prologue costs: `readable` (service.rs:343) is a pool read plus authz. `begin_in` (service.rs:391) is BEGIN, repository lock, purged check and `lock_state FOR UPDATE`. `lock_players_tx` (store.rs:161, confirmed) is a keys query, then one advisory-lock statement per key in a loop, then a purged query.

| op | anchor | trips now | one fn? | blocker | redundant |
|---|---|---|---|---|---|
| create | service.rs:491 | 12+K | DB part | authz, Directory and 2 lore `branch_head` calls before BEGIN, after `registration_generation` | generation read twice (511, 529); per-key lock loop |
| ready | service.rs:578 | 9 | DB part | authz and Directory before the tx | `readable` duplicates `lock_state`; `reviewers_tx` could be a subselect |
| set_reviewers | service.rs:612 | 14+K | DB part | same | pre and post `reviewers_tx`; DELETE + upsert + touch |
| comment | service.rs:660 | 11-12 | DB part | same | `is_reply` pre-check |
| resolve | service.rs:724 | 8 | DB part | authz | `is_reply` pre-check the UPDATE could do |
| review | service.rs:736 | 11-12 | DB part | authz, Directory | prologue |
| viewed | service.rs:792 | 9-11 | DB part | authz | cap count (810) could be a conditional INSERT |
| close | service.rs:843 | 8 | DB part | authz, Directory | could be one `UPDATE ... WHERE state='open'` |
| reopen | service.rs:867 | 9 | DB part | same | same as close |
| get | service.rs:472 | 3 | no | authz between read 1 and the rest | reads 2 and 3 could merge |
| viewed_files | service.rs:822 | 2 | no | authz | none |
| `on_branch_pushed` handler | merge_checks.rs:48 → store.rs:658 | 4+M | yes | none | per-MR queue insert (store.rs:682) is an N+1 |
| `on_repository_changed` handler | purge.rs:50 | 2-3 | yes | none | none |
| purge sweep | purge.rs:86 | at least 4, + 4-6 per repo, + 7+R per player | yes | none | 3 nested loops |
| merge-check worker: recheck_source / check_one | merge_checks.rs:84 / 139 / 181 | up to 64 claims per pass; 10 / 8+M | no | lore calls mid-op | the `merge_request` read (140) is repeated by `lock_state` |

Already one trip: the `player.deleted` handler; `list` has one DB trip after authz.

**scheduler**

| op | anchor | trips now | one fn? | blocker | redundant |
|---|---|---|---|---|---|
| due_schedules | lib.rs:312 | 4 | needs a timeout decision | `SET LOCAL statement_timeout` | BEGIN/SET/COMMIT exist only for the timeout |
| fire (tick and admin Fire now) | lib.rs:451 / 490 / 532 | 8 rechecked, 7 forced, 2-6 on refusals, plus a connect | no | session `pg_try_advisory_lock` on a dedicated connection (deliberate abort safety) | recheck (lib.rs:537) could fold into the UPDATE; UPDATE + emit could be one fn inside the lock |
| tick | lib.rs:370 | 4 + N × fire | no | per-schedule loop | none |

Already one trip: admin schedules and fires panels.

**audit**

| op | anchor | trips now | one fn? | blocker | redundant |
|---|---|---|---|---|---|
| admin LOG panel | admin.rs:62 | 3 (store.rs:302 / 344 / 358) | yes | none | the count re-runs the page's derived rows |

Already one trip: the 28 record handlers (lib.rs:154), the prune handler (lib.rs:198), the ACTIVITY panel.

**authz**

| op | anchor | trips now | one fn? | blocker | redundant |
|---|---|---|---|---|---|
| grant / grant_creator | service.rs:464 | 9 | DB part | `require_principal` (accounts) before BEGIN | 2 locks; `kind_in` + `hold_role`; dropped and purged pre-checks |
| set / change_global_role | service.rs:604 | 7 | DB part | same | same |
| create_role | service.rs:499 | 4 | yes | none | none |
| update_role | service.rs:521 | 5 | yes | none | `role_tx` pre-read |
| delete_role | service.rs:560 | 7 | yes | none | first `kind_in` (564) is existence only; the second (575) is deliberate |
| clear_global_role, revoke, holders, holders_of_kind | service.rs:663 / 688 / 1018 / 1043 | 2 each | yes | none | `kind_now` existence pre-check |
| drop_resource | service.rs:962 | 7 | yes | none | the 2 statements in `drop_resource_tx` could be one CTE |
| set_creator_role | service.rs:705 | 5 | yes | none | `kind_in FOR UPDATE` |
| resources_for | service.rs:984 | 1-2 | yes | none | none |
| resource_access / audience_access | service.rs:1067 / 1090 | 2 | no | Rust template matching (`resource_servers.rs:20/32`) | the server list is re-read on every call |
| declare_kind / declare_resource_server (boot) | service.rs:858 / 908 | 1-8 / 7 | yes / no | none / Rust overlap check | none |
| purge sweep | projection.rs:59 | 2 + 4 per principal | yes | none | per-principal N+1 |
| admin roles / prepare | admin.rs | 3 | yes | none | `roles_of_kind` re-runs `kind_now` |

Already one trip: `actions`, `kinds`, both tombstone handlers.

**config**

| op | anchor | trips now | one fn? | blocker | redundant |
|---|---|---|---|---|---|
| `set_tx` | lib.rs:386 | 2 (caller's tx) | yes | none | the `set_config('config.writer','')` reset is its own trip |
| admin save | admin.rs:161 | 2, 3 on lost race | no as written | value-type validation in Rust (admin.rs:178/262) on the row read first | `selected` loads history rows that save never uses, and repeats the CAS check the UPDATE does |

Already one trip: `set`, `snapshot`, admin keys, selected and create.

**lore**

`record()` (event_log.rs:30) writes `lore.events` and emits, so each recorded event costs 2 statements.

| op | anchor | trips now | one fn? | blocker | redundant |
|---|---|---|---|---|---|
| register | service.rs:113 | 6 new, 2-8 otherwise | no | authz `grant_creator` (service.rs:249) between the insert and the mark | the conflicted-insert `registration` SELECT |
| unregister | service.rs:140 | 1 / 2 / 6 | no | authz calls before and after the delete | the branch-picking read |
| reconcile_within | reconcile.rs:90 | 5 + 3d | no | loreserver gRPC (reconcile.rs:107-112) inside the open tx | per-diff N+1 |
| sweep | streams.rs:246 | 1 + N reconciles | no | same gRPC | none |
| prune handler | prune.rs:83 | 1 per batch | yes | none | none |
| admin branch_count / branches / protection / protect | admin.rs:404 / 412 / 431 / 453 | 2 / 4 / 2 / 2 | yes (protect: no, gRPC follows) | none | the `detail` pre-read |

For reconcile, a function that takes the fetched remote state as input could do the diff and writes in one call after the gRPC reads. `list` has one DB trip but sits between authz calls. Already one trip: most admin reads and the leader lock statements.

## Overlap

- **Extend `asyncevents.emit_event`** (core/asyncevents/src/store.rs:179). It is the one append rule, already callable from SQL, so a module function should call it, not write a second emit.
- **Extend party's functions**: `party.create` and `party.accept` could return the view row, removing the extra `respond` read.
- **Reuse the purge-sweep shape.** Notifications, friends, groups, authz and review each loop players with a lock then delete then stamp. One function pattern per module fits; it must stay per-module because of constraint 1.

## Risks

- **Event payload shape.** Building the payload in SQL instead of serde can drift from `api/*events` (the event-contract constraint in `.agents/shared/gamebackend.md`). Safer: Rust encodes the payload and passes it as a jsonb parameter.
- **Error mapping.** Contract errors (NotFound, never Forbidden; Conflict codes) would come from function outcome codes. Storage's `out_outcome` answer (store.rs:211-294) is the precedent to copy.
- **`statement_timeout` cannot be set inside a function.** It is measured from the outer statement, so the "fold `SET LOCAL` into `set_config`" ideas from the module reports do not work. This affects mail `bounded_tx`, party `begin_bounded`, scheduler `due_schedules` and `fire`. It needs a connection or pool-level timeout or must stay as is; that is the owner's call.
- **Changing a function's signature.** `CREATE OR REPLACE` alone fails on a changed signature, so it needs DROP FUNCTION and a fresh boot (constraint: schema breaks are DROP + boot fresh, no bridge).
- **Both topologies.** The blockers are mostly remote stubs in the split (Directory, authz, Revisions), so any reorder around them must be checked there, not only in the monolith.

## Open (owner decisions)

1. Is pre-validating outside the transaction acceptable, so a stub call runs first? Cases: friends accept/decline/remove learn `other_id` through `view_edge`; party invite reads `led_party`; groups invite pre-checks `visible_role`. The alternative is passing the needed input from the request.
2. The scheduler's session lock on a dedicated connection is a documented design; folding it into a function needs the owner's call.
3. Match's pre-check deliberately skips the rating calls on a replay; folding it away reverses that.
4. Should a per-row emit become a multi-row emit (a new plane function in core)? This affects the groups prune, friends purge and review merge-checks.
5. Should a per-batch Rust loop with a time budget (prune handlers, purge sweeps) become one plpgsql loop with `clock_timestamp()`?
6. Should the per-delivery plane overhead (6 statements per event) be in this sweep? It is core, not in my scope.

## Not checked

- `Ddl::run` and every `migrate`, which are boot-only.
- The full SQL bodies in lore `admin_reads.rs`, the lore `streams.rs` hint path and the lore `lib.rs` init.
- Store helper bodies counted as one statement each from their `fetch_*` call without reading the SQL: groups `insert_group`, `page_*`, `admin_page`; authz `role_tx`, `upsert_grant_tx`, `resource_servers`.
- Whether sqlx's lazy rollback on drop sends a trip on early-return error paths.
- Constant values (`MEMBERSHIP_ATTEMPTS`, `SWEEP_BATCH`, `DRAIN_BATCH`), so those bounds are symbolic.
- Gateway and every module outside this scope.

How I got this: per-module counts come from parallel read-only module reports (grep and range reads, no LSP; the workspace index answered nothing). All counts are lower bounds from reading the code. I checked these myself: `emit_tx` as one statement, the plane delivery loop, party's five functions, review `lock_players_tx`, friends `lock_pair_tx` and mail `bounded_tx`.

## Report C — core

I couldn't trace a single in-scope core op today that is pure database work and still takes more than one round trip on a hot path. Event publish already costs one statement. One event delivery can't become one function call, because the module's handler runs in Rust in the middle of the transaction. It can drop from 6+N to 5+N round trips (N = the handler's own statements), or to 4+N if the savepoint goes. Most of what's left to fold is in core/admin (portal auth, login, logout, action submit) and in the eventctl verbs. Each of those can shrink to one call, or to two calls with a provider invoke or an argon2 check between them. bus, push, controlplane and invalidation issue no per-op statements; invalidation only holds a LISTEN connection. Two things limit folding inside modules: pgpipe connections can't publish events or run handlers, and module SQL may call only the two allowlisted plane functions.

All paths below are under `G:\Projects\swarog`. Round trips are counted from code reads and nothing was run. grep hit counts are lower bounds.

## Event plane: publish (the outbox)
| op | anchor | RT now | one function? | blocker | redundant |
|---|---|---|---|---|---|
| `emit_tx` → `enqueue_tx` → `store::append` | `core/bus/src/lib.rs:321`, `core/asyncevents/src/transport.rs:105`, `core/asyncevents/src/store.rs:467` | **1** (`SELECT asyncevents.emit_event(...)` inside the caller's transaction) | already one | — | `emit_event` calls `ensure_history_contract` on every event: an INSERT … ON CONFLICT plus a SELECT, server-side, not extra round trips (DDL around `store.rs:143-189`). The doc at `transport.rs:93-104` says there is deliberately no per-process seeding cache, so changing this is an owner decision. |

What this means for a module write that publishes: BEGIN + domain statements + 1 per emit + COMMIT. To fold all of it into one module SQL function:
- The function has to call `asyncevents.append_event` itself, which `modules/config/src/lib.rs:213` already does.
- The archcheck allowlist (`tools/archcheck/src/main.rs:148`) permits only `append_event(` and `ensure_history_contract(`. `emit_event` is not on it.
- `enqueue_tx` only accepts a sqlx `PgConnection` (`transport.rs:114`). A `pgpipe` transaction (`core/pgpipe/src/lib.rs:28`, a deadpool/tokio-postgres connection) cannot go through `emit_tx` at all.

## Event plane: delivery (TxHandler)
Worker path: `core/asyncevents/src/worker.rs:280` `deliver_one_on`, on a persistent connection per worker; `WORKERS = 2` (`lib.rs:56`).

| step / arm | RT |
|---|---|
| Probe per pass (`DUE_SUBS_SQL`, `worker.rs:262`). Every NOTIFY wakes both workers, so both probe. | 1 |
| **Delivered**: BEGIN `:281`, sub `FOR UPDATE SKIP LOCKED` `:286`, `NEXT_EVENT_SQL` `:313`, SAVEPOINT `:331`, handler N, cursor UPDATE `:343`, COMMIT `:356` | **6 + N** |
| Skipped (row locked by another worker): BEGIN, sub, ROLLBACK | 3 |
| Empty: BEGIN, sub, event, COMMIT. This happens once at the end of every drained subscription (the loop at `:600` retries until Empty). | 4 |
| Faulted: 4 + N + ROLLBACK TO `:362` + `record_failure` `:461` + COMMIT | 7 + N |
| Poisoned (timeout): two new connections, `pg_terminate_backend`, 2 SETs, `record_failure` (`:390-428`) | +4 RT, +2 connects |
| Worker (re)connect: SET `:179` + pid/backend_start `:540` | 2 |

- **Can it be one function?** No. The handler is Rust code between claim and ack, and SAVEPOINT/COMMIT can't run inside a plpgsql function.
- **Reachable floor:**
  - BEGIN, then a `claim_next(sub, topic, version)` function (sub lock + next event in 1), SAVEPOINT, N, ack UPDATE, COMMIT = **5 + N**.
  - Dropping the SAVEPOINT (on error: roll back everything, then run `record_failure` as its own autocommit statement) gives **4 + N**. The CAS guard on `record_failure` already covers the lock being released first; the timeout arm relies on it (doc at `worker.rs:436-449`). This changes failure semantics, so it is an owner decision.
  - If `claim_next` also returned a "more events" flag, the trailing 4-RT Empty attempt per drained sub would go away.
- **Redundant:**
  - Each consecutive delivery on the same sub re-reads the sub row and cursor that the previous ack just wrote. The re-read under the lock is needed for correctness, but it could live inside `claim_next`.
  - The probe is a hint and the re-check under lock is required, so that one is not redundant.
- **N is module-owned.** `Delivery.tx` is a sqlx `PgConnection` (`core/bus/src/lib.rs:475`), so a handler that is a single module function call makes N = 1. pgpipe can't be used inside a handler.

## Event plane: operator verbs (eventctl / admin events page) and background loops
| op | anchor | RT now | one function? | redundant |
|---|---|---|---|---|
| retry / pause / resume / resume_retry | `core/asyncevents/src/admin.rs:224` | 3 (snapshot, UPDATE, snapshot); refusal path 3 | yes (UPDATE … RETURNING old/new) | before/after snapshots |
| retire | `admin.rs:283` | 3 | yes | same |
| skip | `admin.rs:314` | 7 (snapshot, BEGIN, FOR UPDATE, next event, UPDATE, COMMIT, snapshot); refusal paths 5 | yes (the `expected` compare can be done in SQL) | the "cosmetic" pool-side snapshots |
| poison_event | `admin.rs:449` | 2 | yes (LATERAL join) | — |
| bump_generation | `admin.rs:422` + `store.rs:537` | 6–7 | yes; offline op, low value | the pre-read of the generation |
| catalog reconcile (boot) | `core/asyncevents/src/catalog.rs:31` | 5 per sub, on a separate connection for the history seed | yes | — |
| retention sweep | `core/asyncevents/src/retention.rs:214` | 1 + ≥1 DELETE per (topic, version) + 1 gauge | only as a PROCEDURE: each batch commits on its own and per-topic errors are isolated | — |
| plane_metrics refresh, every 10 s | `core/asyncevents/src/plane_metrics.rs:143,179` | 2 | yes | — |

Already at one round trip: `info`, `states`, `snapshot`, the probe, `terminate_claim` (`lib.rs:72`), the wake-up LISTEN (`wakeup.rs:37`).

## core/admin: per-request
| op | anchor | RT now | one function? | blocker | redundant |
|---|---|---|---|---|---|
| `authorize` (every portal GET/POST) | `core/admin/src/routes.rs:64`: `gate` `lib.rs:590` + `roles::resolve` `engine/roles.rs:23` | 2 | yes (session JOIN users) | — | the separate role lookup |
| login success | `lib.rs:662` | 10: BEGIN, 2 advisory locks, locked check, pass_hash, DELETE attempts, DELETE expired sessions, INSERT session, emit, COMMIT. Every 256th login +1 cleanup (`lib.rs:645`). | 2 functions + BEGIN/COMMIT = 4 | argon2 check in Rust mid-transaction, needs `pass_hash` back; emits would move to SQL `append_event` | 2 lock statements could be 1; deleting expired sessions on every login is a sweep on the request path |
| login failure | same | locked user: 6; failure: 8–12 (per-subject upsert, maybe UPDATE, maybe emit) | same | same | — |
| logout | `lib.rs:992` | 5 (gate, BEGIN, DELETE, emit, COMMIT) | gate + 1 function = 2 | CSRF constant-time compare is in Rust | — |
| action submit, form | `routes.rs:1085` … `1138`, `1300` | about 9: auth 2, claim 1 (+ lookup/retry 2 on a miss), invoke, `emit_action` 3 (`lib.rs:636`), settle 1, `stash_flash` 2 (`engine/actions.rs:700`) | pre-function + invoke + post-function = 2 | `cp.*` provider invoke between claim and settle, which may run in another process | BEGIN/COMMIT around the single emit (one autocommit statement would do); reveal prune before every stash |
| action submit, click | `routes.rs:1168` | about 11 (adds prune + upsert before the claim, `engine/forms.rs:155`) | 2 | same | forms prune on every click/mint |
| form mint | `engine/forms.rs:82` | 2 (prune + INSERT) | 1 | — | the prune |

Already at one round trip: `take_flash`, `cleanup_login_attempts`, `prune_expired_reveals`, readyz `SELECT 1` (`core/app/src/lib.rs:1715`).

## Other core crates in scope
- **pgpipe** (`core/pgpipe/src/lib.rs:254-290`): each call is 1 round trip. The first use of a given SQL per shared client adds one prepare round trip (`:305`). `transaction()` only hands out a connection, with no begin/commit helper.
- **lifecycle**: `App::migrate` (`core/lifecycle/src/app.rs:131`) is boot-only.
- **bus, push, controlplane, opsapi, registry, remote**: grep found no SQL in any of them.
- **invalidation**: LISTEN only (`core/invalidation/src/lib.rs:442`); refresh callbacks belong to the modules.

## Risks against the hard constraints
- **Constraint 1 (archcheck allowlist):** folding emits into module functions works only through `append_event` or `ensure_history_contract`. Calling `emit_event` breaks archcheck. config's precedent skips `ensure_history_contract`, so the topic's retention row then depends on a subscriber's reconcile. Topics with no row are never garbage-collected (`retention.rs:212`).
- **Constraints 6 and 9:** building a payload in SQL bypasses the typed `emit_tx` and the payload-shape guard that the public-api snapshot gives at the Rust type level.
- **Never monolith-only:** the admin submit's invoke can't go inside SQL because the provider may be remote. Delivery runs the same code in both topologies, but I read the crate code only and did not trace the `cmd/*` wiring.
- **Engine:** moving ops to pgpipe cuts them off from `emit_tx` and from delivery handlers (`transport.rs:114`).

## Open: owner decisions
- Whether to drop the delivery SAVEPOINT.
- Whether to allow `emit_event` in archcheck, or always pair `append_event` with `ensure_history_contract`.
- Whether to keep the per-event `ensure_history_contract`.
- Whether the login transaction should stay open across the argon2 check.

## Not checked
- The admin login reaper and manifest refresh loops (`core/admin/src/lib.rs:275,307`).
- `core/admin/src/events_provider.rs` beyond its import of the eventctl verbs.
- Page-render provider calls.
- `core/app` beyond readyz.
- Line numbers inside the `store.rs` DDL are approximate.
- Module TxHandler statement counts (N) and module outbox call sites.
- Split wiring in `cmd/*-svc`.

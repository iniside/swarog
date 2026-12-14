# Lore portal: Swarog schema-wave breakdown

Date: 2026-12-14

Source inventory: [2026-12-12-0000-lore-portal-mockup-inventory.md](2026-12-12-0000-lore-portal-mockup-inventory.md) and open `Portal mockup fidelity` items in `docs/todo/{lorehub,review,notifications,accounts,authz}.md`.

Buckets A (visual) and B (portal-only) are closed. This note groups the remaining **Bucket C (Swarog backend)** work by whether it modifies existing Postgres tables (requiring `DROP` + boot fresh), adds new tables, or requires no schema change.

## 1. Changes to existing tables (DROP + boot fresh)

### A. `review` (`modules/review/src/lib.rs`) — Done (2026-12-14)
- `review.merge_requests`: add `merge_revision` column so History and Revision can link a merge commit to its MR (`!38`, `merge of !38 into main`).
- `review.reviewers`: store the verdict comment (or link to it) so the merge box can quote the reviewer's comment on *Changes requested*.
- `review.comments`: add `resolved_by_id` / `resolved_by_handle` for *Resolved by `<handle>`*.

### B. `accounts` (`modules/accounts/src/lib.rs`) — Done (2026-12-14)
- `accounts.users`: editable free display name (`profile_name`) + display preference (`show_profile_name`) beside the permanent `Name#1234` handle, exposed via `accounts.updateProfile`, `MeView`, `UserSummary`, and `lorehubapi::UserProfile`.
- `accounts.token_families` & `accounts.oidc_codes`: session/device metadata (`grant_kind`, `user_agent`, `ip`, `last_used_at`; `requested_ip`, `user_agent`; `IdClaims.sid`) for the Profile *Signed-in devices and CLI sessions* panel and `accounts.listSessions` / `accounts.revokeSession`.

### C. `notifications` (`modules/notifications/src/lib.rs`)
- `notifications.messages`: fields for `merged` row details (*into `<branch>`*, *as `rev:...`*).
- Optional cleanup in the same DROP: drop `DEFAULT now()` from `notifications.messages.created_at` (`docs/todo/notifications.md`).

### D. `lorehub` (`modules/lorehub/src/lib.rs`)
- No existing `lorehub` table needs alteration for the portal (`lorehub.locks` already has `path`, `owner`, `locked_at`; `lorehub.repositories` already has `description`, `default_branch`).
- Optional non-portal cleanup if `lorehub` is ever dropped: `actor_kind` on `lorehub.events` (`docs/todo/lorehub.md`).

## 2. New tables (additive DDL)

- **`review`** — **Done (2026-12-14)**:
  - MR timeline events table (pushes, reviewer changes, verdicts, close/reopen).
  - Revision comments table (line and file comments on a revision outside an MR; `@mention` notifications deferred to Wave C).
  - *(Deferred)*: MR unsubscriptions.
- **`accounts`** — **Done (2026-12-14)**:
  - Personal Access Tokens (`accounts.personal_access_tokens` + `createPat` / `listPats` / `revokePat` + OIDC PAT token-exchange narrowing the owning user's `authz` grants, with zero `authz` schema changes).
- **`lorehub` / `notifications`**:
  - Pinned repositories per user (sidebar sub-items + Home *Pinned repositories*).
  - Ask-to-release lock requests (so `notifications` can pair `lorehub.lock_changed` with the requester).

## 3. Bucket C items requiring NO schema change (later wave)

- `review`: `review.create` requires `write`, `reviewers` on `review.list` rows, `label` / `target_branch` / text filters on `review.list`, filtered per-repo open counts, `@` mentions in MR descriptions (`create`/`edit`).
- `lorehub` (+ `review`): `Denied` state + reader-callable maintainers/lead lookup, `lorehub.locks` path/owner filters + All/Mine/Stale counts + `STALE_LOCK_DAYS`, `lorehub.list` caller `Access` + `my_locks`, *Recent activity* over `lorehub.events`, *Contained in* over `Revisions::merged_heads`, public author names for anonymous visitors, repository description edit.
- `notifications`: expose retention days on `Page`.
- `accounts`: Device approval templates/User-Agent parsing, self-registration switch, Add member prefix suggestions.
- Portal Merge (v0.15.0 worker) and Initial file on repository create.

## Planned rollout order

1. **A. `review`** — **Done (2026-12-14)** ([2026-12-14-1700-review-schema-wave-plan.md](../plans/2026-12-14-1700-review-schema-wave-plan.md)): existing table changes + additive `review` tables + portal wiring. Live `splitproof` execution is held per owner instruction until Waves A–D finish (`conformance`, `contract-golden`, `public-api`, and unit/portal tests pass; `@mention` notifications for revision comments remain for Wave C).
2. **B. `accounts`** — **Done (2026-12-14)** ([2026-12-14-1930-accounts-schema-wave-plan.md](../plans/2026-12-14-1930-accounts-schema-wave-plan.md)): `users` display name (`profile_name` / `show_profile_name`) + `token_families` device/session metadata + own-sessions ops (`listSessions` / `revokeSession`) + `personal_access_tokens` & OIDC PAT exchange + portal `/profile` and 2-line sidebar foot. Live `splitproof` execution remains held per owner instruction until Waves A–D finish (`tools/splitproof/src/accounts_profile_checks.rs` code landed in `539ef75d`; non-schema `accounts` device-approval template polish, User-Agent OS parsing, and Profile `Groups` row remain open).
3. **C. `notifications` + `lorehub` new tables** — `messages` merged details, ask-to-release, pins.

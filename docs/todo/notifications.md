# Notifications

Last updated: 2026-12-12

## In progress

_None._

## Open

- [ ] **`match.finished` produces no inbox row**
  NOTIFICATIONS-01. modules/notifications/src has no match.finished reference (Grep,
  lower bound); winner and loser are opaque contestant strings. Same root as
  ACCOUNT-DELETION-02. Source: docs/roadmap/feature-tracker.md:244 @ fd797b3a (2026-08-31); see
  docs/plans/2026-08-31-0032-notifications-inbox-3a-plan.md:558.
- [ ] **Shared pagination grammar**
  NOTIFICATIONS-02. The cursor lives in this module's request body
  (api/notifications/api/src/lib.rs). The authority fix is query args plus `Page<T>`
  in opsapi. Source: docs/plans/2026-08-31-0032-notifications-inbox-3a-plan.md:555
  (2026-08-31).
- [ ] **Command topic for inbox rows**
  NOTIFICATIONS-04. Every module wanting an inbox row edits notifications; mail
  closed this for itself with `mail.send_requested`. Source:
  docs/plans/2026-09-05-1921-friends-module-plan.md:591 (2026-09-05).

### Known limits (review-notifications step 11b)

- [ ] **`created_at DEFAULT now()` invites the old ordering bug back**
  `Store::insert_tx` stamps `created_at` in commit order under the user lock, but
  `MESSAGE_COLUMNS` (modules/notifications/src/lib.rs) keeps `DEFAULT now()` for test
  fixtures. A new insert path that leaves `created_at` out would get the transaction-start
  stamp, and `mark_all_read` and keyset paging would again miss rows committed late.
  Removing the default is a DROP SCHEMA rollout and needs every fixture insert to supply
  `created_at`.
- [ ] **An empty filtered page cannot mark all read**
  `Page.newest` is empty when the filtered page has no rows, so a screen has no `up_to`
  and `mark_all_read` answers 400, while `Page.unread` counts the whole inbox and can be
  above 0. The screen must hide "mark all read" then; the contract doc says so.

### Known limits (admin-control-plane-redesign step 20)

- [ ] **A message over 4096 bytes fails as a toast, not a field error**
  The control-plane input cap runs before the form checks, so an over-long message on the
  Send notification form answers a generic Invalid toast instead of an error on the
  message field.
- [ ] **Required fields are checked trimmed but stored untrimmed**
  The Send notification form refuses a blank title or message after trimming, but stores
  the values as typed, with their leading and trailing spaces.

### Portal mockup fidelity

- [ ] **Notifications page details** [B, C: notifications for the subtitle and merged row detail, D for lock ids]
  Lore's `Lock` has no id (resource, owner, `locked_at` only).
  Subtitle, Repository/Reason chips, day groups, icon per kind, Start review, merged row detail: mockup
  `UILayout/portal/notifications.html:97,108-121`; portal `portal/src/templates/notifications.html:31,51,57`.
  [Notifications](../design/2026-12-12-0000-lore-portal-mockup-inventory.md#notifications).
- [ ] **Bell popover** [B]
  The mockup's topbar bell is a button that opens a menu (`notifications.html:127-140`, `index.html:57`); the
  portal's bell is a link (`portal/src/templates/shell.html:56`). [Shell frame](../design/2026-12-12-0000-lore-portal-mockup-inventory.md#shell-frame).

### Deferred

- [ ] **Per-reason notification preferences**
  The portal mockup `UILayout/portal/notifications.html` has a "Notify me about" list per reason and an email note;
  the module has no preference store and writes a row for every recipient of each `review.*` event. Owner,
  2026-12-10: left out of the portal review screens (Lore roadmap Step 13), to be added later.

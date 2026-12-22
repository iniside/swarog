---
paths:
  - "modules/notifications/**"
  - "api/notifications/**"
  - "cmd/notifications-svc/**"
---

# notifications

- **notifications** — the first module whose job is to *consume* other modules'
  durable events. Content subscriptions are `AfterRegistration` (`Genesis` would
  replay retained history into every existing inbox): `wallet.changed` (only
  `delta > 0`) and `user.promoted` (welcome row), `friend.requested/accepted`, the seven `review.*` topics
  (`notifications.review-<topic>.v1`), `lorehub.watch_notified` (`notifications.lorehub-watch-notified.v1`), plus a prune reacting to
  `scheduler.fired{notifications-prune}`. A review event writes one row per recipient review named in the
  payload (actor never; sorted ids; dedup key `{event_id}:{user_id}`; kinds `review.requested/mentioned/commented/
  approved/changes_requested/merged/closed/reopened`; a user in several roles gets the first kind of the table in
  `modules/notifications/src/review.rs`). One review is one row per recipient: `review.commented` with a `review_id`
  writes none, and `review.reviewed` adds the `reviewer_ids` it names and gives the author of a `comment` verdict
  `review.commented`. Rows carry `actor_handle`, `repository`, `subject` (the merge request id),
  `number` (its `!number`, `0` on a row of another kind), `file` and `line`; `profile-lorehub` hosts the module. `lorehub.watch_notified` (`modules/notifications/src/watch.rs`) writes one row per recipient it names, dedup key
  `{kind}:{notice_id}:{user_id}` and never the event id, since lorehub may repeat a notice in another event: `repository.pushed` (title the branch name,
  subject the new head) or `repository.merge_request_opened` (title, id and `number` of the merge request); `actor_handle` is empty when unknown. `list` filters by `unread_only`, `repository` and `kind` and
  returns the unread count; `mark_all_read` stamps only unread rows at or older than the page's `newest` that
  match the list's `repository` and `kind` filters. List cursor is opaque keyset in the request BODY (the `#[http]` grammar has no query-parameter source); `DELETE` is not
  `#[retry_safe]` (a replay is 404). Another user's row is `NotFound`, never
  `Forbidden` — a 403 is an enumeration oracle. Operator mail's idempotency key
  shares the `source_event_id` column with event dedup, disjoint by an
  `admin-send-mail-` prefix; a resubmit with an edited body is 409.
  `NOTIFICATIONS_RETENTION_DAYS` unset takes the default, present-but-unusable FAILS
  STARTUP. Known gap: `match.finished` produces no inbox row — its `winner`/`loser`
  are opaque contestant strings, not `user_id`s.

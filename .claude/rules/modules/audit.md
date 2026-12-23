---
paths:
  - "modules/audit/**"
  - "api/audit/**"
  - "cmd/audit-svc/**"
---

# audit

- **audit** — zero-coupling raw durable sinks for the 34 ledger topics
  (`character.created/deleted`, `user.registered`, `user.promoted`,
  `user.deleted`, `config.changed`, `match.finished`, `admin.action`,
  `wallet.changed`, `friend.requested/accepted/removed`,
  `group.created/member_joined/member_left/role_changed`,
  `lorehub.branch_pushed/branch_created/branch_deleted/lock_changed/repository_changed`,
  `review.opened/updated/commented/reviewed/closed/reopened/merged`,
  `store.order_paid/order_refunded/partial_refund_settled/order_short_of_stock`, `shipping.status_changed`,
  `opinions.totals_changed`):
  thirty-four independent subscriptions (`audit.<topic-kebab>.v1`) plus a 35th reacting to
  `scheduler.fired{audit-prune}` (`AUDIT_RETENTION_DAYS`, default 30). A new logged
  topic is a required edit to `DURABLE_TOPICS`.

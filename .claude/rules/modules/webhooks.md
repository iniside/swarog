---
paths:
  - "modules/webhooks/**"
  - "api/webhooks/**"
  - "cmd/webhooks-svc/**"
---

# webhooks

- **webhooks** — outbound webhooks for resources of any authz kind (`modules/webhooks`, `cmd/webhooks-svc`, schema `webhooks`;
  contracts `webhooksapi`, `webhooksevents`); contract and operations: `docs/reference/webhooks.md`. Like `mail`, it defines and
  consumes two durable command topics, `webhooks.source_declared` and `webhooks.dispatch_requested`, and imports no producer:
  `lorehub` and `review` import only `webhooksevents` (`webhook_source.rs`), declare from `start` in the background and
  dispatch in the fact's own transaction, so a new source is a change in that module alone. Managing a subscription needs one
  manage action of every source of the kind; the creator's read action is rechecked before every send, and losing it disables
  the subscription. `WEBHOOKS_SECRETS_KEK` is required (unset fails `migrate`); `WEBHOOKS_OUTBOUND_ALLOWLIST` unset is empty.

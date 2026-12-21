---
paths:
  - "modules/mail/**"
  - "api/mail/**"
  - "cmd/mail-svc/**"
---

# mail

- **mail** — ingress is the durable `mail.send_requested` topic, which `mail` both
  defines and subscribes to — a deliberate deviation from "publisher owns the event,
  consumer owns the subscription": the topic is a *command*, not a fact about another
  domain. `MAIL_PROVIDER`/`MAIL_FROM` are required together; an unconfigured channel
  still enqueues while its `/readyz` reports permanently not-ready. Enqueue is
  exactly-once per `idempotency_key`; delivery is at-least-once. `mail` stores no
  address, so nothing resolves a `user_id` to a recipient, and `cancel` cannot
  recall a message the relay already accepted. Open gaps: `docs/todo/mail.md`.

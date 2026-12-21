---
paths:
  - "modules/wallet/**"
  - "api/wallet/**"
  - "cmd/wallet-svc/**"
---

# wallet

- **wallet** — `credit`/`debit` are wire-only (no `#[http]`, no `Identity`): a client
  can never move its own money. A movement's idempotency identity is `(user_id,
  currency, signed delta, reason)` under a REQUIRED, ledger-`UNIQUE`
  `idempotency_key`, licensing `#[retry_safe]` on `credit`/`debit` the way
  `match.report` licenses it on `ReportId`. The optional starter grant reacts to
  `user.promoted` and non-guest `user.registered` (`AfterRegistration`, topics
  retain 7 days) through two subscriptions sharing one `starter:{user_id}` key, so
  a guest who registers then promotes is granted exactly once and one who never
  promotes never. Dev currencies `gold`/`gems` seed ONLY when `WALLET_DEV_SEED` is
  explicitly truthy; the seed is insert-if-absent so an operator's catalog edit
  survives a restart.

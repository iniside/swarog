# verifyctl

Last updated: 2026-12-07

## In progress

_None._

## Open

- [ ] **Verification takes far too long**
  Even without the Windows post-exit job stalls (now fixed in `processctl`), a clean `verifyctl --fast` run takes
  ~33 min (`verify-1796579431-52184-dbf39773`: `test` 13m 12s, `split-proof` 14m 19s, `conformance` 1m 45s,
  `weles-managed-gateway` 1m 18s, `fortress` 1m 07s). Single-stage runs are now supported via
  `verifyctl --stage <name>...`, so split-proof or any other stage can run on its own after a workspace run; broader
  verification-flow refactor (if still wanted) remains open. Source: owner (2026-12-03).

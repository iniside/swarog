# verifyctl

Last updated: 2026-12-01

## In progress

_None._

## Open

- [ ] **`--strict` run stalls after archcheck exits**
  Run `verify-1796116402-62244-3a3b8624` (logs in `run/verify/<id>/`): in the Fortress stage archcheck finished
  OK at 11:04:43 local, then verifyctl sat idle with no child process and about 9 s of CPU and never created the
  requirecheck log; it had to be killed. The stall follows a child's exit, in the `OwnedChild` spawn and
  `try_wait` loop (`tools/verifyctl/src/runner.rs` `command_at` / `wait_owned`); the cause is not diagnosed and
  the run never reached SplitProof or WelesManagedGateway.
  Source: lore-user-service plan-end verification (2026-12-01); owner asked to investigate it (2026-12-01).

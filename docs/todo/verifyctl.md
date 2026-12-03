# verifyctl

Last updated: 2026-12-03

## In progress

_None._

## Open

- [ ] **`compose_files_are_the_pinned_pair` fails since `compose.loadgen.yaml` exists**
  `tools/verifyctl/tests/dev_signing_kek.rs:146` expects only `compose.dev.yaml` and `compose.yaml` and now
  finds `compose.loadgen.yaml` too (workspace run 2026-12-03). Source: db-round-trips plan end, owner asked to record it (2026-12-03).
- [ ] **Verification takes far too long**
  The plan-end verification of the db-round-trips plan (2026-12-03) took close to 3 hours and never
  reached the split proof. The workspace suite (`cargo test --workspace --exclude asyncevents --no-fail-fast`) ran
  about 25 min, and the asyncevents tests run apart from it with `--test-threads=1`. Run
  `verify-1796332560-54212-8d4e12ad` (`verifyctl --fast`) repeated much of that work: build and clippy 22:16, test
  stage to 22:38, audit to 22:52, then fortress, where archcheck ended at 23:07:29 and the requirecheck log appeared only
  at 23:22:23. That 15-minute gap after a child exits looks like the stall below. The run was killed at 23:25, still in
  fortress. `verifyctl` has no way to run one stage (`--help`: only `--fast|--all|--slow`), so the split proof
  cannot be run on its own after a workspace run. The owner wants a refactor of the verification flow; what kind is
  still open. Source: owner (2026-12-03).
- [ ] **`--strict` run stalls after archcheck exits**
  Run `verify-1796116402-62244-3a3b8624` (logs in `run/verify/<id>/`): in the Fortress stage archcheck finished
  OK at 11:04:43 local, then verifyctl sat idle with no child process and about 9 s of CPU and never created the
  requirecheck log; it had to be killed. The stall follows a child's exit, in the `OwnedChild` spawn and
  `try_wait` loop (`tools/verifyctl/src/runner.rs` `command_at` / `wait_owned`); the cause is not diagnosed and
  the run never reached SplitProof or WelesManagedGateway.
  Source: lore-user-service plan-end verification (2026-12-01); owner asked to investigate it (2026-12-01).

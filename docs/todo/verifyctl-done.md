# verifyctl (done)

Last updated: 2026-12-07

- [x] **`--strict` run stalls after archcheck exits** (2026-12-07, no ref)
  On Windows, `PlatformChild::try_wait` (`tools/processctl/src/platform/windows.rs`) returned `Ok(None)` until
  `job_active_processes == 0` even after the root process exited, causing `wait_owned` loops to stall for 15 minutes
  whenever MSVC linking spawned a background daemon (`vctip.exe`/`mspdbsrv.exe`) inside the Job Object. Fixed by
  draining surviving job descendants with `terminate_job_and_wait` and recording `forced_remainder` as soon as the
  root process exits (matching the Unix guardian), with regression test
  `try_wait_drains_surviving_descendant_when_root_exits`.
- [x] **`compose_files_are_the_pinned_pair` fails since `compose.loadgen.yaml` exists** (2026-12-04, loadgen-native-run step 3)
  `tools/verifyctl/tests/dev_signing_kek.rs:146` expects only `compose.dev.yaml` and `compose.yaml`; the native
  `loadgen run` deleted `compose.loadgen.yaml`, so the repo root holds that pair again.

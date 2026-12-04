# verifyctl (done)

Last updated: 2026-12-04

- [x] **`compose_files_are_the_pinned_pair` fails since `compose.loadgen.yaml` exists** (2026-12-04, loadgen-native-run step 3)
  `tools/verifyctl/tests/dev_signing_kek.rs:146` expects only `compose.dev.yaml` and `compose.yaml`; the native
  `loadgen run` deleted `compose.loadgen.yaml`, so the repo root holds that pair again.

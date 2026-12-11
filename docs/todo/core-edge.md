# Core edge

Last updated: 2026-12-11

## In progress

_None._

## Open

- [ ] **Reaper grace tests flake under a loaded workspace run**
  `request_waiting_for_budget_is_reaped_at_grace` and `unfinished_request_stream_is_reaped_after_grace`
  (`core/edge/src/client_plane_tests.rs`) failed in `cargo test --workspace` and pass when run alone; the
  grace timing is likely too tight on a busy machine. Source: lore-portal-review workspace run (2026-12-11).
- [ ] **Client QUIC front keys its per-IP caps by the raw IPv6 address**
  core/edge/src/client_plane.rs keys the per-IP connection cap (~487) and the per-IP request bucket (~424/427) by the
  raw address, so an IPv6 client gets one cap per address of its /64. Owner approved keying them through
  `httpmw::bucket_key` (/64 for IPv6), as the request limiters and the push_ws cap do (Q25, 2026-12-08);
  deferred out of the lore-portal-login-browse plan as not portal work. Source: review of 1fc4e298.

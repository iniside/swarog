# Per-connection byte budget on the player QUIC edge

Status: approved (owner 2026-12-04: "ok mozemy ograniczyc do 64kb", "mozesz zaimplementowac plan")

## Context

Commit f25466e4 raised `MAX_PLAYER_BIDI_STREAMS` from 16 to 128 (`core/edge/src/player.rs:51-56`). Its doc comments
claim that `PLAYER_CONN_RECEIVE_WINDOW` (16 MiB, `player.rs:58-62`) bounds what a peer can make the server buffer.
That is false: quinn's connection window limits only received-but-unread data, and every byte the app reads returns
credit to the peer (quinn-proto `streams/state.rs:976-995`). `read_frame_max` (`core/edge/src/frame.rs:46-55`)
reads the 4-byte prefix, checks `n > max`, then allocates `vec![0u8; n]` before any body byte arrives, and the buffer
lives through `dispatch` and `respond` (`player.rs:574-648`). One connection can therefore pin about 128 x 1 MiB
(`MAX_PLAYER_FRAME`, `player.rs:49`) of request buffers, with the prefix alone.

Owner decision 2026-12-04 ("mozesz zrobic budzet na polaczenie"): option 1, a per-connection byte budget.

A waiting stream leaves its received bytes unread, and they count against the shared connection window. With the
per-stream window at `MAX_PLAYER_FRAME` (`player.rs:557`), 128 waiting streams could hold up to 128 MiB of credit
against a 16 MiB connection window, so waiters could fill it and starve the streams that already hold permits until
grace. Owner choice (a), 2026-12-04 ("ok mozemy ograniczyc do 64kb"): shrink the per-stream receive window to 64 KiB.

## Decisions

1. One `Arc<tokio::sync::Semaphore>` per player connection, created in `serve_conn` (`player.rs:509-548`) next to
   `RequestConnGuard` and handed to each stream task. Permits are bytes.
2. Size: `PLAYER_CONN_BYTE_BUDGET = 16 * MAX_PLAYER_FRAME` (16 MiB), a pub const in `player.rs`.
3. Charge: the request body length `n` from the prefix. Responses and the dispatch copies are not charged (leftover,
   reported to the owner).
4. Exhausted budget means **wait**, not reject: the stream does not read further, its windows fill and QUIC flow
   control stalls the peer. No contract change, no new `ok:false` string, no `ResponseCode`.
5. The acquire happens after the prefix's `n > max` check and before the allocation, inside the existing
   `timeout(PLAYER_STREAM_GRACE, ..)` around the read, so a waiter that never gets budget is reaped at grace exactly
   like a hung read.
6. The permit is held until `respond` returns (dropped with the stream task's state on every path).
7. `frame.rs`: `read_frame` and `read_frame_max` keep their signatures and behaviour (the internal plane and the
   client use them). Add a sibling that reads and checks the prefix, then takes the budget, then allocates and reads
   the body; the player edge uses it.
9. **Stream window.** `transport.stream_receive_window` (`player.rs:557`) becomes a new const
   `PLAYER_STREAM_RECEIVE_WINDOW = 64 * 1024`. A 1 MiB frame still arrives (the window refills as the stream reads);
   it only bounds what one unread stream can hold.
8. Per connection only; no process-wide budget. The internal edge (`server.rs`) gets no budget; only its stale doc at
   `server.rs:52-56` ("mirrors the player cap") is corrected.

## Invariants

- `PLAYER_CONN_BYTE_BUDGET >= MAX_PLAYER_FRAME` (a compile-time assert), so a single maximal request can always
  proceed and waiting cannot deadlock.
- No buffer of size `n` is allocated before `n` permits are held.
- `MAX_PLAYER_BIDI_STREAMS * PLAYER_STREAM_RECEIVE_WINDOW <= PLAYER_CONN_RECEIVE_WINDOW` (a compile-time assert), so
  streams waiting for budget can never fill the connection window and stall the streams that hold permits.
- The budget wait stays inside `PLAYER_STREAM_GRACE` (no new timer).
- Every acquired permit is released on every path (success, handler error, oversize, grace timeout, connection drop).
- The oversize branch (`player.rs:590-596`) and the rate-limit gate before the read keep their behaviour.
- Same code in both topologies (the player edge is `core/edge`); no module, `api/` or `cmd/` change.

## Steps

### Step 1 [core-implementer, opus] Budget, docs and tests

- Implement decisions 1-9 in `core/edge/src/player.rs` and `core/edge/src/frame.rs`.
- Rewrite the false doc comments: `player.rs:51-56`, `:58-62`, `:236-244` (the window bounds unread data only; the
  budget bounds request buffers), the test comment at `player_tests.rs:408-412`, and `server.rs:52-56`.
- Tests (in `core/edge/src/player_tests.rs` / `frame_tests.rs`):
  - requests whose total exceeds the budget on one connection all succeed (later ones wait for earlier ones), and
    the waiting is observable (e.g. with a gated handler, the request over budget is not read until a permit frees);
  - a stream waiting for budget past `PLAYER_STREAM_GRACE` is reaped and its connection keeps serving;
  - permits return after a handler error and after the grace reap (a following request of size budget succeeds);
  - `player_timing_invariants` pins the budget constant and the stream window;
  - a frame of `MAX_PLAYER_FRAME` bytes still round-trips with the 64 KiB stream window.
- Verify: `cargo test -p edge` only, after the gate.

## Not doing

- Charging responses or the dispatch copies; a process-wide budget; a budget on the internal edge; a "busy" reject.
  These go to the owner as leftovers.

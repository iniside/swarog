---
name: bench-loopback-worker-mode
description: "Native Windows bench runs with loopbackexecutionmode=worker on IPv4 AND IPv6; inline is a Windows default problem, not ours"
metadata:
  node_type: memory
  type: project
  originSessionId: 3f50d287-ee79-4a79-9f3a-7ee9af88588d
  modified: 2026-12-04T23:14:43.159Z
---

Owner decision (2026-12-04): run native Windows benchmarks with the TCP/IP loopback execution mode set to worker, for both IPv4 and IPv6. Default inline mode makes the sender's send() run the receiver's TCP receive on the sender's core, so the pinned server pays for Postgres's and loadgen's receive work. The owner considers that a Windows default problem; on a real deployment it is fixed by configuration ("na linuksie pewnie i tak działa inaczej, a jak nie działa to można go skonfigurować").

**Why:** to make the local box behave like Postgres on another machine, where the peer's receive runs on the peer's CPU.

**How to apply:**
- Before a bench run, check that both families say worker: netsh int ipv4 show global and netsh int ipv6 show global.
- Postgres is reached over IPv6 (localhost resolves to ::1). Players connect over IPv4 (port 18080). Both families must be in worker mode.
- Note the loopback mode next to any throughput number.
- Setting the mode needs admin: netsh int ipv{4,6} set global loopbackexecutionmode=worker

Related: [[throughput-target-one-core]], [[profiling-server-cpu-on-windows]]

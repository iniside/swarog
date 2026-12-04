---
name: profiling-server-cpu-on-windows
description: "How to profile server.exe CPU under loadgen on Windows — xperf sampling, not the WPR CPU profile"
metadata:
  node_type: memory
  type: reference
  originSessionId: 3f50d287-ee79-4a79-9f3a-7ee9af88588d
  modified: 2026-12-04T22:32:44.470Z
---

Profile server.exe CPU under native loadgen with xperf sampling only. The WPR "CPU" profile walks stacks on every context switch, which cost about 35% of the core and distorted the run (2026-12-04).

- Run elevated: powershell Start-Process powershell -Verb RunAs -File <ps1>.
- Record: xperf -on PROC_THREAD+LOADER+PROFILE -stackwalk Profile -BufferSize 1024 -MinBuffers 256 -MaxBuffers 1024 -f x.etl.kernel; sleep 60; xperf -d x.etl
- Export (non-elevated, _NT_SYMBOL_PATH=target\release;srv*C:\symbols*https://msdl.microsoft.com/download/symbols):
  - xperf -i x.etl -o bf.txt -symbols -a stack -butterfly 10 -process server.exe
  - xperf -i x.etl -o detail.txt -symbols -a profile -detail
- One sample ≈ 1 ms of CPU. In the butterfly HTML, the TblSN section lists each function's callers (<--) and callees (-->).
- Windows TCP loopback: the sender's send() runs the receiver's TcpReceive inline, so the server pays for delivery into Postgres and loadgen sockets.

Related: [[throughput-target-one-core]]

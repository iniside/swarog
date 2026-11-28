# Pluggable module storage and the event log: research summary

**Date:** 2026-11-28 13:56
**Status:** exploratory. No decision and no plan. One shared Postgres stays the
ops model (`memory/shared-postgres-is-the-model.md`, decided 2026-08-12). Any of
this would be an owner amendment to that decision, as an opt-in per module.

## Question

What would it take for one module to use a different database (columnar,
document, or a second Postgres) while the durable event plane keeps working?
And, further out, what if the event log itself left the shared Postgres, up to
a storage engine of our own?

## Today's model (verified 2026-11-28)

- Producer: `bus.emit_tx` calls `asyncevents.append_event` inside the
  producer's own domain transaction (`core/asyncevents/src/lib.rs` header,
  `core/asyncevents/src/transport.rs`). The log is the outbox; the write and
  the event commit together.
- Consumer: the pull worker runs the `on_tx` handler inside the delivery
  transaction, atomically with the cursor advance (`TransactionalPg`). This
  gives exactly-once effects with no inbox.
- Ordering: position `(generation, producer_xid xid8, tie_breaker)`, readers
  gated by `producer_xid < pg_snapshot_xmin(pg_current_snapshot())`.
  `max_prepared_transactions = 0` is a startup precondition, so 2PC/XA is out.
- The V2 plan already names the boundary:
  `docs/plans/2026-07-09-2202-durable-event-log-plan.md` ("Deployment
  boundary"): the design assumes one Postgres transaction domain; crossing it
  replaces the plane implementation and keeps event contracts and
  subscription descriptors.

## History: why earlier designs were replaced

1. **Per-module outbox/inbox/sink** (`docs/plans/2026-07-07-1527-bus-owned-transport-plan.md`):
   every module wrote its own outbox and relay, and consumers had a dual path
   (`bus.On` in the monolith, `POST /events` sink + own inbox in the split).
   Modules knew their topology. Problem: decentralized mechanism.
2. **One shared outbox/inbox, push** (`messaging` module, then the app-owned
   push plane): centralized, but the producer had to know every consumer URL
   (`EVENTS_SUBSCRIBERS`, O(producers × consumers) config), an unauthenticated
   HTTP sink, and a shared-outbox relay that lost foreign topics until an
   `origin` column was added. Problem: push direction, not centralization.
3. **Pull log** (`docs/plans/2026-07-09-2234-durable-event-log-fresh-plan.md`):
   ownership inverted; the producer appends once, the consumer declares its
   subscription and pulls.

Target shape: **one central log + one plane-owned mechanism + pull + consumer
checkpoint**. Never per-module reimplementations.

## The governing rule

Atomicity exists only inside one transaction domain. What matters is whether
a module shares the transaction domain with the log, not the database engine
(a second Postgres instance counts as "another database").

| Module on another database | What the plane must add |
| --- | --- |
| neither produces nor consumes events | nothing on the event side; storage support in lifecycle (connection, migrations) |
| consumes events | a delivery class with a consumer-side checkpoint or inbox, plus fencing |
| produces events | an outbox in its own database, a plane-owned relay, append dedup |

Most "a columnar/document store fits better" cases are read models (stats,
analytics, leaderboards, search): consumers, not sources of truth. The
consumer side is the likely first and maybe only need.

## Consumer on another database

A new delivery class beside `TransactionalPg`, working name `ExternalCheckpoint`:

- Reads the log exactly as today (same frontier, same no-skip guarantee).
- The handler commits its effect **and** its checkpoint in its own store
  atomically: a multi-document transaction or one document upsert carrying
  `last_position`; for stores without transactions, idempotent writes keyed by
  event position (e.g. ClickHouse `ReplacingMergeTree`) with
  checkpoint = max position.
- **Fencing token:** the Postgres subscription row stays the consumer-group
  lease (`SKIP LOCKED`); each lease takeover bumps a token the handler stores
  with the checkpoint and checks, so a zombie replica cannot overwrite newer state.
- **Checkpoint report:** the consumer periodically reports its committed
  position back to Postgres for retention and lag metrics. A late report is
  safe because retention only needs a lower bound.
- Semantics move from exactly-once (shared transaction) to effectively-once
  (idempotency).

Alternative for stores that cannot commit effect + position together: the
plane keeps the checkpoint (broker-style, like SQS / Service Bus) and the
consumer keeps an inbox/dedup table in its own store.

Industry note: brokers "track what was read" (SQS visibility + delete,
Kafka `__consumer_offsets`, Kinesis KCL in DynamoDB, Event Hubs in Blob), but
the ack is never atomic with the consumer's database. Hence the two standard
patterns above: an inbox, or "offset in the sink" (Kafka's "storing offsets
outside Kafka", Kafka Connect sinks, Flink checkpoints).

## Producer on another database

- **Outbox in the producer's own database**, written in the domain
  transaction. For a document store without transactions, the event rides in
  the same document write (`pending_events`).
- **Plane-owned relay** per storage adapter, running in the producer's
  process: reads the outbox in order and calls `asyncevents.append_event`.
  Modules never write a relay.
- **Append idempotency:** `append_event` takes a key `(source, outbox_seq)`
  with a unique constraint, so a relay crash between append and mark cannot
  duplicate. Append becomes exactly-once.
- Ordering: per-producer order is kept (one relay per source). Causal order
  between an external-store module and a Postgres module is not guaranteed;
  state it explicitly.
- Discovery is unchanged: the outbox is only a local staging buffer. Consumers
  subscribe to topics from `api/<name>/events` and read only the central log;
  an event from an external-store producer is indistinguishable there, apart
  from relay latency.

## Skeleton changes

- A module storage declaration: `Postgres` (default) or `External(adapter)`;
  lifecycle runs migrations through the adapter.
- `bus`: `emit_tx`/`on_tx` take a Postgres transaction today; add an adapter
  transaction variant or separate external entry points. Modules still never
  see the relay or the log. Whether `AnyTx` stretches to this was not checked.
- "DB ⇒ plane" in `core/app` splits: a process with an external-store module
  still needs Postgres for the log and subscription rows.
- archcheck/fortress: adapters live in `core/`, reached through the context.
- `tools/processctl` session budget for relays; lag metrics for external
  checkpoints.
- Tests: local instances of the extra stores (no Docker); sequential unit
  tests for relay crash, zombie replica and duplicate append.

## Hardest part: backup and restore

With several stores there is no single point in time. After a Postgres
restore/PITR (generation bump):

- external read models rebuild from scratch (`Genesis` if retention allows,
  or a snapshot);
- external-store producers re-send from their outbox starting after the last
  position present in the log; append dedup makes that safe.

This needs a written procedure before the first module leaves Postgres.

## Moving the log out of the shared Postgres

The outbox + relay + consumer-checkpoint layer above is the same layer that
would let the log move. But once the log leaves the shared Postgres, **every**
module becomes "another database" relative to it: all producers go
outbox + relay, all consumers lose `TransactionalPg`.

### Dedicated Postgres instance for the log

Every log guarantee stays (xid8 frontier, generation fencing, retention,
subscriptions, poison/pause, admin, metrics); appends now run in the relay's
transaction. Only the module-to-log boundary changes.

### Own storage engine (own broker)

xid8 and the snapshot frontier are a Postgres mechanism and do not carry over,
and they are not needed: they solve "assignment order ≠ commit order" for
concurrent producer transactions. With a single sequencer, the offset is
assigned at durable commit (fsync / group commit) and readers see up to the
high watermark. No skipping by construction (Kafka's model).

| Component | Effort |
| --- | --- |
| append-only segments with per-record CRC; truncate a torn tail on start | small |
| group commit / fsync; offset → file position index | small |
| subscription checkpoints stored in the engine; pull with long-poll | small to medium |
| retention = delete whole segments (no MVCC bloat, no VACUUM) | small; the main win |
| append dedup by `(source, seq)` | small |
| epoch fencing after restore (`generation` analogue) | medium |
| network protocol over our edge (QUIC), admin, metrics | medium, mostly wiring |
| one-way replication to a standby (see below) | medium |
| automatic failover with consensus (Raft) | **large: the multi-year part of Kafka/Redpanda/NATS; not needed, see below** |
| backup/restore consistent with module stores | medium; needed in every variant |

Throughput is not the reason for replication: a single node on NVMe with
batching and group commit is bounded by fsync latency (tens of microseconds on
drives with power-loss protection, milliseconds without), comfortably above
our needs. Replication costs throughput; brokers scale by partitions, not
replicas.

#### Replication (starting design, owner direction 2026-11-28)

Three different goals that "redundancy" mixes up:

| Goal | Protects against | Needs |
| --- | --- | --- |
| durability | a dead disk or machine losing acknowledged events | a copy on another machine (before the ack, or accept losing the lag) |
| availability | downtime when a node dies | failover; automatic failover without split-brain needs consensus |
| backup | operator error, bugs, corruption | point-in-time copies (snapshots, archived segments); a replica copies the bad write too |

Rule: **the broker's HA matches Postgres's HA.** The whole backend already
stops when the one Postgres box stops, so broker availability above that buys
nothing. With Postgres on one box plus a standby and manual switchover, the
broker gets the same: no Raft.

Starting design:

- **One-way replication**: one master, one or more standbys receiving shipped
  segments (like WAL shipping). The standby is the backup copy and a
  promotion target.
- **Configurable ack mode**, default **async** (optimistic): the master acks
  after its own fsync and the standby may lag. Options: `async` (default),
  `sync` (ack after the standby confirms its fsync). RPO in async = the lag.
- **Async loss is recoverable through producer outboxes**: relays re-send from
  the outbox after the last position present in the log, and append dedup
  stops duplicates. Requirement: outbox rows are kept for a window after a
  successful append, not deleted at once; the window must exceed the worst
  expected replication lag.
- **Manual promotion** with an **epoch bump** (the `generation` analogue):
  the promoted standby writes under a new epoch; the old master's epoch is
  fenced, so relays and consumers reject it if it comes back.
- Consumer checkpoints that point past the promoted log's end (they advanced on
  the lost tail) must be detected on the epoch change and rewound to the new
  end; the re-sent events then arrive again under idempotent handling.
- Metrics: standby lag in bytes and seconds, alert on threshold.
- Backups stay separate: periodic snapshots / segment archive, because a
  replica does not protect against a bad write.

Gains: no MVCC bloat, no xmin pinning by foreign sessions, cheap retention,
throughput bounded by disk rather than OLTP, a separate blast radius.
Costs: modules lose atomic append; another stateful system to back up and
monitor, against the "one Postgres on a strong box" ops model; durability and
HA become ours.

## Triggers to revisit

Only on a measured signal from the Postgres log:

- `asyncevents_safe_frontier_age_seconds` growing (xmin pinning, see
  `docs/reference/event-plane-ops.md`);
- table/index bloat on the log despite steady traffic;
- delivery lag under realistic load;
- a concrete module whose read model needs a columnar/document store (start
  with the consumer side only).

## Suggested order if ever built

1. Consumer side: `ExternalCheckpoint` + fencing + checkpoint report, one
   adapter, for the first read model that needs it.
2. Producer side: adapter outbox + relay + append dedup, only when a module's
   source of truth must leave Postgres.
3. Log relocation (dedicated Postgres, then possibly an own engine), only on
   the triggers above.

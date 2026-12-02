# Load test diagnostics: the event-poll generic plan, Postgres cost breakdown, CPU flamegraph

Status: approved by the owner 2026-12-02 ("zaczynaj"); Q1-Q2 take the recommendations

## Context

**Requested outcome (owner, 2026-12-02):** "czy da sie dokladniej profilowac na co idzie cpu, czy da sie z postgressa
wyciagnac na co marnujemy zapytania. tak zeby namierzyc problemy a nie rzucac w nie wieksza iloscia rdzeni". After the
first findings the owner ruled: "1. ok 2. odpusc mam juz research na mozliwe refaktory, mozemy sie najpierw zajac
punktami A i B". So the plan has three parts:
1. Fix the generic-plan full scan in the event-plane next-event query.
2. Add Postgres diagnostics (A).
3. Add a CPU flamegraph of the server (B).

**Exclusions (owner):**
- No event-plane redesign and no redesign research. The polling model, one event per transaction, and the
  O(subscriptions) sweep per wakeup are the owner's separate refactor track.
- Monolith only, the same as the load-test plan (`docs/plans/2026-12-02-1737-loadtest-plan.md` is not reopened; this plan builds
  on the shipped `tools/loadgen`).
- No verifyctl or devctl wiring and no CI.

### Verified facts the plan rests on

- **Run `run/loadgen/20261202-190848`** (2000 players, 180 s, 5 generators, server limited to 1 CPU):
  - 0 errors.
  - Server CPU peaked at 99%. Postgres CPU averaged 130% and peaked at 298%.
  - `pg_stat_statements`: the worker's next-event SELECT is the top statement by total time. It ran 53k times and
    returned 0 rows on most calls.
- **The bug.** The query is in `core/asyncevents/src/worker.rs`, `deliver_one_on` (193). It contains
  `WHERE topic = $1 AND contract_version = $2 AND (generation, producer_xid, tie_breaker) > ($3, $4::xid8, $5) …
  ORDER BY generation, producer_xid, tie_breaker LIMIT 1` (233-237).
  - sqlx prepares the statement. After 5 executions Postgres may switch to a generic plan.
  - On the live DB (6045 events, 69 subscriptions on 31 topics, 39 subscriptions on topics with no events) the
    generic plan walks `events_pkey (generation, producer_xid, tie_breaker)` with `Filter: topic = $1`.
  - For the empty topic `player.deleted` it read 5854 buffers and removed 6045 rows by filter, so every poll of an
    empty or rare topic scans the whole table. Verified with `SET plan_cache_mode = force_generic_plan` plus
    `PREPARE`/`EXPLAIN (ANALYZE, BUFFERS) EXECUTE`.
- **The verified fix shape.** Put the topic into the row comparison,
  `(topic, generation, producer_xid, tie_breaker) > ($1, $3, $4::xid8, $5)`, and use
  `ORDER BY topic, generation, producer_xid, tie_breaker`.
  - Under a forced generic plan this uses `events_scan (topic, generation, producer_xid, tie_breaker)` with
    `Index Cond: ROW(topic, …) > ROW($1, …) AND topic = $1`, and reads 2 buffers for `player.deleted`.
  - Changing only the ORDER BY still chose `events_pkey` and read 5854 buffers.
  - The result set is unchanged. Under `topic = $1` the 4-tuple comparison with the topic equal to $1 reduces to
    the old 3-tuple comparison, and a constant leading sort key does not change the order.
- **Second copy.** `core/asyncevents/src/admin.rs:297`, the macro `next_eligible_event!`:
  - It holds the same FROM/WHERE/ORDER BY (304), and its comment says it is the worker's selection.
  - It is used at 386 (eventctl skip and the failing-event preview) and at 489.
  - Both copies change together.
- **Third copy of the flaw: retention.**
  - `core/asyncevents/src/retention.rs:283-293`, `gc_topic`: `WHERE e.topic = $1 … ORDER BY e.generation,
    e.producer_xid, e.tie_breaker LIMIT $4`. It runs once an hour (`DEFAULT_INTERVAL`, retention.rs:40).
  - Its generic plan on the live DB (`EXPLAIN (GENERIC_PLAN)`) is an `events_pkey` scan with `Filter: topic = $1`.
  - Changing only the ORDER BY to `e.topic, …` still picks `events_pkey`.
  - A leading floor row comparison, `(e.topic, e.generation, e.producer_xid, e.tie_breaker) >= ($1, <minimum of each
    column>)`, gives `events_scan` with `Index Cond … AND topic = $1`. The floor must be the type minimum, because no CHECK
    bounds `generation` or `tie_breaker` (`store.rs:98-113`; the identity sequence can be overridden). So the floor
    is `'-9223372036854775808'::bigint` for both bigints and `'0'::xid8`. A bare `-9223372036854775808::bigint`
    fails with `out of range`, because the cast binds first. The reviewer verified this floor on PG 17 with the
    batch ORDER BY unchanged and no Sort node.
- **Other `asyncevents.events` readers, not this bug:**
  - `plane_metrics.rs:146-157` (the lag gauge, every 10 s), `admin.rs:86` and `retention.rs:322` use a join form
    whose generic plan is `Seq Scan on events`. That is O(events) work per call, but not a topic filtered off
    `events_pkey`.
  - `plane_metrics.rs:181` (frontier age) is not a per-topic query.
  - `tools/eventctl/src/seed.rs:115` has the same `topic = $1 … ORDER BY generation …` shape, but it is a one-shot
    dev tool.
  - All of these are recorded under Leftovers, not fixed here.
- **Output aliases.** The worker selects `producer_xid::text AS producer_xid_text` and similar. The aliases must not
  equal column names, because a bare ORDER BY name would bind to the output alias (there is a comment at the site).
  The fix must not add a `topic` output column under that name.
  - The use at `admin.rs:489` already selects a bare `topic` output column. `ORDER BY topic` binds to it, which is
    harmless because it is the same column with no cast. It stays as it is, so eventctl's output does not change.
- **Rollbacks.** The run had 4601 `xact_rollback`. They come from the `Skipped` step, which rolls back after
  `FOR UPDATE SKIP LOCKED` finds the subscription locked. That is by design, so this plan does not change it.
- **Loadgen runner.** `tools/loadgen/src/run.rs`:
  - `PG_SNAPSHOT_SQL` (35) collects `pg_stat_database`, the top 50 rows of `pg_stat_statements` by
    `total_exec_time`, and `pg_stat_activity` counts by state. Snapshots are taken before and after the run (455).
  - `drive_generators` (499) samples every `SAMPLE_EVERY` = 5 s (27): docker stats, `/metrics` and `compose ps`.
  - `execute` is at 574 and `compose_env` at 551.
  - In `report.rs`, `pg_delta` is at 201 and the markdown Postgres sections are at 644-653.
- **The profiling path is proven on this machine.**
  - Docker Desktop runs WSL2 kernel 6.18.58.1, with `perf_event_paranoid` = 2.
  - A privileged debian sidecar with `--pid=container:swarog-loadgen-server-1` and debian `linux-perf` attaches to
    the server. The server is pid 1 in that namespace, and the `cycles` event works.
- **The build has no profiling profile.**
  - `Dockerfile` builds `--release` in the `builder` stage, into a distroless final image.
  - `Cargo.toml` has only `[profile.dev] debug = "line-tables-only"`.

### Overlap

- `tools/loadgen` already collects `pg_stat_statements`. A extends that collection rather than adding a second
  collector.
- Nothing in the repo produces flamegraphs today.
- The `asyncevents.events` readers are listed in Verified facts. Step 1 fixes the three cursor/topic selections:
  the worker, the admin macro and retention `gc_topic`. The rest are recorded as leftovers.

## Invariants

1. **I1. Topic-leading index.** Every next-event selection over `asyncevents.events` is planned on `events_scan`
   under a generic plan, with the topic and the cursor both in the index condition. A forced generic plan never filters
   `topic` row by row on `events_pkey` or in a seq scan.
2. **I2. Same delivery semantics.** For every subscription, the delivered sequence of events is the same before and
   after Step 1: the same eligibility (frontier gate), the same order and the same cursor advance.
3. **I3. One text.** The worker and the eventctl/admin paths select from one shared query definition, so they cannot
   drift apart again.
4. **I4. Diagnostics have bounded, stated overhead and never execute captured statements.**
   - A reads statistics views and runs `EXPLAIN` without `ANALYZE`, so it never executes a captured statement.
   - `track_io_timing=on` adds clock reads on every I/O. Its cost on Docker Desktop/WSL2 is unknown, so the report
     states that it is on.
   - B attaches from a sidecar. Dwarf sampling copies the user stack on the server's single CPU, so a profiled run
     is not used for the latency or throughput comparison (see Step 5).
   - Without `--profile-cpu`, the cargo command and the produced `server` binary are identical to today. This is
     checked by comparing the binary's hash, not the image, because Docker images are not reproducible byte for
     byte.
5. **I5. A diagnostic failure is reported, not fatal.** An `EXPLAIN` that fails for one statement, or a perf
   that cannot attach, is written into the report as that failure. The run still completes and writes its report.
6. **I6. Monolith only, no verify wiring**, the same as the load-test plan.

## Steps

### Step 1. Event-plane next-event query plans on `events_scan`

- **(a) Touched:**
  - `core/asyncevents/src/worker.rs` (`deliver_one_on`, 233-237).
  - `core/asyncevents/src/admin.rs` (`next_eligible_event!`, 297-304, and its uses at 386 and 489).
  - `core/asyncevents/src/retention.rs:283-293` (`gc_topic`).
  - A regression test in `core/asyncevents/src/worker_tests.rs`.
- **(b) Why first:** the bug is the biggest single Postgres cost in the run. Step 5 measures A and B on the fixed
  plane, so the profile shows the next bottleneck and not this one.
- **(c) How:**
  - Rewrite to the verified shape: the 4-tuple row comparison with `topic` leading, and `ORDER BY topic, generation,
    producer_xid, tie_breaker`.
  - Keep the alias rule: no output alias equals a column name.
  - **Retention `gc_topic`:** make it plan on `events_scan` (I1) with the type-minimum floor row comparison from
    Verified facts. Its batch order and the NOT EXISTS fold are unchanged.
    - Fallback, only if the floor fails: each batch opens an explicit transaction on one connection (BEGIN, then
      `SET LOCAL plan_cache_mode = force_custom_plan`, then the DELETE, then COMMIT). Today each batch is an
      autocommit `execute(pool)`, where `SET LOCAL` would have no effect.
    - Report which of the two was used.
  - Both sites take the text from one definition (I3). The current `macro_rules!` exists so the string can be
    `concat!`ed. Whether the definition is a macro or a `const` is the implementer's choice, provided both sites
    expand the same text.
  - **Regression test:**
    - It runs `EXPLAIN (GENERIC_PLAN, FORMAT JSON)` on the shared next-event text and on the `gc_topic` text. It
      asserts that the scan node whose `Relation Name` is `events` uses `events_scan` with `topic` in its index
      condition, and has no residual `topic` `Filter`. Other nodes are not checked, for example the `subscriptions`
      scan in `gc_topic`'s NOT EXISTS, which legitimately filters on topic.
    - Tests run against the local Postgres, which is not the PG 17 the bug was measured on. Before asserting, the
      test inserts a row count and topic spread chosen so that the OLD text plans `events_pkey` plus a `topic` filter
      on the test DB itself: many rows across several per-test topics, with the probed topic empty or rare. It then
      runs `ANALYZE asyncevents.events` under the shared-table lock discipline of `store_tests.rs:47-54`.
    - The implementer must show the test red against the old text on that DB, and report the proof in the
      hand-off.
    - **Owner decision 2026-12-02 ("niech bedzie 1"):** the shared table does not reproduce the bug locally. It holds
      about 38k dev-fleet rows on 30 topics, so the old text already plans `events_scan` there. So the test runs on a
      private `pg_temp.events` (`LIKE asyncevents.events INCLUDING ALL`, with the production index names), seeded
      with a few thousand rows on a handful of topics.
      - It runs the shared query text with only the table name substituted, and asserts that the substitution
        happened.
      - A precondition asserts that the old text plans `events_pkey` plus a `topic` filter. The main assertion
        checks that the new text plans `events_scan`.
      - This replaces the shared-table `ANALYZE` and cleanup design above.
      - The same applies to `gc_topic`, with its own spread. The stop rule still holds if no spread makes its old
        text red.
    - **Stop rule:** if no spread makes the old text plan `events_pkey` plus a `topic` filter on the local
      Postgres, the implementer stops and reports. It must not weaken the test and must not point it at the
      loadgen PG 17 container.
    - Seeded rows are deleted by topic, the same way the existing tests clean up (`worker_tests.rs:133`, `:194`,
      `:297`).
  - Existing delivery tests prove I2 unchanged.
  - **Verification:**
    - `cargo test -p asyncevents -- --test-threads=1`, because asyncevents tests deadlock in parallel.
    - Then `cargo test --workspace` plus clippy, as the safe-verification skill requires for `core/`.
    - One rollout at a time.
- **(d) Tag:** `[opus] core-implementer`, medium (it touches `core/` and event-plane SQL).

### Step 2 (A). Postgres cost breakdown in `loadgen run`

- **(a) Touched:**
  - `compose.loadgen.yaml`: the postgres command gets `track_io_timing=on`.
  - `tools/loadgen/src/run.rs`: snapshot SQL, the tick sampler, and a post-run explain pass.
  - `tools/loadgen/src/report.rs`, plus its tests.
- **(b) Why:** today's report ranks statements by time only. To show *why* a statement is expensive, it needs rows per
  call, blocks per row, which tables are seq-scanned, and where backends wait.
- **(c) What the run adds (each section is a before/after delta over the drive window, like the existing ones):**
  - **Table deltas.** From `pg_stat_user_tables`, per table: `seq_scan`, `seq_tup_read`, `idx_scan`,
    `idx_tup_fetch`, `n_tup_ins/upd/del/hot_upd`, and `n_dead_tup` after the run. The report lists tables by
    `seq_tup_read`.
  - **Index deltas.** From `pg_stat_user_indexes`: `idx_scan`, `idx_tup_read` and `idx_tup_fetch`. The report
    also lists indexes with zero scans during the run, as information only.
  - **Statements, extended.** The snapshot collects every `pg_stat_statements` row of the `gamebackend` database,
    not only the top 50 by time, so each ranking below is computed over all statements. A few hundred rows is cheap.
    The existing top list gains:
    - rows per call, shared blocks (hit+read) per call, and blocks per returned row;
    - `shared_blk_read_time` (the PG17 name; it is meaningful only with `track_io_timing`);
    - a second listing ranked by total shared blocks;
    - a "mostly empty" listing: statements with many calls and fewer than 0.1 rows per call, ranked by calls. This
      is the class the Step 1 bug belonged to.
  - **Wait sampling.** On every 5 s tick, `pg_stat_activity` for the `gamebackend` database, excluding the
    sampler's own backend, aggregated as (state, `wait_event_type`, `wait_event`) to count. The report shows the
    totals over the run.
    - Limit, written into the report: this is a 5 s sample, so short waits are under-counted.
  - **Generic plans.** After the "after" snapshot, `EXPLAIN (GENERIC_PLAN)` runs for the top N statements by
    total time (N = 10), using the normalised `pg_stat_statements` text with its `$n` parameters. The output goes
    to `<run-dir>/pg-plans.txt`, and the report links it.
    - A statement that cannot be explained this way (a utility statement, or a parameter whose type cannot be
      inferred) records its error line (I5).
    - It never uses `ANALYZE` (I4).
  - **Not doing:** `auto_explain`. It logs only past a duration threshold and costs time on every statement. The
    generic-plan pass covers the plan question without touching the run. If the owner wants it later, it is a
    one-line compose change.
- **(d) Tag:** `[sonnet] core-implementer`, medium. This is a tool crate, not `core/`, and the pattern is the
  existing snapshot code. Verification: `cargo test -p loadgen` plus clippy on the crate.

### Step 3 (B). CPU flamegraph of the server: `loadgen run --profile-cpu <secs>`

- **(a) Touched:**
  - `Cargo.toml`: a new `[profile.profiling]` that inherits release and adds the debug info needed to symbolise
    and unwind.
  - `Dockerfile`: a build arg selecting the cargo profile of the `builder` stage, defaulting to `release`, so the
    default `server` binary is unchanged; its hash is checked (I4). It also gets a new `perf` stage: debian bookworm-slim with
    `linux-perf` and `inferno` installed by `cargo install --locked` at a pinned version in a builder stage.
  - `compose.loadgen.yaml`: a `perf` service, `privileged`, `pid: "service:server"`, writing to the run's out
    volume, behind a compose profile so it starts only when asked.
  - `tools/loadgen/src/run.rs` and `report.rs`.
- **(b) Why:** the server sat at 99% of its one CPU. The owner wants to see where that CPU goes instead of adding
  cores.
- **(c) How (invariants and decisions):**
  - **Build.** With `--profile-cpu`, `run` builds the server with the profiling profile, through the build arg
    passed via `compose_env`. Without the flag nothing changes (I4).
  - **Window.** Recording starts when the ramp ends (players / ramp-per-sec, plus 10 s) and lasts `<secs>`. It must
    end before the drive does. `run` rejects a window that does not fit inside `--duration-secs`.
  - **Recording.** `perf record -F 99 --call-graph dwarf` on the server pid, all threads. The profiling cargo profile
    sets `strip = "none"` and `debug` at least `line-tables-only`, because release strips debuginfo by default.
    Frame pointers are a fallback only. They do not unwind through the prebuilt std without `-Zbuild-std`, and the
    hand-off reports which mode was used.
  - **Starting perf.** The `perf` service starts with `--no-deps` and the same `compose_env` as the run. Its
    `pid: "service:server"` adds an implicit `depends_on: server` (`restart: true`), and that must not recreate the
    server in the middle of a run.
  - **Symbolisation before teardown.** `perf script` and inferno run inside the sidecar while the server container
    is still alive. The binary is reached through `/proc/<pid>/root`, which disappears with the container.
  - **Image tag.** The profiling and default builds share the image tag. That is safe only because `run` rebuilds
    on every run (run.rs:592), and the docs say so.
  - **Outputs** in the run dir:
    - `perf-cpu.svg`, an inferno flamegraph;
    - `perf-folded.txt`, the collapsed stacks;
    - a "Top self time" table of the top 25 frames by self samples, with percentages, in `report.md`;
    - the total sample count, so a near-empty profile is visible.
  - **Failures.** A perf that fails to attach or record leaves the run intact and writes the error into the report
    (I5).
  - **Platform limit.** This works on Docker Desktop/WSL2, where it was verified. Other hosts may need
    `perf_event_paranoid` lowered. `run` reports perf's own error rather than guessing.
- **(d) Tag:** `[opus] core-implementer`, medium. It touches the shared `Dockerfile` and workspace profiles.
  Verification:
  - `cargo test -p loadgen` plus clippy.
  - A default build, with the `server` binary's hash compared before and after the change (I4).
  - One short live `--profile-cpu 20` smoke run that produces a non-empty SVG.

### Step 4. Docs

- **(a) Touched:**
  - `docs/reference/loadtest.md`: Run one, Load profile, Output files and Report fields cover the new flag, the
    perf service, the new files and the new report sections, with the limits written as limits.
  - `docs/reference/event-plane-ops.md`: one short section noting that a topic-filtered cursor query must lead with
    `topic` in its row comparison, or a generic plan scans `events_pkey`.
- **(b) Tag:** `[sonnet] docs-writer`.

### Step 5. Live rerun (owner sees the report)

- **Run 1: comparison run, no profile.**
  - `loadgen run --players 2000 --duration-secs 180 --generators 5`, with the same settings as `20261202-190848`.
  - Compare against the old run: the next-event statement (calls, blocks, time), Postgres CPU, and server CPU and
    latency.
  - The report states that two things changed: the Step 1 fix and `track_io_timing`.
- **Run 2: profiled run.**
  - The same settings plus `--profile-cpu 60`.
  - Use it for the flamegraph and the top self-time frames only, not for latency (I4).
- Report the top frames and the top waits in Polish.
- Live acceptance rule: a failure is diagnosed and reported, not fixed in a loop.

## Questions for the owner

1. **Q1. Profile window:** recording starts after the ramp and lasts 60 s by default. Recommendation: accept.
2. **Q2. New tool in the perf image:** `inferno`, installed with `cargo install --locked` and pinned in the
   Dockerfile. It is not a workspace dependency. Recommendation: accept.

## Leftovers recorded, not in scope

- The `.lock` file stays after Ctrl-C of `loadgen run` (point 3 of the earlier list; the owner has not ruled).
- Docker-stats samples are labelled in seconds since start, not UTC.
- Run dirs written before `4e8d7ec9` render an empty server-side HTTP table.
- `asyncevents.events` readers with an O(events) generic plan:
  - the lag-gauge join `plane_metrics.rs:146-157`, which runs every 10 s and reads the whole table;
  - `admin.rs:86`;
  - `retention.rs:322`;
  - `tools/eventctl/src/seed.rs:115`, which has the same topic/ORDER BY shape (a one-shot dev tool).
- `gc_topic`'s `DELETE ... WHERE ctid IN (...)` plans as a seq scan of `events`
  (it runs hourly).
- `generators_started_unix` reads `StartedAt` through `docker inspect` and has
  only unit-test coverage until Step 5's live run.
- The unexplained latency spikes about 90 s apart in `20261202-190848` (19:07:00 and 19:08:30). Step 5's wait
  sampling and flamegraph are expected to point at the cause. It is not chased separately.

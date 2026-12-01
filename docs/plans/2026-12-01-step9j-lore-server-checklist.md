# Step 9j (Server page): checklist

I extracted this read-only at HEAD `7a35e300`, following `.agents/skills/mockup-implementation/SKILL.md` §1. Anything a read did not settle is marked **hypothesis**.

**Mockup:**
- The Server page `P.loreServer` is at `pl:209-241`. The Restart confirm modal `P.restartLore` is at `pl:243-246`.
- Mock data: `D.repos` (one stream row per repo, `pl:231`) and `D.billing.storeTB`/`volumeTB` (`data:217-218`, the Store panel via `totalTB`, `pl:7`).

**Scope:**
- Step 9j of `docs/plans/2026-12-01-1545-lore-admin-pages-plan.md:254-257`.
- Data-source rows `:118-121`.
- Invariant 1 `:129-131` (Unavailable without loreserver) and invariant 9 `:157-159`.
- Step 9d `:211-219` (`server_info()`, `health()`).

**Owner rulings in force:**
- No admindiff, no accept file, never run admincheck. What the plan calls an accept entry is a declared deviation in section 6, so this checklist has no shell-frame accept rows.
- The `core/controlplane` vocabulary is frozen, so every contract gap goes to section 7.
- No `docs/todo` writes. Any todo item becomes a section 7 gap.

**Abbreviations:**

| Short | File |
|---|---|
| `pl` | `UILayout/redesign/assets/pages-lore.js` |
| `data` | `UILayout/redesign/assets/data.js` |
| `adm` | `modules/lore/src/admin.rs` |
| `cl` | `modules/lore/src/client.rs` |
| `br` | `modules/lore/src/bridge.rs` |
| `ld` | `modules/lore/src/leader.rs` |
| `st` | `modules/lore/src/streams.rs` |
| `ll` | `modules/lore/src/lib.rs` |
| `rc` | `modules/lore/src/reconcile.rs` |
| `wire` | `vendor/lore-wire/src/urc.rpc.rs` |
| `cp` | `core/controlplane/src/lib.rs` |
| `pp` | `core/admin/src/portal_provider.rs` |
| `pan` | `core/admin/src/engine/panels.rs` |
| `tiles` | `core/admin/src/render/tiles.rs` |
| `routes` | `core/admin/src/routes.rs` |

## 0. Facts

### What the mockup draws (`pl:209-241`)

- Head "Server instance", subtitle "One loreserver per deployment, supervised by weles.", no page actions (`pl:239`).
- Layout (`pl:240`), three rows:
  - `grid g-21`: Process | Store;
  - `grid g-2`: Notification streams | Health checks;
  - then Process history, full width.
- **Process panel** (`pl:213-223`):
  - `prim: "ProcessStatus"`, title "loreserver · lore-01".
  - Tools: "Restart" (refresh icon, opens `restartLore`) and "Logs" (download icon).
  - Body, left block: label "State", a big dot with "Running", a `seg` running/restarting/crashed, and the note "supervisor states (weles)".
  - Body, right: a props list with seven rows (`pl:216-222`):
    - Version: mono "loreserver 0.1.0 (cb5b536)" plus a "stock binary" badge;
    - PID · host: "18244 · ember-build-01";
    - Uptime;
    - Restarts: "0 in 24 h · 3 total";
    - Ports: three tags, quic udp, grpc tcp and http;
    - Last health check: ok badge, mono "GET /health_check", "2 s ago · 11 ms";
    - Auth mode: "UrcAuthApi adapter → swarog lore-svc (online CheckUserPermission)".
- **Store panel** (`pl:224-226`): PropertyList with Path, Used, Measured and Lock store ("in-memory" warn badge, LocalLockStore). Below it a kpi bar "66% of volume", and the foot "26 locks are held in RAM and will be lost on restart."
- **Health checks** (`pl:227-229`):
  - DataTable, `flush`, meta "HTTP :41339 · every 10 s", no pager.
  - Columns: Time, Probe, Result (status), Latency (num). Four rows of probe history, one of them "fail / timeout".
  - Foot: "weles probes /readyz by default; lore-01 needs a health_path setting (open gap)."
- **Notification streams** (`pl:230-232`):
  - ServiceStatus with `bars:false`, `flush`, meta "NotificationService.Subscribe, one per repository".
  - One row per repo: name, state running/degraded, value "lag 0"/"lag 4 s", and a note for a degraded row ("reconnected 2× in 1 h; the stream is at-most-once, so events during the gap are lost").
  - Foot: "Events are copied onto durable lore.* topics. Repository create/obliterate are not streamed by stock loreserver."
- **Process history** (`pl:233-238`): Timeline with four entries: started, restart requested (actor and reason), crashed, upgraded.
- **Restart modal** (`pl:243-246`): ConfirmAction, danger, with impact rows (locks lost, transfers, owners notified), a reason, and type-to-confirm "lore-01".

### What `ServerInfo` returns (`wire:15-26,38-50`)

- `ServerInfoResponse{version: String, features: Vec<String>, settings: HashMap<String,String>, host: Option<HostInfo>}`.
- `HostInfo{arch, cpu, ram, hostname, environment}`, all strings.
- **Version** = `version`. **Host** = `host.hostname`.
- No PID, uptime, restart count, ports, store path, store size or auth mode field.
- **Hypothesis:** whether `version` includes the commit ("(cb5b536)"), and whether `settings` carries the auth adapter, ports or store path. The values were not checked against a live loreserver.

### Client calls today

- **`LoreClient::server_info()`** (`cl:199-213`):
  - Sends no token and no partition.
  - Bounded by the client's `deadline`. The provider builds its client with `LoreClient::new`, which means `READ_DEADLINE` = 10 s for both the call and the connect (`cl:97-99`, `rc:21`).
  - A non-OK status is `Answered` with its code (`cl:211`). A timeout is "lore: ServerInfo past its deadline".
  - It carries `expect(dead_code)` (`cl:201`); the first caller removes it.
- **`health(&HealthTarget)`** (`cl:380-410`):
  - An HTTP/1.1 `GET /health_check` (`cl:58`), TLS when the URL is `https`.
  - Returns the status code (200 healthy; 503 only with loreserver's store check on).
  - Bounded by `HEALTH_DEADLINE` = 5 s from the dial (`cl:59,405`). An error reads "lore: /health_check at <url>: …"; a timeout reads "… past its deadline".
  - It also carries `expect(dead_code)` (`cl:382`). It measures no latency, so the caller times it.
- **Unset configuration:**
  - `LORE_GRPC_URL` unset: no bridge, and `LoreAdmin::lore()` answers `Error::unavailable(NO_LORESERVER)` (`adm:171,201-213`).
  - `LORE_HTTP_URL` unset: `health_target` returns `None` (`br:139-161`), and the provider holds `health: Option<HealthTarget>` (`adm:182-184`). No "no HTTP URL" message constant exists yet.
  - The HTTP target needs no bridge (`adm:9`, `br:11`). With only `LORE_HTTP_URL` set, health works and ServerInfo is Unavailable.

### Deadlines

- Portal default panel deadline: 2000 ms (`cp:200`). The portal wraps each `face.panel` in `tokio::time::timeout(deadline(decl))` (`pan:203-206,291`). Past it, the panel is in the `PanelState::Error` state.
- Precedent: 9h's `ACCESS_DEADLINE_MS = 5000` on its contribution (`adm:125,1019-1022`).
- A 5 s health probe or a 10 s ServerInfo would overrun both 2000 and 5000. The contribution needs a deadline above the probe's own, and ServerInfo needs a provider-side bound shorter than that (G3).
- Each panel is its own panel request (`routes:700-718`, one `panels::resolve` per request). **Hypothesis:** the page's panel slots load concurrently from the browser. So probes in separate panels do not add up. Two calls inside one panel must use `tokio::join!` to avoid adding up.

### Notification-stream state (invariant 9)

- The data exists only in memory, inside the leader's session:
  - `BridgeSession::run` builds a `Streams` per leader run (`ld:192-201`).
  - `Streams.followers: BTreeMap<RepositoryId, Follower>` (`st:128-136`) holds one follower per granted repository, opened by `open` (`st:242-249`).
  - The whole map is dropped, and its tasks aborted, when the run ends (`st:263-269`).
- Per repository, `Activity` holds only `hints` (stream events received) and `reconciles` (`st:52-103`).
  - The `hints()` and `reconciles()` getters are not test-only.
  - No connected/open flag, no reopen count, no last error, no last-event time, no lag. `listen` only logs a reopen with `tracing::warn!` (`st:276-305`).
- **Leader flag:** `Health.lead: Mutex<LeadState{leading, stall_since}>` (`ld:206-220`).
  - It is held by `Supervisor.health` (`Arc`, `ll:241`), in `self.bridge: OnceLock<Supervisor>` (`ll:140,244`).
  - `leading` has no getter; only `check()` reads it (`ld:265-282`).
- **The provider receives none of it.** `LoreAdmin::new(pool, query, bridge: Option<Arc<Bridge>>, health: Option<HealthTarget>, clone_host)` (`ll:272`). `Bridge` is config plus token cache (`br:89-95`), not session state.
- **So the provider can read nothing about streams today.** It needs lore-internal plumbing. That is not a contract change, and no module or seam boundary is crossed:
  - a shared per-repository stream board, written by `listen`, `open` and the run's drop;
  - the `Health` `Arc` with a `leading()` getter;
  - both handed to `LoreAdmin` at `ll:272`.
- **No asyncevents read is needed or allowed.**
  - The streams are loreserver's `NotificationService.Subscribe`, not the durable plane.
  - `lore.events` (9b) records only reconciled facts, not stream health.
  - archcheck forbids lore from reading asyncevents (cited in the 9i checklist, `tools/archcheck/src/tests.rs:379-394,608-625`; not re-read here).
- **Lag has no source:** `Subscribe` events carry no sequence or server time this module reads (`st:76-87` takes only branch, revision, user and revision number).

### Carriers (`cp`)

- `Primitive` (`cp:1561-1577`): DataTable, PropertyList, KpiTile(s), Timeline, Form, WorkQueue, ServiceStatus, TimeSeriesChart, AttentionItems, ColumnCells, Cell, EntityHeader, Empty. **There is no `ProcessStatus` and no `ConfirmAction` primitive.**
- `PropertyList{items: Vec<(String, Cell)>, columns, item, code}` (`cp:1304-1312`).
- `ServiceStatus{items, columns, value_label}` and `ServiceItem{name, state, version, value, uptime, note, history}` (`cp:1431-1449`).
- `ServiceState`: Running, Degraded, Restarting, Crashed, Down (`cp:1413-1421`). Rendered tones: ok, warn, warn, err, err (`tiles:209-218`).
- An empty `history` draws no bars (`tiles:229`), which matches `bars:false`.
- `CellKind` includes Mono, Badge, Label, Number, Time, Muted, Dim (`cp:1159-1180`).
- `Layout::Rows(Vec<Layout>)`, `Grid21`, `Grid2`, `Stack` (`cp:636-642`). The mockup's three rows map to `Rows([Grid21, Grid2, Stack])`.
- `PanelBody.meta` and `note` exist (`pp:37-39`). **Hypothesis:** a `foot` field exists; the 9i checklist cites `PanelBody.foot`, but it was not re-read here.

### Existing pattern to reuse

- `pp:33-45` (portal "Service health") is the only `ServiceStatus` producer: `columns: 2`, `value_label: "p99"`, meta "{n}/{m} healthy …".
- **Every value there comes from `crate::fakes`** (`pp:1-2`), so it is a rendering precedent, not a data-source precedent.
- code-scout found no `ServiceStatus` producer and no admin panel fed by an HTTP probe in `modules/` or `cmd/` (a per-folder grep, so a lower bound).

### Current lore state

- The `SERVER` page exists: `(server, "Server instance", "server", 40, "Server instance", "The loreserver this module talks to.", "server.status")` (`adm:58`).
- Its layout is the default `Stack([server.status])` (`adm:936`).
- `server.status` answers the placeholder `Empty "Nothing to show"` (`adm:1752-1757`).

### Both topologies

- The module reads `LORE_HTTP_URL` and `LORE_GRPC_URL` in `init` of whichever process hosts lore (`ll:212-213`).
- **Monolith:** the probe and ServerInfo run in `cmd/server`.
- **Split:** they run in `lore-svc`, because admin-svc reaches the provider over `peer_face("lore", wiring, "127.0.0.1:9019")` (`cmd/admin-svc/src/lib.rs:12,40`). The env must be set on lore-svc; admin-svc's env plays no part.
- **Leader state is per process.** With more than one lore replica (monolith replicas, or lore-svc replicas behind one peer address), the panel shows the answering replica's view. A non-leader answers "not the bridge leader" (invariant 9).
- **Hypothesis:** the cp face applies no deadline of its own below the portal's. I did not read the `cp.*` remote face's timeouts.

## 1. Elements

**Page frame**

| Element | Mockup | Carrier | Status |
|---|---|---|---|
| Head "Server instance" | `pl:239` | `PageDecl.title` (`adm:58`) | ok |
| Subtitle | `pl:239` | `PageDecl.subtitle` | "supervised by weles" not true here → G8 |
| Three-row layout | `pl:240` | `Layout::Rows([Grid21([server.status],[<store>]), Grid2([server.streams],[server.health]), Stack([<history>])])` | store and history → D-a/D-b; then `Rows([Stack[server.status], Grid2[server.streams, server.health]])` |
| Nav "Server instance", crumbs Lore › Server instance | `pl:211` | `NavEntry` (`adm:58`) | ok (H1) |

**Process panel (`server.status`, exists as a placeholder)**

| Element | Mockup | Carrier | Status |
|---|---|---|---|
| `ProcessStatus` primitive | `pl:213` | none (`cp:1561-1577`) | contract gap → G1; default `PropertyList` |
| Title "loreserver · lore-01" | `pl:213` | `ContributionDecl.title` "loreserver" (static) + `PanelBody.meta` = `host.hostname` | instance name "lore-01" has no source → G9 |
| Restart tool and confirm modal | `pl:214,243-246` | none | declared deviation D-c (plan) |
| Logs tool | `pl:214` | none | D-c (plan; known limit) |
| State block, big dot "Running", `seg` running/restarting/crashed, "supervisor states (weles)" | `pl:215` | no supervisor source; a "Reachable" row from ServerInfo success is possible | G1/D-d |
| Version "loreserver X" | `pl:216` | `Mono` "loreserver {version}" | ok; commit part **hypothesis** |
| "stock binary" badge | `pl:216` | no source | D-e |
| PID · host | `pl:217` | `Mono` `host.hostname` | PID → D-e |
| Uptime | `pl:218` | no source | D-e |
| Restarts | `pl:219` | no source | D-e |
| Ports (quic/grpc/http tags) | `pl:220` | configured endpoints only: `LORE_GRPC_URL` and `LORE_HTTP_URL` authorities as `Label` cells | quic port no source → G6 |
| Last health check (badge, probe, "N s ago", latency) | `pl:221` | `Badge` ok/fail + `Mono` "GET /health_check" + latency `Dim` from the provider's timing | G4 (probe twice or drop the row) |
| Auth mode | `pl:222` | no source (`settings` content **hypothesis**) | D-e / G6 |
| Extra ServerInfo fields: features, arch/cpu/ram, environment | (not in mockup) | `Label` cells / `Text` | G6 |

**Store panel**

| Element | Mockup | Carrier | Status |
|---|---|---|---|
| Path, Used, Measured, Lock store, % bar, RAM-locks foot | `pl:224-226` | no source (ServerInfo has no store fields) | D-a (plan: known limit) |

**Health checks (`server.health`, new)**

| Element | Mockup | Carrier | Status |
|---|---|---|---|
| Title "Health checks", `flush` | `pl:227` | `ContributionDecl.title` | ok |
| Meta "HTTP :41339 · every 10 s" | `pl:227` | `PanelBody.meta` = `LORE_HTTP_URL` authority + "on page load" | "every 10 s" → G5 |
| Columns Time, Probe, Result, Latency (num) | `pl:229` | `DataTable` with 4 columns, no pager | ok |
| Probe history rows | `pl:229` | one row: this render's probe | history → G5 |
| Time cell | `pl:229` | G7 | G7 |
| Probe "GET /health_check" | `pl:229` | `Text`/`Mono` from `HEALTH_PATH` (`cl:58`) | ok |
| Result ok/fail | `pl:229` | `Badge` ok (200), fail + code (other), fail (error) | ok |
| Latency "11 ms" / "timeout" | `pl:229` | `Number` "N ms" from `Instant` around `health()`; "timeout" on the deadline error | ok |
| Foot "weles probes /readyz… health_path (open gap)" | `pl:228` | — | D-f |

**Notification streams (`server.streams`, new)**

| Element | Mockup | Carrier | Status |
|---|---|---|---|
| Title, `flush`, meta "NotificationService.Subscribe, one per repository" | `pl:230` | title + `PanelBody.meta` | ok |
| One row per repository | `pl:231` | `ServiceStatus{columns:1, value_label: G2}`, `ServiceItem{name: repo name, history: []}` | needs the G2 plumbing |
| State running/degraded | `pl:231` | Running = stream open; Degraded = reopening after a failure; Down = never opened in this lead | G2 |
| Value "lag N" | `pl:231` | no lag source; proposed "N events" (`Activity.hints`) | D-g |
| Note "reconnected N× in 1 h; … at-most-once …" | `pl:231` | `ServiceItem.note` = "reopened N× since this replica took the lead; last error: …" | window → G2 |
| Foot (durable lore.* text) | `pl:232` | `PanelBody.foot` (**hypothesis**: field exists) | ok |
| Non-leader replica | invariant 9 | `Primitive::Empty{"Not the bridge leader", "This replica does not run the bridge; the leader's streams show on its own page."}` | ok under G2 |

**Process history**

| Element | Mockup | Carrier | Status |
|---|---|---|---|
| Timeline (started, restart requested, crashed, upgraded) | `pl:233-238` | no source | D-b (plan) |

## 2. States

**`server.status`:**
- ok: rows.
- error:
  - `LORE_GRPC_URL` unset gives Unavailable `NO_LORESERVER` (invariant 1).
  - A ServerInfo refusal gives Unavailable with the `Answered` text.
  - A provider-bound timeout gives Unavailable "loreserver did not answer ServerInfo within N s" (G3).
  - A portal timeout gives the portal Error.
- No empty state. Not readonly (no write affordance). Not stale (no `cache_ttl_s`).

**`server.health`:**
- ok: one row, ok or fail. A failed probe is a fail row with the panel still ok, so the operator sees the failure as data.
- error: `LORE_HTTP_URL` unset gives Unavailable "LORE_HTTP_URL is not set: lore has no health endpoint to probe" (new const; no such message exists today).
- No narrowed-to-zero: no search or filters.

**`server.streams`:**
- ok: the rows.
- empty: the leader has no granted repository, giving `Empty "No repository streams" / "Streams open for registered, granted repositories."`
- Non-leader: `Empty "Not the bridge leader"`.
- error: no bridge gives Unavailable `NO_LORESERVER`.
- **Hypothesis:** during the first moments of a lead, before the first sweep opens streams, the panel looks empty. The board is filled by `open` (`st:242`).

## 3. Actions and provider reads

**Actions:** none. The page has no tools under the D-c default. `writes: true` stays for the other pages.

**`server.status`:**
- One `tokio::join!` of:
  - `timeout(SERVER_INFO_BOUND, self.lore()?.server_info())`;
  - `health()` when the G4 default keeps the row.
- Rows: Version, Host, Endpoints, Last health check, and extras per G6.
- The `dead_code` expects at `cl:201` and `cl:382` are removed.

**`server.health`:**
- `let t = Instant::now(); health(target).await`, then one row.
- 200 → `Badge ok`; another code → `Badge fail` with "HTTP {code}"; an error → `Badge fail` with "timeout" or the error text.

**`server.streams`:**
1. Read `leading()`. When false, answer `Empty "Not the bridge leader"`.
2. Read the board snapshot.
3. Join repository names in one SQL statement: `SELECT id, name FROM lore.repositories WHERE id = ANY($1)`, or `ar::names` (**hypothesis**: helper name from the 9i checklist).
4. Order by name.

**Lore-internal plumbing (part `a`, no contract change):**
- A `StreamBoard` (name proposed) behind an `Arc<Mutex<BTreeMap<RepositoryId, StreamState{open, reopens, last_error, hints}>>>`.
  - Created at `ll` init beside the supervisor and passed into `BridgeSession` and `LoreAdmin`.
  - `listen` (`st:276-305`) marks it open after headers, closed with the error before the backoff, and counts reopens.
  - `Streams::drop` (`st:263-269`) clears the board, so a lost lead leaves no stale rows.
- `Health::leading()` getter (`ld:206-220`), passed as `Option<Arc<Health>>` (only with a bridge).
- **Hypothesis:** whether `Supervisor.health` is reachable at `ll:272`. It is created at `ll:241` inside the `Some(config)` arm, so it must be cloned out of that arm.

**Deadlines (G3 default):**
- `SERVER_DEADLINE_MS = 7000` on all three contributions.
- `SERVER_INFO_BOUND = 4 s` in the provider.
- `HEALTH_DEADLINE` stays 5 s (`cl:59`).
- Both stay under 7 s, so the provider's own message wins over the portal's cut.

## 4. Contributions

| Contribution | Point | Order / title | deadline_ms |
|---|---|---|---|
| `server.status` (exists) | `Page("server")` | 10, "loreserver" | `SERVER_DEADLINE_MS` |
| `server.streams` (new) | `Page("server")` | 20, "Notification streams" | `SERVER_DEADLINE_MS` |
| `server.health` (new) | `Page("server")` | 30, "Health checks" | `SERVER_DEADLINE_MS` |

Page layout at `adm:935-936`: `SERVER => Layout::Rows(vec![Layout::Stack(vec![SERVER_STATUS]), Layout::Grid2(vec![SERVER_STREAMS], vec![SERVER_HEALTH])])`.

## 5. Carried-in issues

- **K1: no fake for ServerInfo latency or hostname variance.** 9d extended `fake_lore` with ServerInfo (plan `:217`). **Hypothesis:** it answers a fixed `version` and `host`. Not re-read.
- **K2: leader state is per process** (`ld:206-220`). A deployment that puts admin-svc's `peer_face("lore")` on a non-leading lore-svc never shows streams. That is invariant 9's stated behaviour, not a bug.
- **K3: `listen` keeps no error state** (`st:290-305`). Stream health has been visible only in logs until now.

## 6. Hand checks, declared deviations and files

**Unit tests** (`modules/lore/src/tests/admin.rs`, with `fake_lore` and the health tests at `modules/lore/src/tests/lore_client.rs:503-529` as the precedent):
- status rows from a fake ServerInfo;
- Unavailable with no bridge;
- `server.health` Unavailable with no `LORE_HTTP_URL`;
- a 200 ok row and a 503 fail row;
- a timeout row;
- streams: non-leader Empty, a leader's open row, and a reopened row with a note;
- the board is cleared on drop;
- the deadline constants: provider bound below `SERVER_DEADLINE_MS`, and `HEALTH_DEADLINE` below `SERVER_DEADLINE_MS`.

**Live look later:**

| Id | Check |
|---|---|
| H1 | crumbs Lore › Server instance, nav position 40 |
| H2 | a stopped loreserver: status shows the provider's Unavailable text within ~4 s, not the portal timeout; health shows a fail row |
| H3 | split: set `LORE_HTTP_URL` on lore-svc only and probes still work through admin-svc |
| H4 | streams panel on the leader vs a second replica ("Not the bridge leader") |
| H5 | owner check on the hetzner host (plan `:310`): version and hostname match loreserver |

**Declared deviations:**

| Id | Deviation | Reason |
|---|---|---|
| D-a | no Store panel | no source (plan; known limit D4) |
| D-b | no Process history | no supervisor or event source (plan) |
| D-c | no Restart (and modal), no Logs | plan; known limits |
| D-d | no State block or supervisor `seg` | no supervisor source; ProcessStatus gap G1 |
| D-e | no PID, uptime, restarts, "stock binary" badge, auth mode | not in `ServerInfoResponse` (`wire:38-50`) |
| D-f | no weles `health_path` foot | weles does not supervise loreserver in this deployment (**hypothesis**) |
| D-g | stream value is an event count, not "lag" | no lag source (`st:76-87`) |
| D-h | one probe row, not a 10 s history | no stored probes (G5 default) |

**Files for part `a`:** `adm` (constants, layout, contributions, three panel builders), `cl` (drop two `expect(dead_code)`), `st` (board writes), `ld` (`leading()`), `ll` (wiring), and the tests.

**No change to:** `core/controlplane`, `core/admin`, `api/lore`, the public-api baselines and `vendor/lore-wire`, under the defaults.

## 7. Decisions for the owner (each with a proposed default)

- **G1 ProcessStatus (contract gap).** `Primitive` has no ProcessStatus (`cp:1561-1577`).
  - **Default:** a `PropertyList` with no state block (D-d).
  - Alternative: a new primitive, which changes the frozen vocabulary and still has no supervisor data.
- **G2 Stream status plumbing.** Nothing the provider holds can read stream state (`ll:272`, `st:128-136`).
  - **Default:** the lore-internal `StreamBoard` plus `Health::leading()` (section 3). State Running/Degraded/Down. The note counts reopens since this lead, not per hour. Value label "events".
  - Alternative: no streams panel (a deviation), leaving invariant 9 unmet.
- **G3 Deadlines.** ServerInfo inherits the client's 10 s (`cl:97-99`, `rc:21`) and health has 5 s (`cl:59`). Both are above the 2000 ms default (`cp:200`) and the 9h precedent of 5000 ms (`adm:125`).
  - **Default:** `SERVER_DEADLINE_MS = 7000`, with ServerInfo bounded at 4 s in the provider.
  - Alternative: a second `LoreClient` with a short deadline.
- **G4 "Last health check" row.**
  - **Default:** keep the row by probing inside `server.status` too (joined with ServerInfo), so each page load probes twice.
  - Alternative: drop the row (the health panel carries it).
- **G5 Probe history.**
  - **Default:** one on-demand row, meta "on page load" (D-h).
  - Alternative: a scheduler-driven probe into a new `lore.health_probes` table with retention. That is new schema (DROP + boot fresh if changed later) and a new schedule.
- **G6 Extra ServerInfo fields.**
  - **Default:** show Version, Host, Endpoints (configured URLs), Features as labels, and "arch · cpu · ram · environment" as one row. Never show `settings`; their contents are unknown (**hypothesis**: may carry config values).
  - Alternative: Version and Host only.
- **G7 Probe time cell.** The standing rule is times in SQL, and the probe's time is "now".
  - **Default:** `Dim` "just now", with no clock call.
  - Alternative: `SELECT now()` per render for a `Time` cell.
- **G8 Subtitle.** The current text is "The loreserver this module talks to." (`adm:58`). The mockup's text is "One loreserver per deployment, supervised by weles."
  - **Default:** "One loreserver per deployment.", with the weles claim dropped.
- **G9 Instance name.**
  - **Default:** title "loreserver", meta = `host.hostname` or "—" when absent.
  - Alternative: a new `LORE_INSTANCE_NAME` env value.
- **G10 Missing work (todo-equivalent; no `docs/todo` written).** Candidates for the owner to track:
  - ProcessStatus primitive and supervisor data (G1);
  - store size and path (D-a);
  - process history, Restart and Logs (D-b, D-c);
  - stream lag (D-g);
  - probe history (G5).

## 8. Owner decisions

Owner 2026-12-01: "ok, moze tak byc". Every section 7 default is accepted (G1-G9). G10: the five missing items are written to docs/todo:
- docs/todo/admin-second-pass.md: no ProcessStatus primitive (state block, supervisor seg).
- docs/todo/lore.md: no supervisor data for loreserver (PID, uptime, restarts, stock-binary badge, auth mode); no Store panel (path, size, lock store); no process history, Restart or Logs; no stream lag; no stored probe history.

**Not checked:**
- Whether `PanelBody.foot` exists and how it renders.
- How a provider `Unavailable` message renders in the `PanelState::Error` state.
- Whether page panel slots load concurrently.
- Remote `cp.*` face timeouts in the split.
- The values a real loreserver returns for `version`, `features` and `settings`.
- The `fake_lore` ServerInfo fixture.
- The `ar::names` helper name.
- Weles supervision of loreserver.
- The mockup's nav order.
- I made no LSP `findReferences` calls (code-scout reported rust-analyzer timeouts). Every grep result above is a lower bound.
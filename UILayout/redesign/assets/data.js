// Fake data shared by every mockup screen. Deployment: Emberline Studio, game "Ashfall".
window.DATA = (() => {
  const users = [
    { id: "7f3a9c21", handle: "aiko.tanaka", seatSince: "2025-03-11", name: "Aiko Tanaka", email: "aiko@emberline.gg", kind: "staff", status: "active", providers: ["google", "epic"], created: "2025-03-11", lastSeen: "4 min ago", loreRole: "Lead", color: "#d9488a", wallet: { EMB: 12400, GLD: 850, TOK: 12 } },
    { id: "1b84e0d7", handle: "marta.k", seatSince: "2024-11-02", name: "Marta Kowalczyk", email: "marta@emberline.gg", kind: "staff", status: "active", providers: ["google"], created: "2024-11-02", lastSeen: "now", loreRole: "Admin", color: "#4f5bd5", wallet: { EMB: 0, GLD: 0, TOK: 0 } },
    { id: "c02d5f19", handle: "jonas.l", seatSince: "2024-11-03", name: "Jonas Lindqvist", email: "jonas@emberline.gg", kind: "staff", status: "active", providers: ["google"], created: "2024-11-03", lastSeen: "18 min ago", loreRole: "Lead", color: "#0f9488", wallet: { EMB: 300, GLD: 40, TOK: 0 } },
    { id: "9e61aa04", handle: "diego.r", seatSince: "2025-01-20", name: "Diego Ramos", email: "diego@emberline.gg", kind: "staff", status: "active", providers: ["google", "epic"], created: "2025-01-20", lastSeen: "1 h ago", loreRole: "Developer", color: "#c2630f", wallet: { EMB: 5200, GLD: 120, TOK: 3 } },
    { id: "44f0b3e8", handle: "priya.n", seatSince: "2025-02-14", name: "Priya Nair", email: "priya@emberline.gg", kind: "staff", status: "active", providers: ["google"], created: "2025-02-14", lastSeen: "2 h ago", loreRole: "Developer", color: "#7c3aed", wallet: { EMB: 0, GLD: 0, TOK: 0 } },
    { id: "5a7c19d2", handle: "tomasz.w", seatSince: "2026-06-03", name: "Tomasz Wrona", email: "tomasz@emberline.gg", kind: "staff", status: "active", providers: ["google"], created: "2025-05-06", lastSeen: "yesterday", loreRole: "Developer", color: "#2563eb", wallet: { EMB: 90, GLD: 0, TOK: 0 } },
    { id: "e8d24c61", handle: "elena.p", seatSince: "2026-09-01", name: "Elena Petrova", email: "elena@contractor.io", kind: "staff", status: "active", providers: ["google"], created: "2026-08-19", lastSeen: "3 d ago", loreRole: "Viewer", color: "#be123c", wallet: { EMB: 0, GLD: 0, TOK: 0 } },
    { id: "b39f7e10", handle: "sam.o", seatSince: "2026-08-11", name: "Sam Okafor", email: "sam@emberline.gg", kind: "staff", status: "suspended", suspendedBy: "operator", providers: ["google"], created: "2025-07-30", lastSeen: "21 d ago", loreRole: "Developer", color: "#65a30d", wallet: { EMB: 0, GLD: 0, TOK: 0 } },
    { id: "3c90e5ab", handle: "NightOwl_77", name: "NightOwl_77", email: "—", kind: "user", status: "active", providers: ["epic"], created: "2026-02-08", lastSeen: "12 min ago", loreRole: null, color: "#0891b2", wallet: { EMB: 48210, GLD: 3120, TOK: 44 } },
    { id: "d71b2f86", handle: "kestrel", name: "kestrel", email: "—", kind: "user", status: "active", providers: ["google"], created: "2026-04-17", lastSeen: "1 h ago", loreRole: null, color: "#9333ea", wallet: { EMB: 6100, GLD: 410, TOK: 2 } },
    { id: "0a5e8c33", handle: "ash_and_ember", name: "ash_and_ember", email: "—", kind: "user", status: "banned", providers: ["epic"], created: "2026-01-29", lastSeen: "9 d ago", loreRole: null, color: "#dc2626", wallet: { EMB: 0, GLD: 0, TOK: 0 } },
    { id: "f6c4d097", handle: "MiraVoss", name: "MiraVoss", email: "—", kind: "user", status: "active", providers: ["epic", "google"], created: "2025-12-02", lastSeen: "now", loreRole: null, color: "#059669", wallet: { EMB: 91300, GLD: 7720, TOK: 130 } },
    { id: "28be71f5", handle: "guest-28be71f5", name: "guest-28be71f5", email: "—", kind: "user", status: "active", providers: ["guest"], created: "2026-10-22", lastSeen: "6 min ago", loreRole: null, color: "#64748b", wallet: { EMB: 500, GLD: 0, TOK: 0 } },
    { id: "a419d3c0", handle: "Volkhv", name: "Volkhv", email: "—", kind: "user", status: "active", providers: ["epic"], created: "2025-10-14", lastSeen: "3 h ago", loreRole: null, color: "#ca8a04", wallet: { EMB: 22040, GLD: 1310, TOK: 9 } },
    // Agent accounts: kind "agent", owned by a parent user (flat, max 32 per parent). No linked identities; sessions are issued by the parent.
    { id: "6d2a41b7", handle: "miravoss.build-bot", name: "Build bot", email: "—", kind: "agent", parent: "MiraVoss", status: "active", providers: [], created: "2026-09-02", lastSeen: "3 min ago", loreRole: null, color: "#059669", wallet: { EMB: 0, GLD: 0, TOK: 0 } },
    { id: "6d2a41b8", handle: "miravoss.nightly", name: "Nightly runner", email: "—", kind: "agent", parent: "MiraVoss", status: "suspended", suspendedBy: "parent", providers: [], created: "2026-09-14", lastSeen: "5 d ago", loreRole: null, color: "#059669", wallet: { EMB: 0, GLD: 0, TOK: 0 } },
    { id: "6d2a41b9", handle: "miravoss.scratch", name: "Scratch agent", email: "—", kind: "agent", parent: "MiraVoss", status: "active", providers: [], created: "2026-11-30", lastSeen: "2 h ago", loreRole: null, color: "#059669", wallet: { EMB: 0, GLD: 0, TOK: 0 } },
    { id: "6d2a41ba", handle: "sam.o.export-bot", name: "Export bot", email: "—", kind: "agent", parent: "sam.o", status: "suspended", suspendedBy: "parent", suspendedNote: "its parent is suspended", providers: [], created: "2026-05-12", lastSeen: "21 d ago", loreRole: null, color: "#65a30d", wallet: { EMB: 0, GLD: 0, TOK: 0 } },
  ];
  const uuid = seed => {
    let h = 2166136261;
    const hex = [];
    for (let k = 0; k < 32; k++) { h = Math.imul(h ^ (seed.charCodeAt(k % seed.length) + k), 16777619) >>> 0; hex.push((h >>> 7 & 15).toString(16)); }
    hex[12] = "4"; hex[16] = "89ab"[parseInt(hex[16], 16) & 3];
    const s = hex.join("");
    return `${s.slice(0, 8)}-${s.slice(8, 12)}-${s.slice(12, 16)}-${s.slice(16, 20)}-${s.slice(20)}`;
  };
  users.forEach(u => { u.id = u.id + uuid("user:" + u.handle).slice(8); });
  const byHandle = Object.fromEntries(users.map(u => [u.handle, u]));

  const repos = [
    { name: "ashfall-game", public: true, desc: "Main UE5 project (Content + Source)", branch: "main", lastPush: "6 min ago", pushBy: "diego.r", locks: 14, branches: 23, protected: 3 },
    { name: "ashfall-art", public: false, desc: "Source art: .psd, .blend, .spp", branch: "main", lastPush: "41 min ago", pushBy: "aiko.tanaka", locks: 9, branches: 6, protected: 1 },
    { name: "ashfall-audio", public: false, desc: "Wwise project + stems", branch: "main", lastPush: "3 h ago", pushBy: "tomasz.w", locks: 2, branches: 4, protected: 1 },
    { name: "engine-fork", public: false, desc: "Emberline UE5 engine fork", branch: "ember/5.6", lastPush: "yesterday", pushBy: "jonas.l", locks: 0, branches: 11, protected: 2 },
    { name: "tools-pipeline", public: true, desc: "Build scripts, DCC exporters", branch: "main", lastPush: "2 d ago", pushBy: "priya.n", locks: 1, branches: 8, protected: 1 },
    { name: "marketing-capture", public: true, desc: "Trailer capture levels", branch: "main", lastPush: "12 d ago", pushBy: "elena.p", locks: 0, branches: 2, protected: 0 },
  ];

  const locks = [
    { id: "L-2291", repo: "ashfall-game", file: "Content/Maps/Frostreach/Frostreach_P.umap", owner: "diego.r", branch: "main", since: "2026-10-22 08:14", age: "6 h", desc: "Blocking out north gate encounter" },
    { id: "L-2290", repo: "ashfall-game", file: "Content/Maps/Frostreach/Frostreach_Lighting.umap", owner: "aiko.tanaka", branch: "main", since: "2026-10-22 07:52", age: "7 h", desc: "Lighting pass v3" },
    { id: "L-2284", repo: "ashfall-art", file: "Characters/Warden/SK_Warden_Body.blend", owner: "aiko.tanaka", branch: "main", since: "2026-10-21 16:30", age: "22 h", desc: "Rig fix for cloth sim" },
    { id: "L-2279", repo: "ashfall-game", file: "Content/Blueprints/AI/BT_Warden.uasset", owner: "priya.n", branch: "feature/warden-ai", since: "2026-10-21 11:02", age: "1 d", desc: "" },
    { id: "L-2270", repo: "ashfall-game", file: "Content/UI/WBP_Inventory.uasset", owner: "tomasz.w", branch: "main", since: "2026-10-20 13:45", age: "2 d", desc: "Inventory grid rework" },
    { id: "L-2241", repo: "ashfall-art", file: "Environment/Frostreach/T_Ice_Cliff_D.psd", owner: "sam.o", branch: "main", since: "2026-10-01 09:20", age: "21 d", desc: "Texture repaint", stale: true },
    { id: "L-2238", repo: "ashfall-game", file: "Content/Maps/Hub/Hub_Ashgate.umap", owner: "sam.o", branch: "main", since: "2026-09-30 17:05", age: "22 d", desc: "", stale: true },
    { id: "L-2296", repo: "ashfall-audio", file: "Wwise/Actor-Mixer Hierarchy/Creatures.wwu", owner: "tomasz.w", branch: "main", since: "2026-10-22 10:40", age: "4 h", desc: "Warden VO hookup" },
    { id: "L-2297", repo: "tools-pipeline", file: "exporters/blender/ember_fbx.py", owner: "jonas.l", branch: "main", since: "2026-10-22 12:02", age: "2 h", desc: "" },
    { id: "L-2286", repo: "ashfall-art", file: "Props/Forge/SM_Anvil.blend", owner: "diego.r", branch: "main", since: "2026-10-21 18:11", age: "20 h", desc: "LOD pass" },
  ];

  const branches = [
    { name: "main", head: "c41f9e2", by: "diego.r", when: "6 min ago", ahead: 0, behind: 0, prot: true, locks: 13 },
    { name: "release/0.9", head: "8a02d7b", by: "jonas.l", when: "2 d ago", ahead: 0, behind: 214, prot: true, locks: 0 },
    { name: "release/0.8", head: "f19ce03", by: "jonas.l", when: "34 d ago", ahead: 0, behind: 1180, prot: true, locks: 0 },
    { name: "feature/warden-ai", head: "2be6d41", by: "priya.n", when: "1 h ago", ahead: 37, behind: 12, prot: false, locks: 1 },
    { name: "feature/frostreach-lighting", head: "77d0a19", by: "aiko.tanaka", when: "41 min ago", ahead: 18, behind: 3, prot: false, locks: 0 },
    { name: "feature/inventory-grid", head: "e0c4482", by: "tomasz.w", when: "3 h ago", ahead: 9, behind: 40, prot: false, locks: 0 },
    { name: "spike/nanite-foliage", head: "5d19ab0", by: "diego.r", when: "19 d ago", ahead: 4, behind: 802, prot: false, locks: 0 },
  ];

  const roles = [
    { name: "Viewer", desc: "Read and download", builtin: true, actions: ["read", "presign"], users: 1 },
    { name: "Developer", desc: "Day-to-day contributors", builtin: true, actions: ["read", "write", "presign"], users: 4 },
    { name: "Lead", desc: "push-protected (honoured after LEP)", builtin: true, actions: ["read", "write", "presign", "push-protected", "migrate"], users: 2 },
    { name: "Admin", desc: "Full control incl. destructive ops", builtin: true, actions: ["read", "write", "presign", "push-protected", "migrate", "admin", "owner", "obliterate"], users: 1 },
  ];
  const actions = [
    { key: "read", desc: "Clone, fetch, browse history", access: true },
    { key: "write", desc: "Push to unprotected branches, take locks", access: true },
    { key: "presign", desc: "Issue presigned blob URLs (CI, CDN)" },
    { key: "push-protected", desc: "Push to protected branches (after LEP; today only service accounts bypass PROTECT)" },
    { key: "migrate", desc: "Run repository format migrations" },
    { key: "admin", desc: "Force unlock, settings; who may call BranchProtect is not yet traced" },
    { key: "owner", desc: "Release any lock regardless of owner" },
    { key: "obliterate", desc: "Permanently purge files from history" },
  ];
  // repo overrides: handle -> repo -> role | "none"
  const overrides = {
    "elena.p": { "marketing-capture": "Developer", "ashfall-art": "none", "engine-fork": "none" },
    "priya.n": { "tools-pipeline": "Lead" },
    "tomasz.w": { "ashfall-audio": "Lead" },
    "diego.r": { "engine-fork": "Viewer" },
    "sam.o": { "ashfall-game": "Viewer" },
  };

  const loreEvents = [
    { t: "14:08", day: "Today", type: "push", who: "diego.r", repo: "ashfall-game", branch: "main", text: "pushed 3 commits", detail: "c41f9e2 Frostreach: north gate blockout · 412 MB", tone: "accent", icon: "up" },
    { t: "13:27", day: "Today", type: "push", who: "aiko.tanaka", repo: "ashfall-art", branch: "main", text: "pushed 1 commit", detail: "a0e7712 Warden body rig fix · 1.8 GB", tone: "accent", icon: "up" },
    { t: "12:40", day: "Today", type: "unlock", who: "marta.k", repo: "ashfall-game", branch: "main", text: "force-unlocked Content/Core/DA_GameRules.uasset", detail: "owner was sam.o (suspended) · reason: owner offboarded", tone: "err", icon: "unlock" },
    { t: "12:02", day: "Today", type: "lock", who: "jonas.l", repo: "tools-pipeline", branch: "main", text: "locked exporters/blender/ember_fbx.py", detail: "", tone: "warn", icon: "lock" },
    { t: "11:15", day: "Today", type: "protect", who: "marta.k", repo: "ashfall-game", branch: "release/0.9", text: "protected branch release/0.9", detail: "PROTECT set; pushes blocked except service accounts until LEP", tone: "warn", icon: "shield" },
    { t: "10:40", day: "Today", type: "lock", who: "tomasz.w", repo: "ashfall-audio", branch: "main", text: "locked Wwise/Actor-Mixer Hierarchy/Creatures.wwu", detail: "Warden VO hookup", tone: "warn", icon: "lock" },
    { t: "18:22", day: "Yesterday", type: "push", who: "jonas.l", repo: "engine-fork", branch: "ember/5.6", text: "pushed 12 commits", detail: "Merge upstream 5.6.1 hotfix · 96 MB", tone: "accent", icon: "up" },
    { t: "16:30", day: "Yesterday", type: "lock", who: "aiko.tanaka", repo: "ashfall-art", branch: "main", text: "locked Characters/Warden/SK_Warden_Body.blend", detail: "Rig fix for cloth sim", tone: "warn", icon: "lock" },
    { t: "15:02", day: "Yesterday", type: "branch", who: "diego.r", repo: "ashfall-game", branch: "spike/old-terrain", text: "deleted branch spike/old-terrain", detail: "head 91ac3e0 · 0 open locks", tone: "err", icon: "branch" },
    { t: "10:40", day: "Yesterday", type: "branch", who: "priya.n", repo: "ashfall-game", branch: "feature/warden-ai", text: "created branch feature/warden-ai", detail: "from main @ 3d1f0ab", tone: "info", icon: "branch" },
  ];

  const services = [
    { name: "admin-svc", module: "admin", state: "running", version: "0.42.1", uptime: "6 d 4 h", p99: "29 ms", restarts: 0 },
    { name: "gateway-svc", module: "gateway", state: "running", version: "0.42.1", uptime: "6 d 4 h", p99: "38 ms", restarts: 0 },
    { name: "accounts-svc", module: "accounts", state: "running", version: "0.42.1", uptime: "6 d 4 h", p99: "21 ms", restarts: 0 },
    { name: "characters-svc", module: "characters", state: "running", version: "0.42.1", uptime: "6 d 4 h", p99: "17 ms", restarts: 0 },
    { name: "inventory-svc", module: "inventory", state: "running", version: "0.42.1", uptime: "6 d 4 h", p99: "24 ms", restarts: 0 },
    { name: "wallet-svc", module: "wallet", state: "down", version: "0.42.1", uptime: "—", p99: "—", restarts: 7, note: "connection refused · last ok 3 min ago" },
    { name: "friends-svc", module: "friends", state: "running", version: "0.42.1", uptime: "6 d 4 h", p99: "12 ms", restarts: 0 },
    { name: "groups-svc", module: "groups", state: "running", version: "0.42.1", uptime: "6 d 4 h", p99: "15 ms", restarts: 0 },
    { name: "party-svc", module: "party", state: "running", version: "0.42.1", uptime: "6 d 4 h", p99: "9 ms", restarts: 0 },
    { name: "notifications-svc", module: "notifications", state: "running", version: "0.42.1", uptime: "6 d 4 h", p99: "14 ms", restarts: 0 },
    { name: "mail-svc", module: "mail", state: "degraded", version: "0.42.1", uptime: "6 d 4 h", p99: "880 ms", restarts: 0 },
    { name: "storage-svc", module: "storage", state: "running", version: "0.42.1", uptime: "2 d 1 h", p99: "61 ms", restarts: 1 },
    { name: "match-svc", module: "match", state: "running", version: "0.42.1", uptime: "6 d 4 h", p99: "19 ms", restarts: 0 },
    { name: "rating-svc", module: "rating", state: "running", version: "0.42.1", uptime: "6 d 4 h", p99: "8 ms", restarts: 0 },
    { name: "leaderboard-svc", module: "leaderboard", state: "running", version: "0.42.1", uptime: "6 d 4 h", p99: "11 ms", restarts: 0 },
    { name: "config-svc", module: "config", state: "running", version: "0.42.1", uptime: "6 d 4 h", p99: "4 ms", restarts: 0 },
    { name: "scheduler-svc", module: "scheduler", state: "running", version: "0.42.1", uptime: "6 d 4 h", p99: "6 ms", restarts: 0 },
    { name: "audit-svc", module: "audit", state: "running", version: "0.42.1", uptime: "6 d 4 h", p99: "10 ms", restarts: 0 },
    { name: "apikeys-svc", module: "apikeys", state: "running", version: "0.42.1", uptime: "6 d 4 h", p99: "5 ms", restarts: 0 },
    { name: "lorehub-svc", module: "lorehub", state: "running", version: "0.1.0", uptime: "1 d 2 h", p99: "33 ms", restarts: 0 },
  ];

  const apiRoles = [
    { name: "game-server", scopes: ["match.report", "rating.write", "inventory.grant", "wallet.grant", "storage.write"], keys: 3 },
    { name: "ci-build", scopes: ["lorehub.presign", "lorehub.read", "config.read"], keys: 2 },
    { name: "analytics-export", scopes: ["audit.read", "wallet.ledger.read", "accounts.read"], keys: 1 },
    { name: "support-bot", scopes: ["accounts.read", "mail.send", "notifications.send"], keys: 1 },
  ];
  const apiKeys = [
    { id: "ak_9f2c", name: "dedicated-eu-west", role: "game-server", prefix: "swg_live_9f2c…", created: "2026-06-02", by: "marta.k", status: "active" },
    { id: "ak_31d0", name: "dedicated-us-east", role: "game-server", prefix: "swg_live_31d0…", created: "2026-06-02", by: "marta.k", status: "active" },
    { id: "ak_77e1", name: "dedicated-staging", role: "game-server", prefix: "swg_live_77e1…", created: "2026-08-14", by: "jonas.l", status: "active" },
    { id: "ak_c4a8", name: "horde-agents", role: "ci-build", prefix: "swg_live_c4a8…", created: "2026-10-22", by: "marta.k", status: "active" },
    { id: "ak_05bb", name: "nightly-cook", role: "ci-build", prefix: "swg_live_05bb…", created: "2026-03-19", by: "priya.n", status: "active" },
    { id: "ak_e2f7", name: "metabase", role: "analytics-export", prefix: "swg_live_e2f7…", created: "2026-01-11", by: "marta.k", status: "active" },
    { id: "ak_1a6d", name: "zendesk-bridge", role: "support-bot", prefix: "swg_live_1a6d…", created: "2025-12-04", by: "sam.o", status: "revoked" },
  ];

  const mail = [
    { id: "m-88213", to: "MiraVoss", template: "season_reward", subject: "Season 4 rewards", state: "pending", attempts: 0, next: "in 12 s", err: "" },
    { id: "m-88207", to: "kestrel", template: "season_reward", subject: "Season 4 rewards", state: "retrying", attempts: 3, next: "in 2 min", err: "mail provider unavailable: transient error (421): 4.7.0 Try again later" },
    { id: "m-88199", to: "NightOwl_77", template: "purchase_receipt", subject: "Your receipt #A-55102", state: "retrying", attempts: 2, next: "in 40 s", err: "mail provider unavailable: transient error (421): 4.7.0 Try again later" },
    { id: "m-88180", to: "Volkhv", template: "season_reward", subject: "Season 4 rewards", state: "parked", attempts: 5, next: "—", err: "550 5.1.1 Mailbox unavailable" },
    { id: "m-88172", to: "ash_and_ember", template: "ban_notice", subject: "Account action", state: "parked", attempts: 5, next: "—", err: "recipient banned · parked by policy" },
    { id: "m-88166", to: "guest-28be71f5", template: "welcome", subject: "Welcome to Ashfall", state: "sent", attempts: 1, next: "—", err: "" },
    { id: "m-88160", to: "aiko.tanaka", template: "playtest_invite", subject: "Playtest Fri 24 Oct", state: "sent", attempts: 1, next: "—", err: "" },
  ];

  const subs = [
    { id: "audit.lorehub-branch-pushed.v1", topic: "lorehub.branch.pushed", module: "audit", cursor: "1/18442/0", lag: "0", state: "active" },
    { id: "notifications.lorehub-resource-locked.v1", topic: "lorehub.resource.locked", module: "notifications", cursor: "1/9204/0", lag: "6", state: "active" },
    { id: "wallet.user-promoted.v1", topic: "user.promoted", module: "wallet", cursor: "1/40118/0", lag: "273", state: "active" },
    { id: "notifications.wallet-changed.v1", topic: "wallet.changed", module: "notifications", cursor: "1/88160/0", lag: "6", state: "active" },
    { id: "inventory.character-created.v1", topic: "character.created", module: "inventory", cursor: "1/12904/0", lag: "118", state: "paused", poison: { id: "a3f9c2d1", err: "bus: JSON codec error: missing field `class` at line 1 column 126", at: "Oct 22 09:41" } },
    { id: "leaderboard.match-finished.v1", topic: "match.finished", module: "leaderboard", cursor: "1/220418/0", lag: "0", state: "active" },
    { id: "storage.user-deleted.v1", topic: "user.deleted", module: "storage", cursor: "1/311/0", lag: "0", state: "active" },
  ];

  const audit = [
    { t: "12:40:02", actor: "system", topic: "user.registered", action: "registered", target: "user:28be71f5", detail: "guest-28be71f5 · guest" },
    { t: "11:15:20", actor: "marta.k", topic: "admin.action", action: "core.events.sub.pause", target: "subscription:inventory.character-created.v1", detail: "ok" },
    { t: "10:02:13", actor: "system", topic: "wallet.changed", action: "changed", target: "user:f6c4d097", detail: "+500 EMB · CS ticket #4471" },
    { t: "10:02:13", actor: "jonas.l", topic: "admin.action", action: "wallet.currency.grant", target: "user:f6c4d097", detail: "ok" },
    { t: "09:30:00", actor: "system", topic: "config.changed", action: "changed", target: "season4/enabled", detail: "update · rev 41" },
    { t: "09:30:00", actor: "jonas.l", topic: "admin.action", action: "config.setting.edit", target: "—", detail: "ok" },
    { t: "08:51:36", actor: "marta.k", topic: "admin.action", action: "apikeys.key.create", target: "—", detail: "ok" },
    { t: "08:12:09", actor: "aiko.tanaka", topic: "admin.action", action: "login-succeeded", target: "user:aiko.tanaka", detail: "ip:203.0.113.24" },
  ];

  const ledger = [
    { t: "2026-10-22 14:02", who: "MiraVoss", cur: "EMB", amt: -1200, bal: 91300, reason: "CS ticket #4476 · duplicate grant reversed", ref: uuid("ledger:1") },
    { t: "2026-10-22 13:40", who: "NightOwl_77", cur: "GLD", amt: 340, bal: 3120, reason: "CS ticket #4479 · ranked reward not delivered", ref: uuid("ledger:2") },
    { t: "2026-10-22 10:02", who: "MiraVoss", cur: "EMB", amt: 500, bal: 92500, reason: "CS ticket #4471", ref: uuid("ledger:3") },
    { t: "2026-10-22 09:41", who: "kestrel", cur: "TOK", amt: -1, bal: 2, reason: "CS ticket #4483 · token granted twice", ref: uuid("ledger:4") },
    { t: "2026-10-21 22:19", who: "Volkhv", cur: "GLD", amt: 120, bal: 1310, reason: "CS ticket #4485 · Ashgate reward not delivered", ref: uuid("ledger:5") },
    { t: "2026-10-21 20:05", who: "ash_and_ember", cur: "EMB", amt: -18400, bal: 0, reason: "chargeback", ref: uuid("ledger:6") },
    { t: "2026-10-21 18:30", who: "aiko.tanaka", cur: "EMB", amt: 10000, bal: 12400, reason: "playtest budget", ref: uuid("ledger:7") },
  ];

  const currencies = [
    { code: "EMB", name: "Embers", kind: "premium", decimals: 0, supply: "41.8 M", holders: "182 k", cap: "—" },
    { code: "GLD", name: "Gold", kind: "soft", decimals: 0, supply: "903 M", holders: "211 k", cap: "—" },
    { code: "TOK", name: "Reroll tokens", kind: "event", decimals: 0, supply: "2.1 M", holders: "64 k", cap: "999 / user" },
  ];

  const schedules = [
    { id: "daily.leaderboard_reset", every: "every 24 h", next: "tomorrow 07:00", lastAt: "07:00" },
    { id: "season4.rewards", every: "every 24 h", next: "—", lastAt: "12:00" },
    { id: "lorehub.billing_snapshot", every: "every 1 h", next: "15:00", lastAt: "14:00" },
    { id: "storage.gc", every: "every 24 h", next: "tomorrow 03:30", lastAt: "03:30" },
    { id: "accounts.purge_deleted", every: "every 24 h", next: "tomorrow 04:00", lastAt: "04:00" },
    { id: "weekend.xp_boost", every: "every 168 h", next: "Fri 18:00", lastAt: "Fri 18:00" },
  ];
  const fires = [
    { at: "14:00:00", id: "lorehub.billing_snapshot" },
    { at: "13:00:00", id: "lorehub.billing_snapshot" },
    { at: "12:00:00", id: "season4.rewards" },
    { at: "07:00:00", id: "daily.leaderboard_reset" },
    { at: "04:00:00", id: "accounts.purge_deleted" },
    { at: "03:30:00", id: "storage.gc" },
  ];

  const vocabulary = {
    types: [
      { name: "feature", desc: "The capability does not exist at all.", pos: 1, items: 41, archived: false },
      { name: "bug", desc: "The code contradicts its contract, documentation or intent.", pos: 2, items: 36, archived: false },
      { name: "limit", desc: "As designed and visible; changing it needs a design decision.", pos: 3, items: 12, archived: false },
      { name: "perf", desc: "Correct but too costly.", pos: 4, items: 5, archived: false },
      { name: "test-gap", desc: "Presumed right, but no test would fail if it broke.", pos: 5, items: 18, archived: false },
      { name: "debt", desc: "No user-visible effect.", pos: 6, items: 22, archived: false },
      { name: "chore", desc: "Release, site, store page, repository housekeeping.", pos: 7, items: 7, archived: false },
      { name: "content", desc: "Game data and authoring.", pos: 8, items: 3, archived: false },
      { name: "investigation", desc: "Replaced by the unconfirmed flag.", pos: 9, items: 2, archived: true },
      { name: "spike", desc: "Never used.", pos: 10, items: 0, archived: true },
    ],
    flags: [
      { name: "security", desc: "A security aspect; cuts across types.", pos: 1, items: 9, archived: false },
      { name: "unconfirmed", desc: "An unconfirmed lead; replaces investigation.", pos: 2, items: 14, archived: false },
      { name: "flaky", desc: "Folded into test-gap.", pos: 3, items: 4, archived: true },
    ],
    priorities: [
      { name: "now", desc: "", pos: 1, items: 11, archived: false },
      { name: "next", desc: "", pos: 2, items: 27, archived: false },
      { name: "later", desc: "With a decision record, replaces Deferred.", pos: 3, items: 40, archived: false },
      { name: "someday", desc: "Merged into later.", pos: 4, items: 0, archived: true },
    ],
    caps: { types: 64, flags: 64, priorities: 16 },
  };

  const config = [
    { key: "season4.enabled", type: "bool", value: "true", rev: 41, by: "jonas.l", at: "09:30" },
    { key: "match.max_party_size", type: "int", value: "4", rev: 12, by: "marta.k", at: "Oct 03" },
    { key: "store.featured_rotation", type: "json", value: "[\"frost_warden\",\"ash_blade\"]", rev: 88, by: "diego.r", at: "Oct 21" },
    { key: "storage.save_quota_mb", type: "int", value: "64", rev: 3, by: "marta.k", at: "Sep 11" },
    { key: "xp.weekend_multiplier", type: "float", value: "1.5", rev: 9, by: "scheduler", at: "Oct 17" },
    { key: "motd.text", type: "string", value: "Season 4: Frostreach is live!", rev: 22, by: "aiko.tanaka", at: "12:01" },
    { key: "lorehub.max_lock_age_days", type: "int", value: "14", rev: 2, by: "marta.k", at: "Oct 20" },
  ];

  const billing = {
    months: ["May", "Jun", "Jul", "Aug", "Sep", "Oct"],
    seats: [5, 6, 6, 7, 8, 8],
    tb: [6.2, 7.4, 8.9, 10.6, 12.1, 13.29],
    storeTB: 13.29,
    volumeTB: 20,
  };

  const byId = Object.fromEntries(users.map(u => [u.id, u]));
  const now = "2026-10-22";
  const stamp = (day, i) => `${day}T${String(8 + i * 5 % (day < now ? 12 : 6)).padStart(2, "0")}:${String(i * 17 % 60).padStart(2, "0")}:${String(i * 29 % 60).padStart(2, "0")}Z`;
  const addDays = (day, n) => new Date(Date.parse(day + "T00:00:00Z") + n * 86400000).toISOString().slice(0, 10);

  const characterNames = {
    "aiko.tanaka": [["Yuki", "warden"], ["Hoshi", "ashcaller"], ["Tsubaki", "ranger"]],
    "marta.k": [["Wren", "novice"]],
    "jonas.l": [["Fjell", "warden"], ["Saga", "novice"]],
    "diego.r": [["Brasa", "ashcaller"], ["Lucero", "ranger"], ["Niebla", "novice"], ["Toro", "warden"]],
    "tomasz.w": [["Kruk", "novice"]],
    "sam.o": [["Odun", "ranger"]],
    "NightOwl_77": [["Nyx", "ashcaller"], ["Hollow", "warden"], ["Vesper", "ranger"], ["Moth", "novice"], ["Strix", "ashcaller"]],
    "kestrel": [["Talon", "ranger"], ["Kite", "novice"]],
    "ash_and_ember": [["Cinder", "ashcaller"], ["Soot", "novice"], ["Ashling", "warden"]],
    "MiraVoss": [["Mira", "warden"], ["Zora", "ashcaller"], ["Lys", "ranger"], ["Iskra", "ashcaller"], ["Vila", "novice"], ["Dziewanna", "ranger"]],
    "guest-28be71f5": [["Wanderer", "novice"]],
    "Volkhv": [["Perun", "warden"], ["Mokosh", "novice"]],
  };
  const characters = [];
  users.forEach(u => (characterNames[u.handle] || []).forEach(([name, cls], k) => {
    const i = characters.length;
    characters.push({ id: uuid("character:" + u.handle + ":" + name), user_id: u.id, name, class: cls, created_at: stamp(addDays(u.created, (k + 1) * 9) < now ? addDays(u.created, (k + 1) * 9) : now, i) });
  }));

  const items = [
    { id: "coin", name: "Coin", kind: "currency" },
    { id: "starter_sword", name: "Starter Sword", kind: "weapon" },
    { id: "health_potion", name: "Health Potion", kind: "consumable" },
    { id: "mana_potion", name: "Mana Potion", kind: "consumable" },
    { id: "frost_blade", name: "Frost Blade", kind: "weapon" },
    { id: "iron_shield", name: "Iron Shield", kind: "armor" },
    { id: "leather_cap", name: "Leather Cap", kind: "armor" },
    { id: "ember_shard", name: "Ember Shard", kind: "material" },
    { id: "iron_ore", name: "Iron Ore", kind: "material" },
    { id: "warden_banner", name: "Warden Banner", kind: "cosmetic" },
    { id: "frost_warden_skin", name: "Frost Warden Skin", kind: "cosmetic" },
    { id: "reroll_token", name: "Reroll Token", kind: "currency" },
  ];
  const itemById = Object.fromEntries(items.map(it => [it.id, it]));
  const holdings = [];
  const hold = (owner_type, owner_id, item_id, quantity) => { if (quantity > 0) holdings.push({ owner_type, owner_id, item_id, item_name: itemById[item_id].name, quantity }); };
  const extras = ["iron_shield", "mana_potion", "ember_shard", "frost_blade", "leather_cap", "iron_ore"];
  characters.forEach((c, i) => {
    hold("character", c.id, "coin", 10 + i * 37 % 900);
    hold("character", c.id, "starter_sword", 1);
    hold("character", c.id, "health_potion", i * 3 % 7);
    hold("character", c.id, extras[i % 6], extras[i % 6].endsWith("_ore") || extras[i % 6] === "ember_shard" ? 1 + i * 13 % 400 : 1);
    if (i % 2) hold("character", c.id, extras[(i + 3) % 6], extras[(i + 3) % 6].endsWith("_ore") || extras[(i + 3) % 6] === "ember_shard" ? 1 + i * 7 % 250 : 1);
  });
  users.forEach((u, i) => {
    if (u.kind === "staff") hold("user", u.id, "warden_banner", 1);
    if (i % 3 === 0) hold("user", u.id, "frost_warden_skin", 1);
    hold("user", u.id, "reroll_token", i * 5 % 4);
  });

  const groupSeed = [
    ["Frostreach Playtesters", "request", "aiko.tanaka", "2025-04-02", [["aiko.tanaka", "member", "admin", "2025-04-02"], ["jonas.l", "member", "member", "2025-04-03"], ["Volkhv", "member", "member", "2025-10-20"], ["MiraVoss", "member", "admin", "2025-12-05"], ["NightOwl_77", "member", "member", "2026-02-12"], ["kestrel", "requested", "", "2026-10-21"], ["guest-28be71f5", "requested", "", "2026-10-22"]]],
    ["Emberline Staff", "invite", "marta.k", "2025-03-11", [["marta.k", "member", "admin", "2025-03-11"], ["aiko.tanaka", "member", "member", "2025-03-12"], ["jonas.l", "member", "member", "2025-03-12"], ["diego.r", "member", "member", "2025-03-14"], ["priya.n", "member", "member", "2025-03-14"], ["tomasz.w", "member", "member", "2025-05-07"], ["sam.o", "member", "member", "2025-07-31"], ["elena.p", "invited", "", "2026-10-02"]]],
    ["Night Watch", "open", "NightOwl_77", "2026-02-20", [["NightOwl_77", "member", "admin", "2026-02-20"], ["MiraVoss", "member", "member", "2026-03-01"], ["Volkhv", "member", "member", "2026-03-02"], ["kestrel", "member", "member", "2026-04-20"]]],
    ["Kestrel's Flight", "request", "kestrel", "2026-05-01", [["kestrel", "member", "admin", "2026-05-01"], ["NightOwl_77", "requested", "", "2026-10-14"]]],
    ["Ashborn", "invite", "ash_and_ember", "2026-02-10", [["ash_and_ember", "member", "admin", "2026-02-10"], ["Volkhv", "invited", "", "2026-09-28"], ["MiraVoss", "invited", "", "2026-10-05"]]],
    ["Voss Trading Co", "request", "MiraVoss", "2025-12-20", [["MiraVoss", "member", "admin", "2025-12-20"], ["Volkhv", "member", "admin", "2025-12-21"], ["NightOwl_77", "member", "member", "2026-02-09"], ["kestrel", "requested", "", "2026-10-08"], ["guest-28be71f5", "requested", "", "2026-10-22"]]],
    ["Slavic Myth Club", "open", "Volkhv", "2025-11-01", [["Volkhv", "member", "admin", "2025-11-01"], ["tomasz.w", "member", "member", "2025-11-04"], ["marta.k", "member", "member", "2025-11-05"], ["MiraVoss", "member", "member", "2025-12-03"]]],
    ["Lore Reviewers", "invite", "jonas.l", "2025-02-01", [["jonas.l", "member", "admin", "2025-02-01"], ["diego.r", "member", "member", "2025-02-02"], ["priya.n", "member", "member", "2025-02-15"], ["aiko.tanaka", "member", "admin", "2025-03-12"], ["elena.p", "invited", "", "2026-09-26"]]],
    ["Weekend Raiders", "open", "diego.r", "2025-06-14", [["diego.r", "member", "admin", "2025-06-14"], ["ash_and_ember", "member", "member", "2026-01-30"], ["NightOwl_77", "member", "member", "2026-02-14"], ["kestrel", "member", "member", "2026-04-18"]]],
    ["Polish Players", "open", "tomasz.w", "2025-06-01", [["tomasz.w", "member", "admin", "2025-06-01"], ["marta.k", "member", "member", "2025-06-02"], ["MiraVoss", "member", "member", "2025-12-02"]]],
  ];
  const groups = [], memberships = [];
  groupSeed.forEach(([name, join_policy, creator, day, members], gi) => {
    const id = uuid("group:" + name);
    groups.push({ id, name, join_policy, creator_id: byHandle[creator].id, created_at: stamp(day, gi) });
    members.forEach(([h, state, role, d], mi) => memberships.push({ group_id: id, user_id: byHandle[h].id, state, role, created_at: h === creator ? stamp(day, gi) : stamp(d, gi + mi + 1) }));
  });

  // authz: resource kinds modules declare, their roles, global roles and grants (the built Access control page).
  const authz = [
    { kind: "group", owner: "groups", creator: "admin", revision: 4, actions: ["view", "invite", "kick", "edit", "delete"],
      roles: [
        { name: "owner", actions: ["view", "invite", "kick", "edit", "delete"], full: true, holders: 3 },
        { name: "admin", actions: ["view", "invite", "kick", "edit"], holders: 3 },
        { name: "member", actions: ["view"], holders: 5 },
      ],
      global: [{ user: "aiko.tanaka", role: "owner" }, { user: "marta.k", role: "admin" }, { client: "svc-moderation", role: "admin" }],
      grants: [
        { resource: "2c9e41d0-weekend-raiders", user: "diego.r", role: "admin" },
        { resource: "2c9e41d0-weekend-raiders", user: "kestrel", role: "member" },
        { resource: "8a07b6f3-polish-players", user: "tomasz.w", role: "admin" },
        { resource: "8a07b6f3-polish-players", client: "svc-moderation", role: "member" },
      ] },
    { kind: "repo", owner: "lorehub", creator: "maintainer", revision: 1, actions: ["read", "write", "lock", "admin"],
      roles: [
        { name: "maintainer", actions: ["read", "write", "lock", "admin"], full: true, holders: 2 },
        { name: "writer", actions: ["read", "write", "lock"], holders: 4 },
        { name: "reader", actions: ["read"], holders: 6 },
      ],
      global: [{ user: "aiko.tanaka", role: "maintainer" }],
      grants: [
        { resource: "emberline-main", user: "diego.r", role: "writer" },
        { resource: "emberline-main", user: "marta.k", role: "reader" },
      ] },
  ];

  return { authz, users, byHandle, byId, characters, items, holdings, groups, memberships, repos, locks, branches, roles, actions, overrides, loreEvents, services, apiRoles, apiKeys, mail, subs, audit, ledger, currencies, schedules, fires, config, vocabulary, billing };
})();

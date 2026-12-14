window.PAGES = window.PAGES || {};
(() => {
  const { icon, esc, panel, table, kpi, frag, badge, status, userCell, timeline, props, rowMenuBtn } = UI;
  const D = DATA;
  const P = window.PAGES;

  P.boot = name => REG.mount(P[name].meta, P[name].render);
  const head = (title, sub, actions = "") => `<div class="page-head"><div><h1>${title}</h1>${sub ? `<div class="sub">${sub}</div>` : ""}</div><div class="page-actions">${actions}</div></div>`;
  P.head = head;
  P.actor = a => D.byHandle[a] ? userCell(a) : `<span class="tag">${esc(a)}</span>`;

  // ---------- shared confirmations used by contributed actions ----------
  P.suspend = (h = P.currentUser?.handle) => UI.confirm({
    c: { module: "accounts", point: "entity.user.row_action", prim: "ConfirmAction" },
    title: `Suspend ${h}?`, tone: "warn", icon: "ban",
    body: "The user is signed out everywhere and cannot sign in until reinstated. Game data is kept.",
    impact: [["Active sessions", "2 (revoked now)"], ["LoreHub access", D.byHandle[h]?.loreRole ? "blocked; still counted as a seat" : "none"], ["Agents covered", D.users.filter(a => a.parent === h).length ? `${D.users.filter(a => a.parent === h).length} agents are suspended with it` : "none"], ["Reversible", "yes — Enable"]],
    reason: "e.g. offboarding, chargeback, CS ticket #", confirm: "Suspend", done: `${h} suspended`,
  });
  P.enable = (h = P.currentUser?.handle) => { const u = D.byHandle[h]; const covered = D.users.filter(a => a.parent === h && a.suspendedBy === "parent"); return UI.confirm({
    c: { module: "accounts", point: "entity.user.row_action", prim: "ConfirmAction" },
    title: `Enable ${h}?`, tone: "info", icon: "check",
    body: u?.parent ? "The agent can be issued sessions again. If its parent is suspended it stays suspended until the parent is enabled." : "The user can sign in again. Game data was kept while suspended.",
    impact: [["Status", `${status("suspended")} → ${status("active")}`], ["Suspended by", u?.suspendedBy === "parent" ? "parent" : "operator"], ...(u?.kind === "agent" ? [] : [["Agents covered", covered.length ? `${covered.length} become active again` : "none"]])],
    reason: "e.g. appeal accepted, CS ticket #", confirm: "Enable", done: `${h} enabled`,
  }); };
  P.deleteAccount = h => UI.confirm({
    c: { module: "accounts", point: "entity.user.row_action", prim: "ConfirmAction" },
    title: `Delete account ${h}?`, body: "Starts the deletion saga: every module purges its data for this user (accounts.deleted). This cannot be undone.",
    impact: [["Modules that purge", "11"], ["Cloud saves", "3 slots · 41 MB"], ["Wallet balance", "unknown (wallet unavailable)"]],
    reason: "GDPR request id", typeToConfirm: h, confirm: "Delete account", done: "Deletion saga started",
  });
  P.revokeAllSessions = h => UI.confirm({
    c: { module: "accounts", point: "entity.user.tab", prim: "ConfirmAction" },
    title: `Revoke all sessions of ${h}?`, body: "The user is signed out on every device and must log in again.",
    impact: [["Active sessions", `${sessions.length}`]], confirm: "Revoke all", done: "All sessions revoked",
  });
  P.grantItem = (h = P.currentUser?.handle) => {
    const u = D.byHandle[h];
    const chars = D.characters.filter(c => c.user_id === u.id).map(c => c.id);
    UI.modal(`${frag({ module: "inventory", point: "entity.user.header_action", prim: "Form" }, `<div class="modal-head"><div class="modal-icon ok">${icon("gift")}</div><div><h2>Grant item</h2></div></div><div class="modal-body">${UI.form({ actions: false, fields: [
      { label: "Character", type: "select", typeName: "ref Character", options: chars, value: chars[0] },
      { label: "Item", type: "select", typeName: "ref Item", options: D.items.map(it => it.id), value: D.items[0].id },
      { label: "Quantity", required: true, value: "1", help: "1 to 1000000, added to the character's stack" },
      { label: "Request id", mono: true, disabled: true, value: "0c5e9a1e-3b7d-4f60-9a52-6d1f0b7c2e84" },
    ] })}</div>`, { left: true })}<div class="modal-foot"><button class="btn" onclick="UI.closeModal()">Cancel</button><button class="btn primary" onclick="const m=document.querySelector('.modal');const n=m.querySelector('input:not([disabled])').value||'1';const it=m.querySelectorAll('select')[1].value;UI.closeModal();UI.toast('Granted '+n+' × '+it)">Grant</button></div>`);
  };
  P.revokeItem = key => {
    const [ot, oid, iid] = key.split("|");
    const h = D.holdings.find(x => x.owner_type === ot && x.owner_id === oid && x.item_id === iid);
    UI.confirm({
      c: { module: "inventory", point: "entity.user.row_action", prim: "ConfirmAction" },
      title: `Revoke ${h.item_name}?`, body: "The whole stack is removed from its owner.",
      impact: [["Item", `<span class="mono">${esc(iid)}</span>`], ["Quantity", h.quantity.toLocaleString("en-US")], ["Owner", ot === "user" ? "user" : esc(P.charById[oid].name)]],
      confirm: "Revoke", done: "Item revoked",
    });
  };
  UI.defineMenu("holding", key => [{ c: { module: "inventory", point: "entity.user.row_action", prim: "MenuAction" }, label: "inventory", items: [
    { label: "Revoke item…", icon: "trash", run: `PAGES.revokeItem('${key}')` },
  ] }]);
  P.removeFriend = friend => {
    const me = P.currentUser?.handle || "this user";
    UI.confirm({
      c: { module: "friends", point: "entity.user.row_action", prim: "ConfirmAction" },
      title: "Remove friend", icon: "trash",
      body: `End the friendship between ${esc(me)} and ${esc(friend)}?`,
      reason: "Reason (optional)",
      confirm: "Remove", done: `${me} and ${friend} are no longer friends`,
    });
  };
  UI.defineMenu("friendship", key => [{ c: { module: "friends", point: "entity.user.row_action", prim: "MenuAction" }, label: "friends", items: [
    { label: "Remove friend…", icon: "trash", run: `PAGES.removeFriend('${key}')` },
  ] }]);
  P.releaseAll = h => {
    const mine = D.locks.filter(l => l.owner === h);
    UI.confirm({
      c: { module: "lorehub", point: "entity.user.row_action", prim: "ConfirmAction" },
      title: `Release all ${mine.length} locks held by ${h}?`, icon: "unlock",
      body: "Each lock is force-unlocked on its repository. The owner's local edits to those files are not lost, but they may conflict on their next push.",
      impact: mine.map(l => [l.repo, `<span class="mono">${esc(l.file.split("/").pop())}</span>`]),
      reason: "e.g. owner offboarded", confirm: `Force unlock ${mine.length}`, done: `${mine.length} locks released`,
    });
  };

  // ---------- dashboard ----------
  P.dashboard = {
    meta: { nav: "dashboard", crumbs: [["Dashboard"]] },
    render: () => {
      const tiles = REG.tiles.map(t => kpi({ ...t, c: { module: t.module, point: "dashboard.tile", prim: "KpiTile" } })).join("");
      const attention = panel({
        c: { module: "portal", point: "dashboard.attention (host)", prim: "AttentionList" }, title: "Needs attention", meta: `${REG.attention.length} items from ${new Set(REG.attention.map(a => a.module)).size} modules`, flush: true, noForce: true,
        body: REG.attention.map(a => frag({ module: a.module, point: "dashboard.attention", prim: "AttentionItem" }, `<div class="pop-row" style="align-items:center"><span class="modal-icon ${a.tone === "err" ? "danger" : "warn"}" style="width:28px;height:28px">${icon(a.icon)}</span><div class="grow"><div class="t">${esc(a.title)}</div><div class="d">${esc(a.text)}</div></div><a class="btn sm" href="${a.href}">${esc(a.action)}</a></div>`)).join(""),
      });
      const activity = panel({
        c: { module: "audit", point: "dashboard.panel", prim: "Timeline" }, title: "Recent operator activity", meta: "audit", flush: true,
        tools: `<a class="btn sm ghost" href="audit.html">Audit log ${icon("right")}</a>`,
        body: timeline(D.audit.filter(a => a.topic === "admin.action").slice(0, 7).map(a => ({ t: a.t.slice(0, 5), html: `${P.actor(a.actor)} <span class="mono">${esc(a.action)}</span>`, meta: a.target === "—" ? esc(a.detail) : `${esc(a.target)} · ${esc(a.detail)}`, icon: a.action.startsWith("wallet.") ? "coins" : a.action.startsWith("core.events.") ? "zap" : a.action.startsWith("login-") || a.action === "logout" ? "user" : "activity", tone: /^(failed|unknown|rejected):/.test(a.detail) || a.action === "login-locked" ? "err" : "" }))),
      });
      const svcs = D.services;
      const health = panel({
        c: { module: "portal", point: "dashboard.health", prim: "ServiceStatus" }, title: "Service health", meta: `${svcs.filter(s => s.state === "running").length}/${svcs.length} healthy · probed every 10 s`, flush: true, noForce: true,
        tools: `<span class="muted hide-tablet" style="font-size:11.5px">last 4 h</span><span class="muted" style="font-size:11.5px;width:64px;text-align:right">p99</span>`,
        body: `<div class="grid g-2" style="gap:0">${[svcs.slice(0, 10), svcs.slice(10)].map(c => `<div style="border-right:1px solid var(--border)">${UI.services(c)}</div>`).join("")}</div>`,
      });
      return head("Dashboard", "emberline-prod · Swarog 0.1.0", `<div class="seg"><button>1 h</button><button class="on">24 h</button><button>7 d</button></div><button class="btn">${icon("refresh")} Refresh</button>`) +
        `<div class="grid g-tiles" style="margin-bottom:12px">${tiles}</div>` +
        `<div class="grid g-21" style="margin-bottom:12px">${attention}${activity}</div>` +
        `<div id="health">${health}</div>`;
    },
  };

  // ---------- users list ----------
  const listCols = [
    { label: "User" }, { label: "Kind" }, { label: "Status" }, { label: "Identities" },
    { label: "Characters", num: true, c: { module: "characters", point: "entity.user.list_column", prim: "Column" } },
    { label: "LoreHub role", c: { module: "lorehub", point: "entity.user.list_column", prim: "Column" } },
    { label: "Embers", num: true, c: { module: "wallet", point: "entity.user.list_column", prim: "Column" } },
    { label: "Last seen", sorted: "desc" }, { label: "Created" },
  ];
  P.users = {
    meta: { nav: "users", crumbs: [["Users", "users.html"], ["Users"]] },
    render: () => {
      const cols = listCols.map(c => c.c ? { ...c, label: c.label } : c);
      const rows = D.users.map(u => ({
        href: `user.html?u=${u.handle}`,
        cells: [
          `<span class="user-cell">${UI.avatar(u)}<span><a href="user.html?u=${u.handle}" style="color:var(--text);font-weight:500">${esc(u.handle)}</a>${u.kind === "staff" ? ` <span class="muted">${esc(u.name)}</span>` : ""}</span></span>`,
          badge(u.kind, u.kind === "staff" ? "accent" : "", true),
          status(u.status),
          u.providers.map(p => `<span class="tag">${p}</span>`).join(" "),
          D.characters.filter(c => c.user_id === u.id).length,
          u.loreRole ? badge(u.loreRole, "", true) : `<span class="muted">—</span>`,
          `<span class="muted" title="wallet module unavailable">${icon("alert")}</span>`,
          `<span class="dim">${u.lastSeen}</span>`,
          `<span class="muted">${u.created}</span>`,
        ],
      }));
      const tbl = table({
        cols, rows, selectable: true, searchPlaceholder: "Handle, name, email or user id", searchWidth: 280,
        filters: [{ k: "Kind", v: "any" }, { k: "Status", v: "any" }, { k: "Provider", v: "any" }],
        rowMenu: r => rowMenuBtn("user", r.href.split("=")[1]),
        total: "214,903 accounts · showing 1–14", page: "1 / 15,351",
      });
      return head("Users", "Staff and users share one account space; LoreHub access is a role on the account.") +
        panel({ c: { module: "accounts", point: "page", prim: "DataTable" }, flush: true, body: tbl, cls: "users-table",
          banner: `<div class="banner warn" data-module="wallet">${icon("alert")} Embers column unavailable — wallet module did not answer. Other columns are live.<button class="btn sm" onclick="UI.retry(this)">${icon("refresh")} Retry</button></div>` });
    },
  };
  P.users.meta.after = () => {
    const ths = document.querySelectorAll(".users-table thead th");
    listCols.forEach((c, i) => { if (c.c) { const th = ths[i + 1]; th.innerHTML = frag(c.c, `<span>${th.innerHTML}</span>`, { inline: true }); } });
  };

  // ---------- user detail ----------
  const tabRender = {};
  const sessions = [["Windows · Ashfall client 0.9.214", "83.4.112.9", "today 08:12", "in 6 h"], ["Admin portal · Chrome", "83.4.112.9", "today 08:12", "in 11 h"]];

  tabRender.profile = u => `<div class="grid g-2">
    ${panel({ c: { module: "accounts", point: "entity.user.tab", prim: "PropertyList" }, title: "Profile", body: props([["User id", `<span class="mono">${u.id}</span> ${UI.ref("user", u.id)}`], ["Handle", esc(u.handle)], ["Display name", esc(u.name)], ["Kind", badge(u.kind, u.kind === "staff" ? "accent" : "", true)], ["Status", status(u.status) + (u.status === "suspended" ? ` <span class="muted">by ${u.suspendedBy === "parent" ? "parent" + (u.suspendedNote ? " (" + esc(u.suspendedNote) + ")" : "") : "operator"}</span>` : "")], ...(u.parent ? [["Agent of", userCell(u.parent)]] : []), ["Created", u.created], ["Last seen", u.lastSeen]]) })}
    ${panel({ c: { module: "accounts", point: "entity.user.tab", prim: "DataTable" }, title: "Linked identities", meta: `${u.providers.length}`, flush: true,
      body: table({ pager: false, cols: [{ label: "Provider" }, { label: "Subject" }, { label: "Linked" }, { label: "Last used" }], rows: u.providers.map((p, i) => [`<span class="tag">${p}</span>`, `<span class="mono">${p === "google" ? "1094…" + u.id.slice(0, 4) : p === "epic" ? "epic|" + u.id.slice(2, 8) : u.id}</span>`, u.created, i ? "3 d ago" : u.lastSeen]) }) })}
    ${panel({ c: { module: "accounts", point: "entity.user.tab", prim: "DataTable" }, title: "Active sessions", meta: "2", flush: true, tools: `<button class="btn sm danger-ghost" onclick="PAGES.revokeAllSessions('${esc(u.handle)}')">Revoke all</button>`,
      body: table({ pager: false, cols: [{ label: "Client" }, { label: "IP" }, { label: "Started" }, { label: "Expires" }, { label: "" }], rows: sessions.map(s => [...s.map(x => esc(x)), `<button class="btn sm ghost" onclick="UI.toast('Session revoked')">Revoke</button>`]) }) })}
  </div>`;
  tabRender.agents = u => {
    const list = D.users.filter(a => a.parent === u.handle);
    return panel({ c: { module: "accounts", point: "entity.user.tab", prim: "DataTable" }, title: "Agents", meta: `${list.length} of 32 · flat, owned by ${esc(u.handle)}`, flush: true,
      tools: `<button class="btn sm" onclick="UI.toast('Create agent…','info')">${icon("plus")} Create agent…</button>`,
      emptyTitle: "No agents", emptyDetail: "This user has not created an agent account.",
      body: table({ pager: false, cols: [{ label: "Agent" }, { label: "Handle" }, { label: "Created" }, { label: "Status" }, { label: "" }],
        rows: list.map(a => ({ id: a.handle, href: `user.html?u=${a.handle}`, cells: [esc(a.name), `<span class="mono">${esc(a.handle)}</span>`, a.created,
          status(a.status) + (a.status === "suspended" ? ` <span class="muted">${a.suspendedBy === "parent" ? "parent" : "operator"}${u.status === "suspended" ? " (parent suspended)" : ""}</span>` : ""),
          `<a href="user.html?u=${a.handle}">Open user</a>`] })) }) });
  };
  tabRender.characters = u => {
    const list = D.characters.filter(c => c.user_id === u.id);
    return panel({ c: { module: "characters", point: "entity.user.tab", prim: "DataTable" }, title: "Characters", meta: P.plural(list.length, "character", "characters"), flush: true,
      emptyTitle: "No characters", emptyDetail: "This user has not created a character.",
      body: table({ pager: false, cols: [{ label: "Name" }, { label: "Class" }, { label: "Created" }, { label: "Character id" }],
        rows: list.map(c => ({ id: c.id, cells: [esc(c.name), P.classTag(c.class), P.when(c.created_at), `<span class="mono muted">${c.id}</span>`] })) }) });
  };
  tabRender.wallet = () => `<div class="grid g-tiles" style="margin-bottom:12px">${["Embers (EMB)", "Gold (GLD)", "Reroll tokens (TOK)"].map(l => kpi({ c: { module: "wallet", point: "entity.user.tab", prim: "KpiTile" }, label: l, value: "—", state: "error" })).join("")}</div>` +
    panel({ c: { module: "wallet", point: "entity.user.tab", prim: "DataTable" }, title: "Transactions", state: "error" });
  tabRender.inventory = u => {
    const mine = D.characters.filter(c => c.user_id === u.id).map(c => c.id);
    const all = D.holdings.filter(h => (h.owner_type === "user" && h.owner_id === u.id) || (h.owner_type === "character" && mine.includes(h.owner_id)));
    const kinds = [...new Set(all.map(h => P.itemById[h.item_id].kind))].sort();
    const list = all.filter(h => !P.holdKind || P.itemById[h.item_id].kind === P.holdKind);
    const owner = h => h.owner_type === "user" ? `<span class="mono">user</span>` : `<span class="mono">${esc(P.charById[h.owner_id].name)}</span>`;
    return panel({ c: { module: "inventory", point: "entity.user.tab", prim: "DataTable" }, title: "Inventory", meta: `user ${u.id.slice(0, 8)} and ${P.plural(mine.length, "character", "characters")}`, flush: true,
      tools: `<button class="btn sm" onclick="PAGES.grantItem('${esc(u.handle)}')">${icon("gift")} Grant item</button>`,
      emptyTitle: "No items", emptyDetail: "Neither the user nor their characters hold anything.",
      body: table({ searchPlaceholder: "Item id or name", filters: [P.pick("holdKind", "Kind", kinds, P.holdKind)],
        cols: [{ label: "Owner" }, { label: "Item id" }, { label: "Name" }, { label: "Kind" }, { label: "Quantity", num: true }],
        rows: list.map(h => [owner(h), `<span class="mono">${h.item_id}</span>`, esc(h.item_name), P.classTag(P.itemById[h.item_id].kind), h.quantity.toLocaleString("en-US")]),
        rowMenu: (r, i) => rowMenuBtn("holding", `${list[i].owner_type}|${list[i].owner_id}|${list[i].item_id}`),
        total: P.plural(list.length, "holding", "holdings"), page: "1 / 1" }) });
  };
  P.friendRows = [["jonas.l", "accepted", "2025-03-14"], ["MiraVoss", "accepted", "2026-02-01"], ["NightOwl_77", "accepted", "2026-05-22"], ["kestrel", "pending (outgoing)", "2026-10-21"], ["diego.r", "accepted", "2025-03-11"]];
  tabRender.friends = () => panel({ c: { module: "friends", point: "entity.user.tab", prim: "DataTable" }, title: "Friends", meta: "12 · 1 pending", flush: true,
    body: table({ cols: [{ label: "User" }, { label: "State" }, { label: "Since" }], rows: P.friendRows.map(r => [userCell(r[0]), r[1].startsWith("pending") ? badge(r[1], "info") : badge(r[1], "ok"), r[2]]), rowMenu: (r, i) => P.friendRows[i][1].startsWith("pending") ? "" : rowMenuBtn("friendship", P.friendRows[i][0]), total: "12 friends", page: "1 / 1" }) });
  tabRender.groups = u => {
    const list = D.memberships.filter(m => m.user_id === u.id);
    return panel({ c: { module: "groups", point: "entity.user.tab", prim: "DataTable" }, title: "Groups", meta: P.plural(list.length, "group", "groups"), flush: true,
      emptyTitle: "No groups", emptyDetail: "This user is not in any group and has no pending invitation or request.",
      body: table({ pager: false, cols: [{ label: "Group" }, { label: "Join policy" }, { label: "Role" }, { label: "Members", num: true }, { label: "Since" }],
        rows: list.map(m => { const g = P.groupById[m.group_id]; return { id: g.id, href: `group.html?g=${g.id}`, cells: [P.groupLink(g), P.policyBadge(g.join_policy), m.state === "member" ? P.roleBadge(m.role) : P.stateBadge(m.state), D.memberships.filter(x => x.group_id === g.id && x.state === "member").length, P.when(m.created_at)] }; }),
        rowMenu: r => rowMenuBtn("group", r.id) }) });
  };
  tabRender.saves = () => panel({ c: { module: "storage", point: "entity.user.tab", prim: "DataTable" }, title: "Cloud saves", meta: "3 slots · 41.2 MB of 64 MB", readonly: true, flush: true,
    readonlyText: "Read-only: storage exposes saves for inspection; edits and deletes are not remotely supported.",
    body: table({ pager: false, cols: [{ label: "Slot" }, { label: "Size", num: true }, { label: "Updated" }, { label: "Version" }, { label: "Checksum" }], rows: [["autosave", "18.4 MB", "4 min ago", "v214", "sha256:9c1f…e02a"], ["manual-1", "17.9 MB", "2 d ago", "v211", "sha256:0b7d…41c9"], ["settings", "4.9 MB", "12 d ago", "v190", "sha256:77ea…d310"]].map(r => [`<span class="mono">${r[0]}</span>`, r[1], r[2], `<span class="tag">${r[3]}</span>`, `<span class="mono muted">${r[4]}</span>`]) }) });
  tabRender.inbox = () => panel({ c: { module: "notifications", point: "entity.user.tab", prim: "Timeline" }, title: "Inbox", meta: "4 · 1 unread", flush: true, tools: `<button class="btn sm">${icon("send")} Send notification</button>`,
    body: timeline([
      { t: "12:00", day: "Today", html: "<b>Season 4 rewards</b> are waiting in your mail", meta: "template season_reward · unread", icon: "gift", tone: "accent" },
      { t: "09:31", day: "Today", html: "Frostreach is live!", meta: "broadcast motd · read", icon: "bell" },
      { t: "17:44", day: "Oct 20", html: "jonas.l accepted your friend request", meta: "friends.accepted · read", icon: "heart" },
      { t: "11:02", day: "Oct 18", html: "Playtest Fri 24 Oct — RSVP", meta: "template playtest_invite · read", icon: "mail" },
    ]) });
  tabRender.repositories = u => {
    // FAKE (mockup): create right and per-repo roles derived from the global role and overrides.
    const canCreate = u.loreRole === "Admin" ? `Admin, set on the Access control page` : u.loreRole === "Lead" ? "yes" : "no";
    const rows = D.repos.map(r => [r.name, D.overrides[u.handle]?.[r.name] || u.loreRole]).filter(x => x[1] !== "none").map(([n, role]) => [UI.repoLink(n), badge(role, "", true)]);
    return `<div class="stack">${panel({ c: { module: "lorehub", point: "entity.user.tab", prim: "PropertyList" }, title: "Can create repositories", tools: `<button class="btn sm" onclick="UI.toast('Can create repositories…','info')">${icon("shield")} Can create repositories…</button>`,
      body: props([["Can create repositories", canCreate]]) })}
      ${panel({ c: { module: "lorehub", point: "entity.user.tab", prim: "DataTable" }, title: "Repositories", meta: `${rows.length}`, flush: true, tools: `<button class="btn sm" onclick="UI.toast('Add Repository…','info')">${icon("plus")} Add Repository…</button>`,
        body: table({ pager: false, cols: [{ label: "Repository" }, { label: "Role" }], rows, rowMenu: () => `<button class="btn sm ghost" onclick="UI.toast('Change role…','info')">Change role…</button><button class="btn sm danger-ghost" onclick="UI.toast('Remove','info')">Remove</button>` }) })}</div>`;
  };

  P.user = {
    meta: { nav: "users", crumbs: [] },
    render: () => {
      const q = new URLSearchParams(location.search);
      const u = D.byHandle[q.get("u")] || D.byHandle["aiko.tanaka"];
      P.currentUser = u;
      const tabs = REG.userTabs.filter(t => !t.when || t.when(u));
      const active = tabs.find(t => t.id === (P.tab || q.get("tab"))) ? (P.tab || q.get("tab")) : "profile";
      P.user.meta.crumbs = [["Users", "users.html"], ["Users", "users.html"], [esc(u.handle)]];
      const facts = REG.userFacts.map(f => { const h = f.render(u); return h ? frag({ module: f.module, point: "entity.user.summary_field", prim: "SummaryFact" }, `<span>${h}</span>`, { inline: true, tag: "span" }) : ""; }).join("");
      const actions = REG.userHeaderActions.filter(a => !a.when || a.when(u)).map(a => frag({ module: a.module, point: "entity.user.header_action", prim: "MenuAction" }, `<button class="btn ${a.danger ? "danger-ghost" : ""}" onclick="${a.run}">${icon(a.icon)} ${esc(a.label)}</button>`, { inline: true, tag: "span" })).join("");
      const tabBar = tabs.map(t => frag({ module: t.module, point: "entity.user.tab", prim: t.prim }, `<button class="tab ${t.id === active ? "on" : ""}" onclick="PAGES.tab='${t.id}';REG.render()">${esc(t.label)}${t.count ? ` <span class="count">${t.count(u)}</span>` : ""}${t.state === "error" ? `<span class="dot err" title="module unavailable"></span>` : ""}${t.readonly ? `<span class="muted" title="read-only">${icon("lock")}</span>` : ""}</button>`, { inline: true, tag: "span" })).join("");
      const header = frag({ module: "portal", point: "entity.user (host)", prim: "EntityDetail" }, `<section class="panel" style="margin-bottom:12px"><div class="entity-head">${UI.avatar(u, true)}<div class="grow"><div class="row"><h1>${esc(u.name)}</h1>${u.name !== u.handle ? `<span class="muted">@${esc(u.handle)}</span>` : ""}${status(u.status)}${badge(u.kind, u.kind === "staff" ? "accent" : "", true)}</div><div class="entity-facts">${facts}</div></div><div class="page-actions">${actions}<button class="btn icon" onclick="UI.openMenu(event,'user','${u.handle}')">${icon("more")}</button></div></div><div class="tabs">${tabBar}</div></section>`, { left: true });
      return header + tabRender[active](u);
    },
  };

  // ---------- characters, groups: shared lookups ----------
  const pick = (key, label, values, cur) => `<select class="select" style="height:24px;font-size:12px" onchange="PAGES.${key}=this.value;REG.render()"><option value="">${label}: all</option>${values.map(v => `<option ${v === cur ? "selected" : ""}>${esc(v)}</option>`).join("")}</select>`;
  P.pick = pick;
  const plural = (n, one, many) => `${n} ${n === 1 ? one : many}`;
  P.plural = plural;
  const handleOf = id => D.byId[id].handle;
  const charById = Object.fromEntries(D.characters.map(c => [c.id, c]));
  const groupById = Object.fromEntries(D.groups.map(g => [g.id, g]));
  const itemById = Object.fromEntries(D.items.map(it => [it.id, it]));
  const charHoldings = c => D.holdings.filter(h => h.owner_type === "character" && h.owner_id === c.id);
  const classTag = cls => `<span class="tag">${esc(cls)}</span>`;
  const policyBadge = p => badge(p, p === "open" ? "ok" : p === "request" ? "info" : "accent", true);
  const roleBadge = r => badge(r, r === "admin" ? "accent" : "", true);
  const stateBadge = s => badge(s, s === "invited" ? "info" : "warn");
  const charAvatar = (c, lg) => UI.avatar({ name: c.name, color: D.byId[c.user_id].color }, lg);
  const charLink = c => `<a href="character.html?c=${c.id}" style="color:var(--text);font-weight:500">${esc(c.name)}</a>`;
  const groupLink = g => `<a href="group.html?g=${g.id}" style="color:var(--text);font-weight:500">${esc(g.name)}</a>`;
  const when = s => `<span class="muted mono" style="font-size:11.5px">${s}</span>`;
  const copyId = id => `UI.toast('Copied ${id}')`;
  Object.assign(P, { pick, plural, charById, groupById, itemById, classTag, policyBadge, roleBadge, stateBadge, charLink, groupLink, when, copyId });
  const tabButton = (point, t, active, n) => frag({ module: t.module, point, prim: t.prim }, `<button class="tab ${t.id === active ? "on" : ""}" onclick="PAGES.tab='${t.id}';REG.render()">${esc(t.label)}${t.count ? ` <span class="count">${n}</span>` : ""}</button>`, { inline: true, tag: "span" });
  const entityHeader = (point, avatarHtml, titleHtml, facts, actions, tabBar) => frag({ module: "portal", point, prim: "EntityDetail" }, `<section class="panel" style="margin-bottom:12px"><div class="entity-head">${avatarHtml}<div class="grow"><div class="row">${titleHtml}</div><div class="entity-facts">${facts}</div></div><div class="page-actions">${actions}</div></div><div class="tabs">${tabBar}</div></section>`, { left: true });
  const factsOf = (list, point, e) => list.map(f => { const h = f.render(e); return h ? frag({ module: f.module, point, prim: "SummaryFact" }, `<span>${h}</span>`, { inline: true, tag: "span" }) : ""; }).join("");
  const activeTab = (tabs, q, fallback) => { const want = P.tab || q.get("tab"); return tabs.some(t => t.id === want) ? want : fallback; };

  UI.defineMenu("character", id => {
    const c = charById[id];
    return [{ c: { module: "characters", point: "entity.character.row_action", prim: "MenuAction" }, label: "characters", items: [
      { label: "Open", icon: "external", run: `location.href='character.html?c=${id}'` },
      { label: "Open owner", icon: "user", run: `location.href='user.html?u=${handleOf(c.user_id)}'` },
      { label: "Copy id", icon: "copy", run: copyId(id) },
    ] }];
  });
  UI.defineMenu("group", id => [{ c: { module: "groups", point: "entity.group.row_action", prim: "MenuAction" }, label: "groups", items: [
    { label: "Open", icon: "external", run: `location.href='group.html?g=${id}'` },
    { label: "Copy id", icon: "copy", run: copyId(id) },
  ] }]);
  UI.defineMenu("groupMember", key => {
    const [gid, pid] = key.split("|");
    const m = D.memberships.find(x => x.group_id === gid && x.user_id === pid);
    return [{ c: { module: "groups", point: "entity.group.member_action", prim: "MenuAction" }, label: "groups", items: [
      { label: "Open user", icon: "user", run: `location.href='user.html?u=${handleOf(pid)}'` },
      { label: "Promote to admin…", icon: "shield", run: `PAGES.promote('${key}')`, disabled: m.role === "admin" ? "Already an admin of this group" : undefined },
    ] }];
  });
  P.promote = key => {
    const [gid, pid] = key.split("|");
    UI.confirm({
      c: { module: "groups", point: "entity.group.member_action", prim: "ConfirmAction" },
      title: "Promote this user to admin of this group?", tone: "warn", icon: "shield",
      body: "A group admin can invite users and accept or reject join requests.",
      reason: "Optional",
      impact: [["User", userCell(handleOf(pid))], ["Group", esc(groupById[gid].name)], ["Role", `${roleBadge("member")} → ${roleBadge("admin")}`]],
      confirm: "Promote", done: `${handleOf(pid)} is now an admin of ${groupById[gid].name}`,
    });
  };

  // ---------- characters list ----------
  P.characters = {
    meta: { nav: "characters", crumbs: [["Users", "users.html"], ["Characters"]] },
    render: () => {
      const classes = [...new Set(D.characters.map(c => c.class))].sort();
      const list = D.characters.filter(c => !P.charClass || c.class === P.charClass).sort((a, b) => b.created_at.localeCompare(a.created_at));
      const colItems = { module: "inventory", point: "entity.character.list_column", prim: "Column" };
      const tbl = table({
        searchPlaceholder: "Character name or id", searchWidth: 260,
        filters: [pick("charClass", "Class", classes, P.charClass)],
        cols: [{ label: "Name" }, { label: "Class" }, { label: "Owner" }, { label: "Items", num: true }, { label: "Created", sorted: "desc" }],
        rows: list.map(c => ({ id: c.id, href: `character.html?c=${c.id}`, cells: [
          `<span class="user-cell">${charAvatar(c)}${charLink(c)}</span>`,
          classTag(c.class), userCell(handleOf(c.user_id)),
          frag(colItems, `<span>${charHoldings(c).length}</span>`, { inline: true, tag: "span" }),
          when(c.created_at),
        ] })),
        rowMenu: r => rowMenuBtn("character", r.id),
        total: plural(list.length, "character", "characters"), page: "1 / 1",
      });
      return head("Characters", "Every character across all accounts. A character belongs to exactly one user.") +
        panel({ c: { module: "characters", point: "page", prim: "DataTable" }, flush: true, body: tbl, emptyTitle: "No characters", emptyDetail: "No user has created a character yet." });
    },
  };

  // ---------- character detail ----------
  const charTab = {};
  charTab.overview = c => `<div class="grid g-2">
    ${panel({ c: { module: "characters", point: "entity.character.tab", prim: "PropertyList" }, title: "Character", body: props([["Character id", `<span class="mono">${c.id}</span>`], ["Name", esc(c.name)], ["Class", classTag(c.class)], ["Owner", userCell(handleOf(c.user_id))], ["Owner id", `<span class="mono">${c.user_id}</span>`], ["Created", `<span class="mono">${c.created_at}</span>`]]) })}
    ${panel({ c: { module: "characters", point: "entity.character.tab", prim: "RawRecord" }, title: "Raw record", meta: "characters.characters", tools: UI.rawCopyBtn(), body: UI.rawJson(c) })}
  </div>`;
  charTab.items = c => {
    const all = charHoldings(c);
    const kinds = [...new Set(all.map(h => itemById[h.item_id].kind))].sort();
    const list = all.filter(h => !P.holdKind || itemById[h.item_id].kind === P.holdKind);
    return panel({ c: { module: "inventory", point: "entity.character.tab", prim: "DataTable" }, title: "Items", meta: `owner character:${c.id}`, flush: true,
      tools: `<button class="btn sm" onclick="PAGES.grantItem('${esc(handleOf(c.user_id))}')">${icon("gift")} Grant item</button>`,
      emptyTitle: "No items", emptyDetail: "This character holds nothing.",
      body: table({ searchPlaceholder: "Item id or name", filters: [pick("holdKind", "Kind", kinds, P.holdKind)],
        cols: [{ label: "Item id" }, { label: "Name" }, { label: "Kind" }, { label: "Quantity", num: true }],
        rows: list.map(h => [`<span class="mono">${h.item_id}</span>`, esc(h.item_name), classTag(itemById[h.item_id].kind), h.quantity.toLocaleString("en-US")]),
        rowMenu: (r, i) => rowMenuBtn("holding", `character|${c.id}|${list[i].item_id}`),
        total: plural(list.length, "holding", "holdings"), page: "1 / 1" }) });
  };
  P.character = {
    meta: { nav: "characters", crumbs: [] },
    render: () => {
      const q = new URLSearchParams(location.search);
      const c = charById[q.get("c")] || D.characters[0];
      const tabs = REG.characterTabs;
      const active = activeTab(tabs, q, "overview");
      P.character.meta.crumbs = [["Users", "users.html"], ["Characters", "characters.html"], [esc(c.name)]];
      const tabBar = tabs.map(t => tabButton("entity.character.tab", t, active, t.count && t.count(c))).join("");
      const actions = frag({ module: "characters", point: "entity.character.header_action", prim: "MenuAction" }, `<a class="btn" href="user.html?u=${handleOf(c.user_id)}">${icon("user")} Open owner</a>`, { inline: true, tag: "span" }) + `<button class="btn icon" aria-label="More actions" onclick="UI.openMenu(event,'character','${c.id}')">${icon("more")}</button>`;
      return entityHeader("entity.character (host)", charAvatar(c, true), `<h1>${esc(c.name)}</h1>${badge(c.class, "", true)}`, factsOf(REG.characterFacts, "entity.character.summary_field", c), actions, tabBar) + charTab[active](c);
    },
  };

  // ---------- groups list ----------
  P.groups = {
    meta: { nav: "groups", crumbs: [["Users", "users.html"], ["Groups"]] },
    render: () => {
      const list = D.groups.filter(g => !P.groupPolicy || g.join_policy === P.groupPolicy).sort((a, b) => b.created_at.localeCompare(a.created_at));
      const tbl = table({
        searchPlaceholder: "Group name or id", searchWidth: 260,
        filters: [pick("groupPolicy", "Join policy", ["open", "request", "invite"], P.groupPolicy)],
        cols: [{ label: "Name" }, { label: "Join policy" }, { label: "Members", num: true }, { label: "Pending", num: true }, { label: "Creator" }, { label: "Created", sorted: "desc" }],
        rows: list.map(g => {
          const ms = D.memberships.filter(m => m.group_id === g.id);
          const inv = ms.filter(m => m.state === "invited").length, req = ms.filter(m => m.state === "requested").length;
          return { id: g.id, href: `group.html?g=${g.id}`, cells: [
            groupLink(g), policyBadge(g.join_policy), ms.filter(m => m.state === "member").length,
            `<span title="${inv} invited · ${req} requested" class="${inv + req ? "" : "muted"}">${inv + req}</span>`,
            userCell(handleOf(g.creator_id)), when(g.created_at),
          ] };
        }),
        rowMenu: r => rowMenuBtn("group", r.id),
        total: plural(list.length, "group", "groups"), page: "1 / 1",
      });
      return head("Groups", "User-created groups. The join policy decides whether users join directly, ask to join, or need an invitation.") +
        panel({ c: { module: "groups", point: "page", prim: "DataTable" }, flush: true, body: tbl, emptyTitle: "No groups", emptyDetail: "No user has created a group yet." });
    },
  };

  // ---------- group detail ----------
  const groupTab = {};
  groupTab.members = g => {
    const list = D.memberships.filter(m => m.group_id === g.id && m.state === "member");
    return panel({ c: { module: "groups", point: "entity.group.tab", prim: "DataTable" }, title: "Members", meta: plural(list.length, "member", "members"), flush: true,
      emptyTitle: "No members", emptyDetail: "Nobody has joined this group.",
      body: table({ searchPlaceholder: "User handle", filters: [], cols: [{ label: "User" }, { label: "Role" }, { label: "Since", sorted: "asc" }],
        rows: list.map(m => ({ key: `${g.id}|${m.user_id}`, cells: [userCell(handleOf(m.user_id)), roleBadge(m.role), when(m.created_at)] })),
        rowMenu: r => rowMenuBtn("groupMember", r.key), total: plural(list.length, "member", "members"), page: "1 / 1" }) });
  };
  groupTab.pending = g => {
    const list = D.memberships.filter(m => m.group_id === g.id && m.state !== "member");
    return panel({ c: { module: "groups", point: "entity.group.tab", prim: "DataTable" }, title: "Pending", meta: `${list.filter(m => m.state === "invited").length} invited · ${list.filter(m => m.state === "requested").length} requested`, flush: true,
      emptyTitle: "Nothing pending", emptyDetail: "No open invitations or join requests.",
      body: table({ pager: false, cols: [{ label: "User" }, { label: "State" }, { label: "Since", sorted: "asc" }],
        rows: list.map(m => [userCell(handleOf(m.user_id)), stateBadge(m.state), when(m.created_at)]) }) });
  };
  groupTab.overview = g => panel({ c: { module: "groups", point: "entity.group.tab", prim: "RawRecord" }, title: "Raw record", meta: "groups.groups", tools: UI.rawCopyBtn(), body: UI.rawJson(g) });
  P.group = {
    meta: { nav: "groups", crumbs: [] },
    render: () => {
      const q = new URLSearchParams(location.search);
      const g = groupById[q.get("g")] || D.groups[0];
      const tabs = REG.groupTabs;
      const active = activeTab(tabs, q, "members");
      P.group.meta.crumbs = [["Users", "users.html"], ["Groups", "groups.html"], [esc(g.name)]];
      const tabBar = tabs.map(t => tabButton("entity.group.tab", t, active, t.count && t.count(g))).join("");
      const actions = `<button class="btn icon" aria-label="More actions" onclick="UI.openMenu(event,'group','${g.id}')">${icon("more")}</button>`;
      return entityHeader("entity.group (host)", UI.avatar({ name: g.name, color: "var(--accent)" }, true), `<h1>${esc(g.name)}</h1>${policyBadge(g.join_policy)}`, factsOf(REG.groupFacts, "entity.group.summary_field", g), actions, tabBar) + groupTab[active](g);
    },
  };

  // ---------- states gallery ----------
  P.states = {
    meta: { nav: "states", crumbs: [["Design system", "catalog.html"], ["Panel states"]] },
    render: () => {
      const sample = { cols: [{ label: "File" }, { label: "Owner" }, { label: "Since" }], rows: D.locks.slice(0, 3).map(l => [`<span class="mono">${esc(l.file.split("/").pop())}</span>`, userCell(l.owner), l.age]), pager: false };
      const st = [
        ["ok", "Live data", {}],
        ["loading", "First fetch in flight; skeleton matches the primitive's shape. Shown after 150 ms to avoid flicker.", { state: "loading" }],
        ["empty", "Fetch succeeded with zero rows. The module supplies the message and an optional call to action.", { state: "empty", emptyTitle: "No open locks", emptyDetail: "Nobody holds a lock in this repository.", emptyIcon: "unlock" }],
        ["stale", "Module is slow or flapping; the portal shows its last good response with age. Writes stay enabled only if the module is reachable.", { state: "stale", staleText: "Showing cached data from 3 min ago — lorehub-svc is lagging (p99 4.2 s)." }],
        ["error", "Module did not answer. Only this panel fails; Retry re-fetches this panel alone.", { state: "error", errorDetail: "lorehub-svc: connection refused (10.0.4.17:7301). Last good response 3 min ago." }],
        ["readonly", "Module declared no remote write support. Data visible, write actions disabled with explanation.", { readonly: true }],
        ["denied", "Operator lacks the permission the panel declares. Nothing is fetched.", { state: "denied", perm: "lorehub.locks.read" }],
      ];
      const tableCards = st.map(([k, d, o]) => `<div><div class="cat-state-label">${k}</div>${panel({ c: { module: "lorehub", point: "page", prim: "DataTable" }, title: "Open locks", meta: "ashfall-audio", flush: true, noForce: true, tools: ({ readonly }) => `<button class="btn sm danger-ghost" ${readonly ? "disabled" : ""}>Force unlock</button>`, body: table(sample), ...o })}<div class="muted" style="font-size:12px;margin-top:6px">${d}</div></div>`).join("");
      const rawCards = st.map(([k, , o]) => `<div><div class="cat-state-label">${k}</div>${panel({ c: { module: "characters", point: "entity.character.tab", prim: "RawRecord" }, title: "Raw record", meta: "characters.characters", noForce: true, tools: UI.rawCopyBtn(), body: UI.rawJson(D.characters[0]), ...o, emptyTitle: "No record", emptyDetail: "The characters module returned no row for this id.", emptyIcon: "box", staleText: "Showing cached data from 3 min ago — characters-svc is lagging.", errorDetail: "characters-svc: connection refused. Last good response 3 min ago.", perm: "characters.read" })}</div>`).join("");
      const kpis = ["ok", "loading", "empty", "stale", "error", "denied"].map(k => `<div><div class="cat-state-label">${k}</div>${kpi({ c: { module: "storage", point: "dashboard.tile", prim: "KpiTile" }, label: "Cloud saves used", value: "1.82", unit: "TB", delta: "10,000 slots / user", state: k, noForce: true })}</div>`).join("");
      return head("Panel states", "Every primitive renders inside the same panel chrome, which owns these states. Modules return data or a typed failure; they never draw their own error UI.") +
        `<h2 style="font-size:14px;margin:4px 0 10px">DataTable in a panel</h2><div class="cat-states" style="margin-bottom:24px">${tableCards}</div><h2 style="font-size:14px;margin:4px 0 10px">RawRecord in a panel</h2><div class="cat-states" style="margin-bottom:24px">${rawCards}</div><h2 style="font-size:14px;margin:4px 0 10px">KpiTile</h2><div class="cat-states">${kpis}</div>`;
    },
  };
})();

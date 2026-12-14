(() => {
  const { icon, esc, panel, table, kpi, frag, badge, status, userCell, timeline, props, rowMenuBtn } = UI;
  const D = DATA;
  const P = window.PAGES;
  const plat = ["Platform", "index.html"];
  const pg = (module, prim) => ({ module, point: "page", prim });

  // ---------- API keys ----------
  UI.defineMenu("apikey", id => {
    const k = D.apiKeys.find(x => x.id === id);
    return [{ c: { module: "apikeys", point: "entity.apikey.row_action", prim: "MenuAction" }, label: "apikeys", items: k.status === "revoked" ? [{ label: "Already revoked", icon: "ban", disabled: "revoked keys cannot be restored" }] : [
      { label: "Rotate secret…", icon: "refresh", run: "PAGES.reveal('" + id + "')" },
      { label: "Change role…", icon: "shield", run: "UI.toast('Role picker…','info')" },
      { label: "Revoke…", icon: "ban", danger: true, run: `PAGES.revokeKey('${id}')` },
    ] }];
  });
  P.revokeKey = id => {
    const k = D.apiKeys.find(x => x.id === id);
    UI.confirm({ c: { module: "apikeys", point: "entity.apikey.row_action", prim: "ConfirmAction" }, title: `Revoke ${k.name}?`, icon: "ban",
      body: "Requests signed with this key fail immediately on every process.",
      impact: [["Key", `<span class="mono">${k.id}</span> · ${k.role}`]],
      reason: "e.g. leaked in CI log", typeToConfirm: k.name, confirm: "Revoke key", done: "Key revoked" });
  };
  P.createKey = () => UI.modal(`${frag({ module: "apikeys", point: "page", prim: "Form" }, `<div class="modal-head"><div class="modal-icon ok">${icon("key")}</div><div><h2>Create API key</h2><div class="muted" style="font-size:12px">The secret is shown once after creation.</div></div></div><div class="modal-body">${UI.form({ actions: false, fields: [
    { label: "Name", required: true, value: "horde-agents-2", mono: true, help: "Lowercase, used in audit entries." },
    { label: "Role", type: "select", typeName: "ref ApiRole", options: D.apiRoles.map(r => r.name), value: "ci-build", help: D.apiRoles[1].scopes.map(s => `<span class="tag">${s}</span>`).join(" ") },
    { label: "Expires", type: "select", typeName: "enum", options: ["Never", "30 days", "90 days", "1 year"], value: "90 days" },
  ] })}</div>`, { left: true })}<div class="modal-foot"><button class="btn" onclick="UI.closeModal()">Cancel</button><button class="btn primary" onclick="PAGES.reveal()">Create key</button></div>`);
  P.reveal = id => { const k = D.apiKeys.find(x => x.id === id); return UI.modal(`${frag({ module: "apikeys", point: "page", prim: "SecretReveal" }, `<div class="modal-head"><div class="modal-icon ok">${icon("check")}</div><div><h2>${k ? `Secret rotated — ${k.name}` : "Key created — horde-agents-2"}</h2></div></div><div class="modal-body">${UI.secret({ value: "swg_live_6be1_Qm9yZWFsaXMtNGM3ZS1hMWQ5LWVtYmVybGluZS0wMDEx", extra: `<div style="margin-top:10px;font-size:12px" class="dim">Use as <span class="mono">Authorization: Bearer &lt;key&gt;</span>. Role <span class="tag">${k ? k.role : "ci-build"}</span>${k ? " · the previous secret stops working now." : " · expires 2027-01-20."}</div>` })}<label class="row" style="margin-top:12px;font-size:12.5px"><input type="checkbox" onchange="document.querySelector('.reveal-done').disabled=!this.checked"> I stored the secret somewhere safe</label></div>`, { left: true })}<div class="modal-foot"><button class="btn primary reveal-done" disabled onclick="UI.closeModal();UI.toast('Key active')">Done</button></div>`); };

  P.apikeys = {
    meta: { nav: "apikeys", crumbs: [plat, ["API keys"]], after: () => { if (new URLSearchParams(location.search).get("reveal")) P.reveal(); } },
    render: () => {
      const roles = panel({ c: pg("apikeys", "DataTable"), title: "Roles", meta: `${D.apiRoles.length}`, flush: true, tools: `<button class="btn sm">${icon("plus")} Role</button>`,
        body: table({ pager: false, cols: [{ label: "Role" }, { label: "Scopes", wrap: true }, { label: "Keys", num: true }], rows: D.apiRoles.map(r => [`<span style="font-weight:500">${r.name}</span>`, r.scopes.map(s => `<span class="tag">${s}</span>`).join(" "), r.keys]), rowMenu: () => `<button class="btn sm icon ghost">${icon("more")}</button>` }),
        foot: "Scopes are contributed by modules (e.g. lorehub.presign by lorehub)." });
      const keys = panel({ c: pg("apikeys", "DataTable"), title: "Keys", meta: `${D.apiKeys.filter(k => k.status === "active").length} active`, flush: true,
        body: table({ filters: [{ k: "Status", v: "active + revoked" }, { k: "Role", v: "any" }], searchPlaceholder: "Name or key id", cols: [{ label: "Name" }, { label: "Key" }, { label: "Role" }, { label: "Created" }, { label: "Status" }],
          rows: D.apiKeys.map(k => [`<span style="font-weight:500">${k.name}</span>`, `<span class="mono muted">${k.prefix}</span>`, `<span class="tag">${k.role}</span>`, `<span class="row"><span class="dim">${k.created}</span> ${userCell(k.by)}</span>`, status(k.status)]),
          rowMenu: (r, i) => rowMenuBtn("apikey", D.apiKeys[i].id), total: `${D.apiKeys.length} keys` }) });
      return P.head("API keys", "Machine credentials for game servers, CI and integrations.", `<button class="btn primary" onclick="PAGES.createKey()">${icon("plus")} Create key</button>`) +
        `<div class="stack">${keys}${roles}</div>`;
    },
  };

  // ---------- mail outbox (WorkQueue) ----------
  const att = (n, ok) => `<span class="attempts" title="${n} attempts">${Array.from({ length: 5 }, (_, i) => `<i class="${i < n ? (ok && i === n - 1 ? "ok" : "f") : ""}"></i>`).join("")}</span>`;
  const MAIL_ACTIONS = { pending: ["cancel"], retrying: ["retry", "park", "cancel"], parked: ["resume", "cancel"], sent: [] };
  const mailActions = m => MAIL_ACTIONS[m.state].map(a => a === "retry" ? `<button class="btn sm" onclick="UI.toast('Retry scheduled now')">${icon("refresh")} Retry</button>`
    : a === "resume" ? `<button class="btn sm" onclick="UI.toast('Resumed')">${icon("play")} Resume</button>`
    : a === "park" ? `<button class="btn sm ghost" title="Park: keep but stop retrying" onclick="UI.toast('Parked')">${icon("park")}</button>`
    : `<button class="btn sm ghost danger-ghost" title="Cancel" onclick="PAGES.cancelMail('${m.id}')">${icon("x")}</button>`).join("");
  P.mail = {
    meta: { nav: "mail", crumbs: [plat, ["Mail outbox"]] },
    render: () => {
      const tab = P.mailTab || "attention";
      const counts = [["attention", "Needs attention", 4], ["pending", "Pending", 309], ["retrying", "Retrying", 2], ["parked", "Parked", 2], ["sent", "Sent (24 h)", "182,051"]];
      const list = D.mail.filter(m => tab === "attention" ? ["retrying", "parked"].includes(m.state) : m.state === tab);
      const q = panel({ c: pg("mail", "WorkQueue"), flush: true, title: "Outbox", meta: "relay smtp.emberline.gg",
        tools: `<button class="btn sm">${icon("pause")} Pause sending</button>`,
        body: `<div class="q-counts">${counts.map(([k, l, n]) => `<div class="q-count ${tab === k ? "on" : ""}" onclick="PAGES.mailTab='${k}';REG.render()"><div class="n">${n}</div><div class="l">${l}</div></div>`).join("")}</div>` +
          (list.length ? table({ selectable: true, searchPlaceholder: "Recipient, template or message id", filters: [{ k: "Template", v: "any" }],
            cols: [{ label: "Message" }, { label: "To" }, { label: "Template" }, { label: "State" }, { label: "Attempts" }, { label: "Next attempt" }, { label: "Last error", wrap: true }, { label: "" }],
            rows: list.map(m => [`<span class="mono">${m.id}</span>`, userCell(m.to), `<span class="tag">${m.template}</span>`, status(m.state), att(m.attempts, m.state === "sent"), `<span class="dim">${m.next}</span>`, m.err ? `<span class="mono" style="font-size:11.5px;color:var(--text-2)">${esc(m.err)}</span>` : `<span class="muted">—</span>`,
              `<span class="row" style="justify-content:flex-end;gap:4px">${mailActions(m)}</span>`]),
            total: `${list.length} messages`, page: "1 / 1" }) : UI.stateBlock("empty", { title: "Queue is empty", detail: "Nothing in this state.", icon: "check", actions: "" })) });
      return P.head("Mail outbox", "Durable outbox; each message is retried until sent, cancelled or parked.", `<button class="btn">${icon("send")} Test send</button>`) + q;
    },
  };
  P.cancelMail = id => UI.confirm({ c: { module: "mail", point: "page", prim: "ConfirmAction" }, title: `Cancel ${id}?`, body: "The message is removed from the outbox and will never be delivered.", impact: [["Recipient", D.mail.find(m => m.id === id).to], ["Template", D.mail.find(m => m.id === id).template]], confirm: "Cancel message", done: "Message cancelled" });

  // ---------- scheduler ----------
  UI.defineMenu("schedule", id => [{ c: { module: "scheduler", point: "entity.schedule.row_action", prim: "MenuAction" }, label: "scheduler", items: [
    { label: "Fire now", icon: "zap", run: `UI.toast('Fired ${id}')` },
  ] }]);
  P.scheduler = {
    meta: { nav: "scheduler", crumbs: [plat, ["Scheduler"]] },
    render: () => {
      const s = panel({ c: pg("scheduler", "DataTable"), title: "Schedules", meta: `${D.schedules.length}`, flush: true,
        body: table({ pager: false, cols: [{ label: "Id" }, { label: "When" }, { label: "Next fire" }, { label: "Last" }],
          rows: D.schedules.map(x => [`<span class="mono" style="font-weight:500">${x.id}</span>`, `<span class="mono">${x.every}</span>`, `<span class="dim">${x.next}</span>`, `<span class="dim">${x.lastAt}</span>`]),
          rowMenu: (r, i) => rowMenuBtn("schedule", D.schedules[i].id) }) });
      const f = panel({ c: pg("scheduler", "Timeline"), title: "Recent fires", flush: true, tools: `<span class="badge plain">24 h</span>`,
        body: timeline(D.fires.map(x => ({ t: x.at.slice(0, 5), html: `<span class="mono">${x.id}</span>`, icon: "zap" }))) });
      return P.head("Scheduler", "Interval schedules; each fire emits scheduler.fired for the modules that react to it.", "") + `<div class="stack">${s}${f}</div>`;
    },
  };

  // ---------- config & flags ----------
  P.config = {
    meta: { nav: "config", crumbs: [plat, ["Config & flags"]] },
    render: () => {
      const sel = D.config.find(c => c.key === (P.cfg || "store.featured_rotation"));
      const t = panel({ c: pg("config", "DataTable"), flush: true, title: "Keys", meta: `${D.config.length}`,
        body: table({ pager: false, filters: [{ k: "Type", v: "any" }], searchPlaceholder: "Key prefix",
          cols: [{ label: "Key" }, { label: "Type" }, { label: "Value", wrap: true }, { label: "Rev", num: true }, { label: "Updated" }],
          rows: D.config.map(c => ({ sel: c === sel, cells: [`<a href="#" class="mono" onclick="PAGES.cfg='${c.key}';REG.render();return false">${c.key}</a>`, `<span class="tag">${c.type}</span>`, c.type === "bool" ? `<span class="toggle ${c.value === "true" ? "on" : ""}"></span>` : `<span class="mono">${esc(c.value)}</span>`, c.rev, `<span class="row"><span class="dim">${c.at}</span> ${P.actor(c.by)}</span>`] })) }) });
      const e = panel({ c: pg("config", "Form"), title: `Edit <span class="mono">${sel.key}</span>`, meta: `rev ${sel.rev}`,
        body: UI.form({ submit: "Save revision", note: `Compare-and-swap: saves only if still rev ${sel.rev}.`, fields: [
          { label: "Value", type: sel.type === "json" ? "textarea" : sel.type === "bool" ? "bool" : "text", typeName: sel.type, value: sel.type === "json" ? '[\n  "frost_warden",\n  "ash_blade",\n  "ember_cloak"\n]' : sel.type === "bool" ? sel.value === "true" : sel.value, mono: true, rows: 5 },
          { label: "Change note", value: "", placeholder: "Why? (stored with the revision)" },
        ] }) });
      const diff = `<div class="code"><span class="diff-del">-  "ash_blade"</span><span class="diff-add">+  "ash_blade",</span><span class="diff-add">+  "ember_cloak"</span></div>`;
      const h = panel({ c: pg("config", "Timeline"), title: "Revisions", flush: true, body: `<div style="padding:10px 12px 0"><div class="muted" style="font-size:12px;margin-bottom:6px">Pending change vs rev ${sel.rev}</div>${diff}</div>` + timeline([
        { t: sel.at, html: `rev ${sel.rev} by ${P.actor(sel.by)}`, meta: `<span class="mono">${esc(sel.value)}</span>`, icon: "edit", tone: "accent" },
        { t: "Oct 14", html: `rev ${sel.rev - 1} by ${userCell("marta.k")}`, meta: `<span class="mono">["frost_warden"]</span> <a href="#">restore</a>`, icon: "edit" },
        { t: "Sep 30", html: `rev ${sel.rev - 2} by ${userCell("jonas.l")}`, meta: `<span class="mono">[]</span> <a href="#">restore</a>`, icon: "edit" },
        { t: "Sep 12", html: `rev ${sel.rev - 3} deleted by ${userCell("jonas.l")}`, icon: "edit" },
      ]) });
      return P.head("Config & flags", "Typed runtime configuration. Every save creates a revision.", `<button class="btn primary">${icon("plus")} Key</button>`) + `<div class="grid g-21">${t}<div class="stack">${e}${h}</div></div>`;
    },
  };


  // ---------- tracker vocabulary ----------
  // Spec for the tracker vocabulary page. Reads need tracker.read (Viewer); every write needs the Operator role.
  const vocabKinds = [["types", "Types", "type"], ["flags", "Flags", "flag"], ["priorities", "Priorities", "priority"]];
  const vc = pg("tracker", "ConfirmAction");
  P.vocabMenu = (kind, name) => {
    const v = D.vocabulary[kind].find(x => x.name === name);
    const live = D.vocabulary[kind].filter(x => !x.archived && x !== v).map(x => x.name);
    const none = kind !== "types"; // flags and priorities may be remapped to "(none)"
    return [{ c: { module: "tracker", point: "entity.vocabulary.row_action", prim: "MenuAction" }, label: name, items: [
      { label: "Edit", icon: "edit", run: `UI.toast('Saved ${name}')` },
      { label: v.archived ? "Unarchive" : "Archive", icon: v.archived ? "refresh" : "ban", run: `UI.toast('${v.archived ? "Unarchived" : "Archived"} ${name}')` },
      v.archived ? { label: "Rename", icon: "edit", disabled: "unarchive it first", danger: true } : { label: "Rename", icon: "edit", danger: true, run: `PAGES.vocabRename('${kind}','${name}')` },
      v.archived ? { label: "Remap", icon: "right", danger: true, run: `PAGES.vocabRemap('${kind}','${name}')` } : { label: "Remap", icon: "right", danger: true, disabled: "archive it first" },
      v.archived ? { label: "Delete", icon: "trash", danger: true, run: `PAGES.vocabDelete('${kind}','${name}')` } : { label: "Delete", icon: "trash", danger: true, disabled: "archive it first" },
    ] }];
  };
  for (const [k] of vocabKinds) UI.defineMenu("vocab-" + k, name => P.vocabMenu(k, name));
  P.vocabRename = (kind, name) => UI.confirm({ c: vc, title: `Rename ${name}?`, icon: "edit",
    body: `<div style="font-size:12px;margin-bottom:4px">New name</div><input class="input mono" style="width:100%" placeholder="test-gap"><div class="muted" style="margin-top:8px;font-size:12px">Items holding ${name} are moved to the new name in three steps. If it stops half way: finish with Remap ${name} &rarr; new name, then Delete.</div>`,
    impact: [["Items moved", String(D.vocabulary[kind].find(x => x.name === name).items)]], confirm: "Rename", done: `${D.vocabulary[kind].find(x => x.name === name).items} items moved` });
  P.vocabRemap = (kind, name) => { const live = D.vocabulary[kind].filter(x => !x.archived).map(x => x.name); if (kind !== "types") live.push("(none)");
    return UI.confirm({ c: vc, title: `Remap ${name}?`, icon: "right",
      body: `<div style="font-size:12px;margin-bottom:4px">Move its items onto</div><select class="select" style="width:100%">${live.map(x => `<option>${x}</option>`).join("")}</select>`,
      impact: [["Items moved", String(D.vocabulary[kind].find(x => x.name === name).items)]], confirm: "Remap", done: `${D.vocabulary[kind].find(x => x.name === name).items} items moved` }); };
  P.vocabDelete = (kind, name) => UI.confirm({ c: vc, title: `Delete ${name}?`, body: "Refused while any item still holds it; remap its items first.", confirm: "Delete", done: "Value deleted" });
  P.vocabNew = (kind, label) => UI.modal(frag(pg("tracker", "Form"), `<div class="modal-head"><div class="modal-icon ok">${icon("plus")}</div><div><h2>New ${label}</h2></div></div><div class="modal-body">${UI.form({ actions: false, fields: [
    { label: "Name", required: true, mono: true, placeholder: "test-gap" },
    { label: "Description" },
    { label: "Position", value: "1", mono: true, typeName: "i16" },
  ] })}</div><div class="modal-foot"><button class="btn" onclick="UI.closeModal()">Cancel</button><button class="btn primary" onclick="UI.toast('Value created');UI.closeModal()">Create</button></div>`, { left: true }));
  P.trackerVocabulary = {
    meta: { nav: "tracker-vocabulary", crumbs: [plat, ["Tracker vocabulary"]] },
    render: () => {
      const viewer = new URLSearchParams(location.search).get("viewer");
      const dis = viewer ? " disabled" : "";
      const panels = vocabKinds.map(([k, title, one]) => {
        const rows = D.vocabulary[k];
        const cap = D.vocabulary.caps[k];
        return panel({ c: pg("tracker", "DataTable"), flush: true, title, meta: `${rows.length} of ${cap} (archived rows count)`, state: viewer ? "readonly" : "ok",
          readonlyText: "Viewer: reads only. Writing the vocabulary needs the Operator role.",
          tools: `<button class="btn sm primary"${dis} onclick="PAGES.vocabNew('${k}','${one}')">${icon("plus")} New value</button>`,
          body: table({ pager: false, cols: [{ label: "Name" }, { label: "Description" }, { label: "Position", num: true }, { label: "Items", num: true }, { label: "State" }, { label: "" }],
            rows: rows.map(v => [`<span class="mono" style="font-weight:500">${v.name}</span>`, esc(v.desc), v.pos, v.items, v.archived ? badge("archived", "warn") : badge("live", "ok"),
              viewer ? `<button class="btn sm icon ghost" disabled aria-label="Row actions">${icon("more")}</button>` : rowMenuBtn("vocab-" + k, v.name)]) }) });
      }).join("");
      const msgs = [
        ["Taken", "A value with this name already exists."],
        ["CapReached", "The table is full (64 types, 64 flags, 16 priorities; archived rows count). A full table also refuses a rename."],
        ["Stale", "Someone changed it. Reload the page."],
        ["InUse", "Delete refused: items still hold this value."],
        ["Delete of a live value", "Archive it first."],
        ["Rename of an archived value", "Unarchive it first."],
        ["Busy", "Items busy, retry."],
        ["Remap / rename result", "N items moved (including 0 items moved)."],
        ["Unfinished rename", "Finish with Remap old &rarr; new, then Delete."],
      ];
      const m = panel({ c: pg("tracker", "PropertyList"), title: "Refusals and results the page shows", meta: "spec", body: props(msgs.map(([k, v]) => [k, v])) });
      return P.head("Tracker vocabulary", "Types, flags and priorities the tracker's items may hold. Viewer reads, Operator writes.", "") +
        `${new URLSearchParams(location.search).get("busy") ? `<div class="banner err">${icon("alert")} Busy: items busy, retry.</div>` : ""}<div class="stack">${panels}${m}</div>`;
    },
  };

  // ---------- audit ----------
  P.audit = {
    meta: { nav: "audit", crumbs: [plat, ["Audit log"]] },
    render: () => {
      const topics = ["character.created", "character.deleted", "user.registered", "user.promoted", "user.deleted", "config.changed", "match.finished", "admin.action", "wallet.changed", "friend.requested", "friend.accepted", "friend.removed", "group.created", "group.member_joined", "group.member_left", "group.role_changed"];
      const actors = [...[...new Set(D.audit.filter(a => a.topic === "admin.action").map(a => a.actor))].sort(), "system"];
      const tf = P.auditTopic;
      const list = D.audit.filter(a => !tf || a.topic === tf);
      return P.head("Audit log", "Append-only record of operator, key and system actions.") +
        panel({ c: pg("audit", "DataTable"), flush: true,
          body: table({ searchPlaceholder: "Target or detail contains…", searchWidth: 260,
            filters: [`<select class="select" style="height:24px;font-size:12px" onchange="PAGES.auditTopic=this.value;REG.render()"><option value="">Topic: all</option>${topics.map(t => `<option ${t === tf ? "selected" : ""}>${t}</option>`).join("")}</select>`, `<select class="select" style="height:24px;font-size:12px"><option>Actor: anyone</option>${actors.map(a => `<option>${a}</option>`).join("")}</select>`, { k: "Time", v: "today" }],
            cols: [{ label: "Time", sorted: "desc" }, { label: "Actor" }, { label: "Topic" }, { label: "Action" }, { label: "Target" }, { label: "Detail", wrap: true }],
            rows: list.map(a => [`<span class="mono">${a.t}</span>`, P.actor(a.actor), `<span class="tag">${a.topic}</span>`, `<span class="mono" style="font-weight:500">${a.action}</span>`, `<span class="mono" style="font-size:11.5px">${esc(a.target)}</span>`, `<span class="dim">${esc(a.detail)}</span>`]),
            total: `${list.length} of 1,204 entries today`, page: "1 / 49" }) });
    },
  };

  // ---------- event plane ----------
  const lagBar = s => { const n = +s.lag; const pct = Math.min(100, n / 3); return `<span class="row"><span class="lag-bar"><i class="${s.state === "paused" ? "e" : n > 100 ? "w" : ""}" style="width:${Math.max(3, pct)}%"></i></span><span class="mono" style="font-size:11.5px">${s.lag}</span></span>`; };
  P.events = {
    meta: { nav: "events", crumbs: [plat, ["Event plane"]] },
    render: () => {
      const tiles = [
        { label: "Subscriptions", value: String(D.subs.length), delta: ["active", "paused", "retired"].map(st => `${D.subs.filter(x => x.state === st).length} ${st}`).join(" · ") },
        { label: "Max lag", value: "273", delta: '<span class="bad-up">wallet.user-promoted.v1 (active)</span>' },
      ].map(t => kpi({ ...t, c: pg("core.events", "KpiTile") })).join("");
      const subsTbl = panel({ c: pg("core.events", "DataTable"), title: "Subscriptions", flush: true,
        body: table({ pager: false, filters: [{ k: "State", v: "any" }], searchPlaceholder: "Subscription id or topic",
          cols: [{ label: "Subscription" }, { label: "Topic" }, { label: "Consumer" }, { label: "Checkpoint" }, { label: "Lag" }, { label: "State" }],
          rows: D.subs.map(s => ({ sel: s.state === "paused", cells: [`<span class="mono" style="font-weight:500">${s.id}</span>`, `<span class="tag">${s.topic}</span>`, s.module, `<span class="mono">${s.cursor}</span>`, lagBar(s), status(s.state)] })),
          rowMenu: () => `<button class="btn sm icon ghost" onclick="UI.toast('Pause · Resume · Retry now','info')">${icon("more")}</button>` }) });
      const s = D.subs.find(x => x.poison);
      const ch = D.characters.find(c => c.user_id === D.byHandle.kestrel.id && c.name === "Talon");
      const poison = panel({ c: pg("core.events", "PoisonEventResolver"), title: `Paused: <span class="mono">${s.id}</span>`, meta: `since ${s.poison.at}`,
        banner: `<div class="banner err">${icon("alert")} Consumer failed 5× on the same event and stopped to preserve ordering. ${s.lag} events are waiting behind it.</div>`,
        body: `${props([["Event", `<span class="mono">character.created #${s.poison.id}</span>`], ["Consumer", s.module], ["Error", `<span class="mono" style="color:var(--err)">${esc(s.poison.err)}</span>`]])}<div class="code" style="margin-top:10px">{
  "character_id": "${ch.id}",
  "name": "${ch.name}",
  "user_id": "${ch.user_id}"
}</div><div class="row" style="margin-top:12px;flex-wrap:wrap"><button class="btn primary" onclick="UI.toast('Resumed inventory.character-created.v1; its failing event is retried')">${icon("play")} Resume (retry event)</button><button class="btn" onclick="PAGES.skipPoison()">${icon("skip")} Skip event…</button><button class="btn ghost">${icon("download")} Copy payload</button><span class="muted" style="font-size:12px">Fix the consumer first, then Resume. Skip advances the checkpoint past this event.</span></div>` });
      return P.head("Event plane", "Durable topics, subscription checkpoints and lag.", "") + `<div class="grid g-tiles" style="margin-bottom:12px">${tiles}</div><div class="stack">${poison}${subsTbl}</div>`;
    },
  };
  P.skipPoison = () => UI.confirm({ c: { module: "core.events", point: "page", prim: "ConfirmAction" }, title: "Skip event a3f9c2d1?", icon: "skip",
    body: "The checkpoint advances past this event and the subscription resumes. The consumer never applies this event unless it is done by hand.",
    impact: [["Subscription", '<span class="mono">inventory.character-created.v1</span>'], ["Event", '<span class="mono">character.created #a3f9c2d1</span>']],
    reason: "e.g. malformed payload from a producer bug, compensated manually", typeToConfirm: "a3f9c2d1", confirm: "Skip and resume", done: "Skipped event a3f9c2d1 on inventory.character-created.v1; the subscription resumed" });

  // ---------- economy ----------
  P.economy = {
    meta: { nav: "economy", crumbs: [["Economy", "economy.html"], ["Currencies & ledger"]] },
    render: () => {
      const stale = "Showing cached data from 3 min ago — wallet-svc is unavailable (7 restarts in 15 min).";
      const cur = panel({ c: pg("wallet", "DataTable"), title: "Currencies", flush: true, state: "stale", staleText: stale,
        body: table({ pager: false, cols: [{ label: "Code" }, { label: "Name" }, { label: "Kind" }, { label: "Supply", num: true }, { label: "Holders", num: true }, { label: "Cap" }], rows: D.currencies.map(c => [`<span class="tag">${c.code}</span>`, c.name, badge(c.kind, c.kind === "premium" ? "accent" : "", true), c.supply, c.holders, `<span class="dim">${c.cap}</span>`]) }) });
      const grant = panel({ c: pg("wallet", "Form"), title: "Grant or revoke", state: "ok",
        banner: `<div class="banner err">${icon("alert")} Submissions are disabled while wallet-svc is unavailable. Writes are never queued by the portal.</div>`,
        body: () => `<div class="seg" style="margin-bottom:12px"><button class="on">Grant</button><button>Revoke</button></div>` + UI.form({ submit: "Grant", note: "Idempotent per request id.", fields: [
          { label: "User", type: "user", typeName: "ref user", value: "MiraVoss", disabled: true },
          { label: "Amount", type: "money", typeName: "i64 + CurrencyCode", value: "500", options: ["EMB", "GLD", "TOK"], disabled: true },
          { label: "Reason", value: "CS ticket #4482", required: true, disabled: true, help: "Shown in the ledger and audit log." },
          { label: "Request id", value: "grant-7c1e0a", mono: true, disabled: true, typeName: "idempotency key" },
        ] }, true) });
      const led = panel({ c: pg("wallet", "DataTable"), title: "Ledger", flush: true, state: "stale", staleText: stale,
        body: table({ filters: [{ k: "Currency", v: "any" }, { k: "Reason", v: "any" }], searchPlaceholder: "User or tx id",
          cols: [{ label: "Time" }, { label: "User" }, { label: "Currency" }, { label: "Amount", num: true }, { label: "Balance", num: true }, { label: "Reason", wrap: true }, { label: "Tx" }],
          rows: D.ledger.map(l => [`<span class="mono" style="font-size:11.5px">${l.t}</span>`, userCell(l.who), `<span class="tag">${l.cur}</span>`, `<span class="mono" style="color:${l.amt < 0 ? "var(--err)" : "var(--ok)"}">${l.amt > 0 ? "+" : ""}${l.amt.toLocaleString("en-US")}</span>`, `<span class="mono">${l.bal.toLocaleString("en-US")}</span>`, `<span class="dim">${esc(l.reason)}</span>`, `<span class="mono muted">${l.ref}</span>`]),
          total: "7 of 2.4 M transactions", page: "1 / 98,112" }) });
      return P.head("Currencies & ledger", "wallet module", "") + `<div class="grid g-21" style="margin-bottom:12px">${cur}${grant}</div>${led}`;
    },
  };

  // ---------- item catalog ----------
  UI.defineMenu("item", id => [{ c: { module: "inventory", point: "page.row_action", prim: "MenuAction" }, label: "inventory", items: [
    { label: "Copy id", icon: "copy", run: P.copyId(id) },
  ] }]);
  P.items = {
    meta: { nav: "items", crumbs: [["Economy", "economy.html"], ["Item catalog"]] },
    render: () => {
      const kinds = [...new Set(D.items.map(it => it.kind))].sort();
      const list = D.items.filter(it => !P.itemKind || it.kind === P.itemKind);
      const tbl = table({ searchPlaceholder: "Item id or name", searchWidth: 260, filters: [P.pick("itemKind", "Kind", kinds, P.itemKind)],
        cols: [{ label: "Item id", sorted: "asc" }, { label: "Name" }, { label: "Kind" }],
        rows: list.map(it => ({ id: it.id, cells: [`<span class="mono">${it.id}</span>`, esc(it.name), P.classTag(it.kind)] })),
        rowMenu: r => UI.rowMenuBtn("item", r.id), total: P.plural(list.length, "item", "items"), page: "1 / 1" });
      return P.head("Item catalog", "inventory module · every item definition a holding can reference.", "") +
        panel({ c: pg("inventory", "DataTable"), flush: true, body: tbl, emptyTitle: "No items", emptyDetail: "The catalog has no item definitions." });
    },
  };

  // ---------- access control (authz) ----------
  const az = k => D.authz.find(x => x.kind === k) || D.authz[0];
  const azUser = p => p.client ? `<span class="mono">${p.client}</span>` : userCell(p.user);
  const azPoint = (tab) => ({ module: "authz", point: "entity.authzkind.tab", prim: "DataTable", tab });
  const azForm = (title, fields, submit, note, toast) => UI.modal(`${frag({ module: "authz", point: "entity.authzkind.tab", prim: "Form" }, `<div class="modal-head"><div class="modal-icon ok">${icon("shield")}</div><div><h2>${title}</h2>${note ? `<div class="muted" style="font-size:12px">${note}</div>` : ""}</div></div><div class="modal-body">${UI.form({ actions: false, fields })}</div>`, { left: true })}<div class="modal-foot"><button class="btn" onclick="UI.closeModal()">Cancel</button><button class="btn primary" onclick="UI.closeModal();UI.toast('${toast || submit}')">${submit}</button></div>`);
  const azRole = (k, v) => ({ label: "Role", type: "select", typeName: "ref Role", options: az(k).roles.map(r => r.name), value: v || az(k).roles[0].name, required: true });
  const azHolderFields = [{ label: "User", help: "A handle (Name#1234) or a user id." }, { label: "Client", mono: true, help: "A client id (dev-game, c_...)." }];
  const azKey = g => g.client ? `client:${g.client}` : g.user;
  const azHolder = p => p.startsWith("client:") ? `Client ${p.slice(7)}` : `User ${p}`;
  const azMenu = (id, items) => [{ c: { module: "authz", point: "entity.authzkind.row_action", prim: "MenuAction" }, label: "authz", items }];
  UI.defineMenu("authzrole", id => { const [k, r] = id.split("/"); return azMenu(id, [
    { label: "Edit…", icon: "edit", run: `PAGES.azRoleForm('${k}','${r}')` },
    { label: "Delete…", icon: "trash", danger: true, run: `PAGES.azDelete('${k}','${r}')` },
  ]); });
  UI.defineMenu("authzglobal", id => { const [k, p, r] = id.split("/"); return azMenu(id, [
    { label: "Change…", icon: "edit", run: `PAGES.azChange('${k}','${p}','${r}')` },
    { label: "Clear…", icon: "ban", danger: true, run: `PAGES.azClear('${k}','${p}','${r}')` },
  ]); });
  UI.defineMenu("authzgrant", id => { const [k, res, p, r] = id.split("/"); return azMenu(id, [
    { label: "Revoke…", icon: "ban", danger: true, run: `PAGES.azRevoke('${res}','${p}','${r}')` },
  ]); });
  P.azRoleForm = (k, name) => { const r = name && az(k).roles.find(x => x.name === name);
    azForm(r ? `Edit role ${name}` : "Create role", [
      { label: "Name", required: true, mono: true, value: r ? r.name : "", readonly: !!r },
      { label: "Actions", type: "select", typeName: "multi", options: az(k).actions, value: r ? r.actions.join(", ") : "" },
    ], r ? "Save role" : "Create role"); };
  P.azCreator = k => azForm("Creator role", [azRole(k, az(k).creator)], "Set creator role", "The role a module's creator grant gives on a new resource.");
  P.azGlobalSet = k => azForm("Set a global role", [...azHolderFields, azRole(k)], "Set role", "Replaces the user's or client's global role on this kind.", "Global role set");
  P.azGrantSet = k => azForm("Grant a role", [{ label: "Resource", required: true, mono: true }, ...azHolderFields, azRole(k)], "Grant", "Replaces the user's or client's role on this resource.", "Role granted");
  P.azChange = (k, p, r) => azForm(`Change the global role of ${azHolder(p)}`, [azRole(k, r)], "Change role", "", "Global role changed");
  const azC = (title, body, confirm, done) => UI.confirm({ c: { module: "authz", point: "entity.authzkind.row_action", prim: "ConfirmAction" }, title, body, confirm, done });
  P.azDelete = (k, r) => azC(`Delete role ${r}?`, "A role a grant or a global role holds, or the creator role, cannot be deleted.", "Delete role", "Role deleted");
  P.azClear = (k, p, r) => azC(`Clear global role ${r}?`, `${azHolder(p)} loses ${r} on every resource of this kind; their grants stay.`, "Clear role", "Global role cleared");
  P.azRevoke = (res, p, r) => azC(`Revoke ${r} on ${res}?`, `${azHolder(p)} loses ${r} on ${res}; a global role still answers.`, "Revoke", "Grant revoked");

  P.authz = {
    meta: { nav: "authz", crumbs: [plat, ["Access control"]] },
    render: () => {
      const t = panel({ c: pg("authz", "DataTable"), title: "Resource kinds", meta: `${D.authz.length}`, flush: true,
        body: table({ pager: false, cols: [{ label: "Kind" }, { label: "Owner" }, { label: "Actions", num: true }, { label: "Creator role" }, { label: "Roles", num: true }],
          rows: D.authz.map(k => ({ href: `authz-kind.html?k=${k.kind}`, cells: [`<span style="font-weight:500">${k.kind}</span>`, `<span class="mono">${k.owner}</span>`, k.actions.length, `<span class="mono">${k.creator}</span>`, k.roles.length] })) }) });
      return P.head("Access control", "Resource kinds modules declare, their roles and who holds them.", "") + `<div class="stack">${t}</div>`;
    },
  };

  const AZ_TABS = [
    { module: "authz", id: "roles", label: "Roles", prim: "DataTable" },
    { module: "authz", id: "global", label: "Global", prim: "DataTable" },
    { module: "authz", id: "grants", label: "Grants", prim: "DataTable" },
    { module: "authz", id: "effective", label: "Effective", prim: "DataTable" },
  ];
  const azTools = (...b) => b.map(([label, fn, ic]) => `<button class="btn sm" onclick="${fn}">${icon(ic)} ${label}</button>`).join("");
  const azTab = {
    roles: k => panel({ c: azPoint("roles"), title: "Roles", meta: `${k.roles.length}`, flush: true, tools: azTools(["Role", `PAGES.azRoleForm('${k.kind}')`, "plus"], ["Creator role…", `PAGES.azCreator('${k.kind}')`, "shield"]),
      body: table({ pager: false, cols: [{ label: "Role" }, ...k.actions.map(a => ({ label: a })), { label: "Holders", num: true }],
        rows: k.roles.map(r => [`<span style="font-weight:500">${r.name}</span>${r.full ? ` <span class="tag">full catalog</span>` : ""}`, ...k.actions.map(a => `<span class="toggle ${r.actions.includes(a) ? "on" : ""}" style="cursor:default"></span>`), r.holders]),
        rowMenu: (row, i) => k.roles[i].full ? "" : rowMenuBtn("authzrole", `${k.kind}/${k.roles[i].name}`) }) }),
    global: k => panel({ c: azPoint("global"), title: "Global roles", meta: `${k.global.length}`, flush: true, tools: azTools(["Global role", `PAGES.azGlobalSet('${k.kind}')`, "plus"]),
      body: table({ pager: false, cols: [{ label: "Holder" }, { label: "Role" }], rows: k.global.map(g => [azUser(g), `<span class="mono">${g.role}</span>`]),
        rowMenu: (row, i) => rowMenuBtn("authzglobal", `${k.kind}/${azKey(k.global[i])}/${k.global[i].role}`), total: `${k.global.length} holders` }) }),
    grants: k => panel({ c: azPoint("grants"), title: "Grants", meta: `${k.grants.length}`, flush: true, tools: azTools(["Grant", `PAGES.azGrantSet('${k.kind}')`, "plus"]),
      body: table({ filters: [{ k: "Resource", v: "any" }, { k: "User", v: "any" }], cols: [{ label: "Resource" }, { label: "Holder" }, { label: "Role" }],
        rows: k.grants.map(g => [`<span class="mono">${g.resource}</span>`, azUser(g), `<span class="mono">${g.role}</span>`]),
        rowMenu: (row, i) => { const g = k.grants[i]; return rowMenuBtn("authzgrant", `${k.kind}/${g.resource}/${azKey(g)}/${g.role}`); }, total: `${k.grants.length} grants` }) }),
    effective: k => {
      const g0 = k.global[0], gr = k.grants[0];
      const gRole = k.roles.find(r => r.name === g0.role), rRole = k.roles.find(r => r.name === gr.role);
      const allows = a => gRole.actions.includes(a) || rRole.actions.includes(a);
      const n = k.actions.filter(allows).length;
      return panel({ c: azPoint("effective"), title: `Effective access · <span class="mono">${g0.user}</span>`, meta: `${n} of ${k.actions.length}`, flush: true,
        body: `<div class="dim" style="padding:10px 14px;font-size:12.5px">Global role: ${g0.role} · Resource role: ${gr.role} on ${gr.resource}</div>` +
          table({ pager: false, filters: [{ k: "User", v: g0.user }, { k: "Resource", v: gr.resource }], cols: [{ label: "Action" }, { label: "Allowed" }, { label: "Global role" }, { label: "Resource role" }],
            rows: k.actions.map(a => [`<span class="mono">${a}</span>`, `<span class="toggle ${allows(a) ? "on" : ""}" style="cursor:default"></span>`,
              gRole.actions.includes(a) ? `<span class="mono">${gRole.name}</span>` : `<span class="muted">—</span>`, rRole.actions.includes(a) ? `<span class="mono">${rRole.name}</span>` : `<span class="muted">—</span>`]) }) });
    },
  };
  P.authzKind = {
    meta: { nav: "authz", crumbs: [plat, ["Access control", "authz.html"], ["Resource kind"]] },
    render: () => {
      const q = new URLSearchParams(location.search);
      const k = az(q.get("k"));
      const want = P.tab || q.get("tab");
      const active = AZ_TABS.some(t => t.id === want) ? want : "roles";
      P.authzKind.meta.crumbs = [plat, ["Access control", "authz.html"], [esc(k.kind)]];
      const tabBar = AZ_TABS.map(t => frag({ module: t.module, point: "entity.authzkind.tab", prim: t.prim }, `<button class="tab ${t.id === active ? "on" : ""}" onclick="PAGES.tab='${t.id}';REG.render()">${t.label}</button>`, { inline: true, tag: "span" })).join("");
      const head = frag({ module: "authz", point: "entity.authzkind.header", prim: "EntityDetail" }, `<section class="panel" style="margin-bottom:12px"><div class="entity-head">${UI.avatar({ name: k.kind, color: "var(--accent)" }, true)}<div class="grow"><div class="row"><h1>${esc(k.kind)}</h1>${k.actions.map(a => `<span class="tag">${a}</span>`).join(" ")}</div><div class="entity-facts"><span>Owned by ${k.owner} · creator role ${k.creator} · revision ${k.revision}</span></div></div></div><div class="tabs">${tabBar}</div></section>`, { left: true });
      return head + azTab[active](k);
    },
  };
})();

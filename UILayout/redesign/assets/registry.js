// Mock module manifests: what each module contributes to which extension point.
window.REG = (() => {
  const { icon, esc } = UI;
  const D = DATA;

  // nav.section — sections are declared once (by any module) and ordered by `order`.
  const sections = [
    { id: "overview", label: "Overview", order: 0, owner: "portal" },
    { id: "users", label: "Users", order: 10, owner: "accounts" },
    { id: "lorehub", label: "LoreHub", order: 20, owner: "lorehub" },
    { id: "economy", label: "Economy", order: 30, owner: "wallet" },
    { id: "shop", label: "Shop", order: 35, owner: "store" },
    { id: "storefront", label: "Storefront (buyer view)", order: 36, owner: "store" },
    { id: "platform", label: "Platform", order: 40, owner: "portal" },
    { id: "design", label: "Design system", order: 90, owner: "portal" },
  ];
  // nav.entry
  const nav = [
    { module: "portal", section: "overview", id: "dashboard", label: "Dashboard", icon: "home", href: "index.html" },
    { module: "accounts", section: "users", id: "users", label: "Users", icon: "users", href: "users.html", count: "214,903" },
    { module: "characters", section: "users", id: "characters", label: "Characters", icon: "swords", href: "characters.html", count: String(D.characters.length) },
    { module: "groups", section: "users", id: "groups", label: "Groups", icon: "group", href: "groups.html", count: String(D.groups.length) },
    { module: "lorehub", section: "lorehub", id: "lorehub.repos", label: "Repositories", icon: "repo", href: "lore-repos.html", count: "6" },
    { module: "lorehub", section: "lorehub", id: "lorehub.permissions", label: "Permissions", icon: "shield", href: "lore-permissions.html" },
    { module: "lorehub", section: "lorehub", id: "lorehub.locks", label: "Locks", icon: "lock", href: "lore-locks.html", count: "26", countTone: "warn" },
    { module: "lorehub", section: "lorehub", id: "lorehub.server", label: "Server instance", icon: "server", href: "lore-server.html" },
    { module: "lorehub", section: "lorehub", id: "lorehub.events", label: "Events", icon: "activity", href: "lore-events.html" },
    { module: "lorehub", section: "lorehub", id: "lorehub.billing", label: "Billing & usage", icon: "chart", href: "lore-billing.html" },
    { module: "wallet", section: "economy", id: "economy", label: "Currencies & ledger", icon: "coins", href: "economy.html", down: true },
    { module: "inventory", section: "economy", id: "items", label: "Item catalog", icon: "box", href: "items.html" },
    { module: "store", section: "shop", id: "store.orders", label: "Orders", icon: "list", href: "store-orders.html", count: "4", countTone: "alert" },
    { module: "store", section: "shop", id: "store.payouts", label: "Payouts", icon: "coins", href: "store-payouts.html", count: "3", countTone: "warn" },
    { module: "store", section: "shop", id: "store.extras", label: "Extras", icon: "box", href: "store-extras.html" },
    { module: "store", section: "shop", id: "store.products", label: "Products & offers", icon: "box", href: "store-products.html" },
    { module: "subscriptions", section: "shop", id: "subscriptions", label: "Subscriptions", icon: "refresh", href: "shop-subscriptions.html", count: "1", countTone: "warn" },
    { module: "giftcards", section: "shop", id: "gift-cards", label: "Gift cards", icon: "coins", href: "gift-cards.html" },
    { module: "store", section: "shop", id: "store.providers", label: "Payment providers", icon: "key", href: "store-providers.html" },
    { module: "shipping", section: "shop", id: "shipping", label: "Shipping", icon: "send", href: "shipping.html", count: "2", countTone: "warn" },
    { module: "shipping", section: "shop", id: "returns", label: "Returns", icon: "refresh", href: "shop-returns.html", count: "1", countTone: "warn" },
    { module: "erp", section: "shop", id: "erp", label: "ERP", icon: "server", href: "erp.html", count: "2", countTone: "warn" },
    { module: "store", section: "storefront", id: "sf.catalog", label: "Catalog", icon: "grid", href: "shop-catalog.html" },
    { module: "store", section: "storefront", id: "sf.product", label: "Product", icon: "box", href: "shop-product.html" },
    { module: "store", section: "storefront", id: "sf.cart", label: "Cart", icon: "coins", href: "shop-cart.html" },
    { module: "store", section: "storefront", id: "sf.checkout", label: "Checkout", icon: "send", href: "shop-checkout.html" },
    { module: "store", section: "storefront", id: "sf.orders", label: "My orders", icon: "list", href: "shop-orders.html" },
    { module: "apikeys", section: "platform", id: "apikeys", label: "API keys", icon: "key", href: "apikeys.html" },
    { module: "authz", section: "platform", id: "authz", label: "Access control", icon: "shield", href: "authz.html" },
    { module: "mail", section: "platform", id: "mail", label: "Mail outbox", icon: "mail", href: "mail.html", count: "312", countTone: "warn" },
    { module: "scheduler", section: "platform", id: "scheduler", label: "Scheduler", icon: "clock", href: "scheduler.html" },
    { module: "config", section: "platform", id: "config", label: "Config & flags", icon: "sliders", href: "config.html" },
    { module: "tracker", section: "platform", id: "tracker-vocabulary", label: "Tracker vocabulary", icon: "list", href: "tracker-vocabulary.html" },
    { module: "audit", section: "platform", id: "audit", label: "Audit log", icon: "list", href: "audit.html" },
    { module: "core.events", section: "platform", id: "events", label: "Event plane", icon: "zap", href: "events.html", count: "1 paused", countTone: "alert" },
    { module: "portal", section: "design", id: "catalog", label: "Primitive catalog", icon: "book", href: "catalog.html" },
    { module: "portal", section: "design", id: "states", label: "Panel states", icon: "grid", href: "states.html" },
  ];

  // search.provider — each provider answers independently; one may time out.
  const search = [
    { module: "accounts", kind: "user", label: "Users", icon: "user", results: q => D.users.filter(u => !q || u.handle.toLowerCase().includes(q) || u.name.toLowerCase().includes(q)).slice(0, 5).map(u => ({ title: u.handle, sub: `${u.kind} · ${u.id.slice(0, 8)}`, right: u.status, href: `user.html?u=${u.handle}` })) },
    { module: "lorehub", kind: "repository", label: "Lore repositories", icon: "repo", results: q => D.repos.filter(r => !q || r.name.includes(q)).slice(0, 4).map(r => ({ title: r.name, sub: `${r.branches} branches · default ${r.branch}`, right: `${r.locks} locks`, href: `lore-repo.html?r=${r.name}` })) },
    { module: "apikeys", kind: "apikey", label: "API keys", icon: "key", results: q => D.apiKeys.filter(k => !q || k.name.includes(q) || k.id.includes(q)).slice(0, 3).map(k => ({ title: k.name, sub: `${k.id} · role ${k.role}`, right: k.status, href: "apikeys.html" })) },
    { module: "wallet", kind: "transaction", label: "Wallet transactions", icon: "coins", timeout: true },
  ];

  // dashboard.tile
  const tiles = [
    { module: "accounts", label: "Active users (24 h)", value: "38,412", href: "users.html" },
    { module: "storage", label: "Cloud saves used", value: "1.82", unit: "TB", delta: "10,000 slots / user" },
    { module: "mail", label: "Mail queue", value: "312", href: "mail.html" },
    { module: "core.events", label: "Paused subscriptions", value: "1", unit: "/ 7", delta: '<span class="down">inventory.character-created.v1</span>', href: "events.html" },
    { module: "wallet", label: "Embers spent (24 h)", value: "1.94 M", state: "error" },
  ];

  // dashboard.attention — modules surface things needing an operator.
  const attention = [
    { module: "wallet", tone: "err", icon: "alert", title: "wallet-svc unavailable", text: "7 restarts in 15 min; grants and ledger are offline.", href: "economy.html", action: "Open" },
    { module: "core.events", tone: "err", icon: "zap", title: "Subscription paused by poison event", text: "inventory.character-created.v1 stopped · 118 behind.", href: "events.html", action: "Resolve" },
  ];

  // entity.user.tab — the entity detail for kind "user" is built from these.
  const userTabs = [
    { module: "accounts", id: "profile", label: "Profile & identities", prim: "PropertyList + DataTable" },
    { module: "accounts", id: "agents", label: "Agents", prim: "DataTable", when: u => u.kind !== "agent", count: u => D.users.filter(a => a.parent === u.handle).length },
    { module: "characters", id: "characters", label: "Characters", prim: "DataTable", count: u => D.characters.filter(c => c.user_id === u.id).length },
    { module: "wallet", id: "wallet", label: "Wallet", prim: "KpiTile + DataTable", state: "error" },
    { module: "inventory", id: "inventory", label: "Inventory", prim: "DataTable", count: u => D.holdings.filter(h => h.owner_type === "user" ? h.owner_id === u.id : D.characters.some(c => c.id === h.owner_id && c.user_id === u.id)).length },
    { module: "friends", id: "friends", label: "Friends", prim: "DataTable", count: () => 12 },
    { module: "groups", id: "groups", label: "Groups", prim: "DataTable", count: u => D.memberships.filter(m => m.user_id === u.id).length },
    { module: "storage", id: "saves", label: "Cloud saves", prim: "DataTable", readonly: true },
    { module: "notifications", id: "inbox", label: "Inbox", prim: "Timeline", count: () => 4 },
    { module: "lorehub", id: "repositories", label: "Repositories", prim: "PropertyList + DataTable", when: u => !!u.loreRole },
  ];

  // entity.user.summary_field — facts shown in the entity header.
  const userFacts = [
    { module: "accounts", render: u => `${icon("hash")} <span class="mono">${u.id.slice(0, 8)}</span>` },
    { module: "accounts", render: u => u.parent ? `${icon("user")} Agent of ${UI.userCell(u.parent)}` : "" },
    { module: "accounts", render: u => u.status === "suspended" ? `${icon("ban")} suspended by ${u.suspendedBy === "parent" ? "parent" + (u.suspendedNote ? " (" + u.suspendedNote + ")" : "") : "operator"}` : "" },
    { module: "accounts", render: u => `${icon("clock")} joined ${u.created}` },
    { module: "characters", render: u => `${icon("swords")} ${D.characters.filter(c => c.user_id === u.id).length} characters` },
    { module: "wallet", render: () => `<span style="color:var(--err)">${icon("alert")} wallet unavailable</span>` },
  ];

  // entity.character.tab — the character detail is built from these.
  const characterTabs = [
    { module: "characters", id: "overview", label: "Overview", prim: "PropertyList + RawRecord" },
    { module: "inventory", id: "items", label: "Items", prim: "DataTable", count: c => D.holdings.filter(h => h.owner_type === "character" && h.owner_id === c.id).length },
  ];
  // entity.character.summary_field
  const characterFacts = [
    { module: "characters", render: c => `${icon("hash")} <span class="mono">${c.id}</span>` },
    { module: "characters", render: c => `${icon("user")} owner ${UI.userCell(D.byId[c.user_id].handle)}` },
    { module: "characters", render: c => `${icon("clock")} created ${c.created_at}` },
  ];
  // entity.group.tab
  const groupTabs = [
    { module: "groups", id: "members", label: "Members", prim: "DataTable", count: g => D.memberships.filter(m => m.group_id === g.id && m.state === "member").length },
    { module: "groups", id: "pending", label: "Pending", prim: "DataTable", count: g => D.memberships.filter(m => m.group_id === g.id && m.state !== "member").length },
    { module: "groups", id: "overview", label: "Overview", prim: "RawRecord" },
  ];
  // entity.group.summary_field
  const groupFacts = [
    { module: "groups", render: g => `${icon("hash")} <span class="mono">${g.id}</span>` },
    { module: "groups", render: g => `${icon("user")} creator ${UI.userCell(D.byId[g.creator_id].handle)}` },
    { module: "groups", render: g => `${icon("clock")} created ${g.created_at}` },
    { module: "groups", render: g => { const n = D.memberships.filter(m => m.group_id === g.id && m.state === "member").length; return `${icon("users")} ${n} ${n === 1 ? "member" : "members"}`; } },
    { module: "groups", render: g => `${icon("inbox")} ${D.memberships.filter(m => m.group_id === g.id && m.state !== "member").length} pending` },
  ];

  // entity.user.header_action
  const userHeaderActions = [
    { module: "notifications", label: "Notify", icon: "send", run: "UI.toast('Compose notification…','info')" },
    { module: "accounts", label: "Suspend", icon: "ban", danger: true, when: u => u.status !== "suspended", run: "PAGES.suspend()" },
    { module: "accounts", label: "Enable", icon: "check", when: u => u.status === "suspended", run: "PAGES.enable()" },
  ];

  // entity.user.row_action — grouped per module in the row menu.
  const userRowActions = [
    { module: "accounts", items: [
      { label: "Open detail", icon: "external", run: "location.href='user.html?u=$'" },
      { label: "Suspend account…", icon: "ban", when: u => u.status !== "suspended", run: "PAGES.suspend('$')" },
      { label: "Enable account…", icon: "check", when: u => u.status === "suspended", run: "PAGES.enable('$')" },
      { label: "Delete account…", icon: "trash", danger: true, run: "PAGES.deleteAccount('$')" },
    ] },
    { module: "wallet", note: "unavailable", items: [
      { label: "Grant currency…", icon: "gift", disabled: "wallet module unavailable" },
      { label: "Revoke currency…", icon: "coins", disabled: "wallet module unavailable" },
    ] },
    { module: "inventory", items: [{ label: "Grant item…", icon: "box", run: "PAGES.grantItem('$')" }] },
    { module: "notifications", items: [{ label: "Send notification…", icon: "send", run: "UI.toast('Compose notification…','info')" }] },
    { module: "lorehub", when: u => !!u.loreRole, items: [
      { label: "Release all locks…", icon: "unlock", danger: true, run: "PAGES.releaseAll('$')" },
    ] },
  ];

  UI.defineMenu("user", handle => {
    const u = D.byHandle[handle];
    return userRowActions.filter(g => !g.when || g.when(u)).map(g => ({
      c: { module: g.module, point: "entity.user.row_action", prim: "MenuAction" },
      label: g.module, note: g.note ? `<span style="color:var(--err)">${g.note}</span>` : "",
      items: g.items.filter(it => !it.when || it.when(u)).map(it => ({ ...it, run: (it.run || "").replace(/\$/g, handle) })),
    }));
  });

  // ---------- shell ----------
  const healthDown = D.services.filter(s => s.state !== "running");

  function sidebar(active) {
    const groups = sections.slice().sort((a, b) => a.order - b.order).map(s => {
      const items = nav.filter(n => n.section === s.id);
      if (!items.length) return "";
      const entries = items.map(n => UI.frag({ module: n.module, point: "nav.entry", prim: "NavEntry" },
        `<a class="nav-item ${n.id === active ? "active" : ""} ${n.down ? "down" : ""}" href="${n.href}" title="${n.down ? "wallet module unavailable" : ""}">${icon(n.icon)}<span>${esc(n.label)}</span>${n.count && !n.down ? `<span class="count ${n.countTone || ""}">${esc(n.count)}</span>` : ""}</a>`, { inline: true })).join("");
      return UI.frag({ module: s.owner, point: "nav.section", prim: "NavSection" }, `<div class="nav-section"><div class="nav-title">${esc(s.label)}</div>${entries}</div>`);
    }).join("");
    return `<aside class="sidebar"><div class="brand"><div class="brand-mark">S</div><div><div class="brand-name">Swarog Admin</div><div class="brand-sub">emberline-prod</div></div></div><nav class="nav">${groups}</nav><div class="sidebar-foot"><div class="me">${UI.avatar(D.byHandle["marta.k"])}<div class="grow"><div style="font-weight:500">Marta Kowalczyk</div><div class="muted" style="font-size:11.5px">operator · admin.users</div></div></div></div></aside>`;
  }

  function topbar(crumbs) {
    const cr = crumbs.map((c, i) => i === crumbs.length - 1 ? `<span class="cur">${c[0]}</span>` : `<a href="${c[1]}">${c[0]}</a><span class="sep">/</span>`).join("");
    const states = ["", "loading", "empty", "error", "stale", "readonly", "denied"];
    return `<header class="topbar">
      <button class="top-btn menu-toggle" onclick="document.body.classList.toggle('nav-open')" aria-label="Menu">${icon("menu")}</button>
      ${UI.frag({ module: "portal", point: "shell.breadcrumbs", prim: "Breadcrumbs" }, `<div class="crumbs">${cr}</div>`, { inline: true, style: "min-width:0" })}
      <button class="search-trigger" onclick="REG.openSearch()">${icon("search")}<span class="grow" style="text-align:left">Search users, repositories, keys…</span><span class="kbd">Ctrl K</span></button>
      <button class="top-btn" id="health-btn" onclick="REG.healthPop(event)" title="System health"><span class="health-pill"><span class="dot err"></span><span class="hide-tablet">${D.services.length - healthDown.length}/${D.services.length} healthy</span></span></button>
      <span class="devbar">
        <select class="select" title="Preview panel state (mockup only)" onchange="REG.setForce(this.value)">${states.map(s => `<option value="${s}" ${UI.state.force === s ? "selected" : ""}>${s ? "State: " + s : "State: as designed"}</option>`).join("")}</select>
        <button class="top-btn ${UI.state.annot ? "on" : ""}" id="annot-btn" onclick="REG.toggleAnnot()" title="Outline every contributed fragment">${icon("layers")}<span class="hide-tablet">Show contributions</span></button>
        <div class="width-switch" role="group" aria-label="Page width">${["standard", "wide", "full"].map(w => `<button type="button" data-w="${w}" aria-pressed="${width() === w}" onclick="REG.setWidth('${w}')">${w[0].toUpperCase() + w.slice(1)}</button>`).join("")}</div>
        <button class="top-btn" onclick="REG.toggleTheme()" aria-label="Toggle theme">${icon(UI.state.theme === "dark" ? "sun" : "moon")}</button>
      </span>
    </header>`;
  }

  function legend() {
    const mods = [...new Set([...document.querySelectorAll(".page .frag, .sidebar .frag")].map(f => f.dataset.module))];
    const points = [...new Set([...document.querySelectorAll(".page .frag")].map(f => f.dataset.point))];
    return `<b style="color:var(--text)">Contributions on this screen:</b> ${mods.map(m => `<span><span class="sw" style="background:${UI.MODULE_COLORS[m] || "#475569"}"></span>${esc(m)}</span>`).join("")}<span class="muted">· extension points: ${points.map(p => `<span class="tag">${esc(p)}</span>`).join(" ")}</span>`;
  }

  let pageFn = null, pageMeta = null;
  function mount(meta, fn) {
    pageMeta = meta; pageFn = fn;
    render();
    document.addEventListener("keydown", e => {
      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "k") { e.preventDefault(); openSearch(); }
      if (e.key === "Escape") { UI.closeModal(); UI.closePop(); }
    });
    if (new URLSearchParams(location.search).get("search")) openSearch(new URLSearchParams(location.search).get("search"));
  }
  function render() {
    const scroll = document.querySelector(".main")?.scrollTop || 0;
    document.body.classList.toggle("annot", UI.state.annot);
    const content = pageFn();
    document.body.innerHTML = `<div class="app">${sidebar(pageMeta.nav)}${topbar(pageMeta.crumbs)}<main class="main"><div class="page"><div class="annot-legend"></div>${content}</div></main></div>`;
    document.querySelector(".annot-legend").innerHTML = legend();
    document.querySelector(".main").scrollTop = scroll;
    document.title = `${document.querySelector(".topbar .cur").textContent} · Swarog Admin`;
    pageMeta.after?.();
  }

  function setForce(v) { UI.state.force = v; render(); }
  function toggleAnnot() { UI.state.annot = !UI.state.annot; try { localStorage.setItem("swg.annot", UI.state.annot ? "1" : "0"); } catch (e) { /* ignore */ } render(); }
  function width() { let w = "standard"; try { w = localStorage.getItem("swg.width") || w; } catch (e) { /* ignore */ } w = ["standard", "wide", "full"].includes(w) ? w : "standard"; document.documentElement.dataset.width = w; return w; }
  function setWidth(w) { try { localStorage.setItem("swg.width", w); } catch (e) { /* ignore */ } document.documentElement.dataset.width = w; render(); }
  function toggleTheme() { UI.state.theme = UI.state.theme === "dark" ? "light" : "dark"; document.documentElement.dataset.theme = UI.state.theme; try { localStorage.setItem("swg.theme", UI.state.theme); } catch (e) { /* ignore */ } render(); }

  function healthPop(ev) {
    const html = `<div class="popover-head">${icon("activity")} System health<span class="grow"></span><a href="index.html#health" style="font-weight:500;font-size:12px">All services</a></div>${UI.frag({ module: "portal", point: "shell.health", prim: "ServiceStatus" }, `<div class="pop-list">${UI.services(healthDown, { bars: false })}<div class="pop-row"><span class="dot ok" style="margin-top:4px"></span><div><div class="t">${D.services.length - healthDown.length} services healthy</div><div class="d">Probed every 10 s by the portal · last probe 2 s ago</div></div></div></div>`)}`;
    UI.popover(ev, html);
  }

  function openSearch(initial = "") {
    UI.closeModal();
    const s = document.createElement("div");
    s.className = "scrim";
    s.innerHTML = `<div class="palette" role="dialog" aria-label="Search"><div class="palette-in">${icon("search")}<input placeholder="Search users, repositories, API keys…" value="${esc(initial)}"><span class="kbd">Esc</span></div><div class="palette-scopes"><span class="filter-chip" style="background:var(--selected);color:var(--accent-fg)">All</span>${search.map(p => `<span class="filter-chip">${icon(p.icon)} ${esc(p.kind)}</span>`).join("")}</div><div class="palette-list"></div><div class="palette-foot"><span><span class="kbd">↑↓</span> navigate</span><span><span class="kbd">↵</span> open</span><span><span class="kbd">Tab</span> scope</span><span class="grow"></span><span>${search.length} search providers</span></div></div>`;
    s.addEventListener("click", e => { if (e.target === s) s.remove(); });
    document.body.appendChild(s);
    const input = s.querySelector("input");
    const list = s.querySelector(".palette-list");
    const draw = () => {
      const q = input.value.trim().toLowerCase();
      let first = true;
      list.innerHTML = search.map(p => {
        const c = { module: p.module, point: "search.provider", prim: "SearchResult" };
        if (p.timeout) return q ? UI.frag(c, `<div class="palette-group"><span>${esc(p.label)}</span><span>${esc(p.module)}</span></div><div class="palette-item" style="color:var(--text-3);cursor:default">${icon("alert")} Provider timed out after 800 ms — other results are unaffected <button class="btn sm" style="margin-left:auto" onclick="event.stopPropagation();UI.toast('Retrying wallet search…','info')">Retry</button></div>`) : "";
        const rs = p.results(q);
        if (!rs.length) return "";
        return UI.frag(c, `<div class="palette-group"><span>${esc(p.label)}</span><span>${esc(p.module)}</span></div>${rs.map(r => { const h = first; first = false; return `<a class="palette-item ${h ? "hl" : ""}" href="${r.href}" style="color:inherit;text-decoration:none">${icon(p.icon)}<div><div>${esc(r.title)}</div><div class="sub">${esc(r.sub)}</div></div><span class="right">${esc(r.right)}</span></a>`; }).join("")}`);
      }).join("") || `<div class="state compact"><div class="state-title">No matches</div><div class="state-detail">Try a handle, user id, repository or key name.</div></div>`;
    };
    input.addEventListener("input", draw);
    draw();
    input.focus();
  }

  return { sections, nav, search, tiles, attention, userTabs, userFacts, characterTabs, characterFacts, groupTabs, groupFacts, userHeaderActions, userRowActions, mount, render, setForce, toggleAnnot, toggleTheme, setWidth, healthPop, openSearch };
})();

// Shop admin pages: store (products, orders, providers), shipping, erp. Spec for the admin ports of steps 10b/10c/11.
(() => {
  const { icon, esc, panel, table, kpi, frag, badge, props, rowMenuBtn } = UI;
  const D = DATA;
  const S = D.shop;
  const P = window.PAGES;
  const pg = (module, prim) => ({ module, point: "page", prim });
  const shop = ["Shop", "store-orders.html"];
  const qs = () => new URLSearchParams(location.search);
  const m = (n, c) => S.money(n, c);
  const mono = t => `<span class="mono">${esc(t)}</span>`;
  const dim = t => `<span class="dim">${esc(t)}</span>`;
  const dash = `<span class="muted">—</span>`;
  const none = t => `<span class="muted">${t}</span>`;
  // A secret is never shown back: a badge says set / not set, the field only replaces it.
  const secretField = (o) => `<div class="field"><label class="field-label">${esc(o.label)} <span class="tag">write-only</span></label>
<div class="row" style="gap:8px;align-items:center">${o.set ? badge("set", "ok") : badge("not set", "warn")}
  ${o.set && o.updated ? dim("replaced " + o.updated) : ""}</div>
<div class="row" style="gap:8px;margin-top:6px"><input class="input" type="password" autocomplete="off" style="width:320px" placeholder="${o.set ? "Replace the secret…" : "Enter the secret…"}">
  <button class="btn primary" onclick="UI.toast('${o.set ? "Secret replaced" : "Secret set"}')">${o.set ? "Replace" : "Set"}</button></div>
<div class="muted" style="font-size:12px;margin-top:4px">${o.help}</div></div>`;
  const orderTone = { pending: "info", paid: "ok", fulfilled: "ok", refunded: "", chargeback: "err", cancelled: "" };
  const reasonLabel = { out_of_stock: "out of stock", paid_after_cancel: "paid after cancel", refund_failed: "refund failed", payment_mismatch: "payment mismatch" };
  const reasonTone = { out_of_stock: "warn", paid_after_cancel: "err", refund_failed: "err", payment_mismatch: "err" };

  // ---------- store: products and offers ----------
  UI.defineMenu("product", ref => {
const p = S.products.find(x => x.ref === ref);
return [{ c: { module: "store", point: "entity.product.row_action", prim: "MenuAction" }, label: "store", items: p.source === "erp" ? [
  { label: "Owned by the ERP: edit it there", icon: "lock", disabled: "ERP products are synced, not edited in the portal" },
] : [
  { label: "Edit offer…", icon: "edit", run: "UI.toast('Offer form…','info')" },
  { label: "Set stock level…", icon: "box", run: "UI.toast('Stock level…','info')" },
  { label: p.retired ? "Already retired" : "Retire product…", icon: "ban", danger: true, disabled: p.retired ? "retired products stay retired" : undefined, run: "UI.toast('Retire…','info')" },
] }];
  });
  UI.defineMenu("family", id => [{ c: { module: "store", point: "table.products.families.row_action", prim: "MenuAction" }, label: "store", items: [
{ label: "Edit shop texts…", icon: "edit", run: `PAGES.shopTexts('${id}')` },
  ] }]);
  // An empty field shows the feed's text, which the placeholder gives; saving checks the revision the form was opened at.
  P.shopTexts = id => {
const f = S.families.find(x => x.id === id);
const t = f.texts;
const empty = (local, plain) => [0, 1].map(i => local[i] ? `From the feed: ${local[i]}` : local[1 - i] ? `The shop shows the ${["Polish", "English"][1 - i]} text while this is empty` : plain ? `While both languages are empty: ${plain}` : "");
const pair = (key, label, cap, o = {}) => ["Polish", "English"].map((side, i) => ({ label: `${label} (${side})`, value: t[key][i], help: `At most ${cap} bytes; a Polish letter such as ż takes two.`, ...o, ...(o.empty ? { placeholder: o.empty[i] } : {}) }));
UI.modal(`${frag({ module: "store", point: "page", prim: "Form" }, `<div class="modal-head"><div class="modal-icon ok">${icon("edit")}</div><div><h2>Shop texts: ${esc(f.name)}</h2></div></div><div class="modal-body">${UI.form({ actions: false, fields: [
  ...pair("name", "Name", 200, { empty: empty(f.feed || ["", ""], f.name) }), ...pair("tagline", "Tagline", 200), ...pair("badge", "Badge", 40),
  ...pair("description", "Description", 4000, { type: "textarea", typeName: "text", empty: empty(["", ""], f.variants > 1 ? "each variant's own from the feed" : "") }), ...pair("care", "Care", 4000, { type: "textarea", typeName: "text" }),
  { label: "Tags", type: "textarea", typeName: "text", value: t.tags, help: "One per line, Polish | English; a side may stay empty. At most 12 tags of 40 bytes." },
  { label: "Specs", type: "textarea", typeName: "text", value: t.specs, help: "One per line, label: value, Polish | English; a side may stay empty. At most 24 lines and 4096 bytes in all, a label 60 and a value 120." },
] })}<div class="muted" style="font-size:12px;margin-top:10px">${f.from ? `Written for product ${esc(f.from)} while it stood alone; saving keeps them for the family. ` : ""}${f.held ? `Product ${esc(f.held)} has texts of its own, held back until its sale starts on 2027-02-01 09:00 UTC; after that they show here, unless the family has its own. ` : ""}An empty field shows the feed's text in its language, or else the text in the other language.</div></div>`, { left: true })}<div class="modal-foot"><button class="btn" onclick="UI.closeModal()">Cancel</button><button class="btn primary" onclick="UI.closeModal();UI.toast('Shop texts saved')">Save texts</button></div>`);
  };
  P.storeProducts = {
meta: { nav: "store.products", crumbs: [shop, ["Products & offers"]] },
render: () => {
  const st = S.products;
  const k = [
    kpi({ c: pg("store", "KpiTile"), label: "Products", icon: "box", value: String(st.length), delta: `${st.filter(p => p.retired).length} retired` }),
    kpi({ c: pg("store", "KpiTile"), label: "From the ERP", icon: "server", value: String(st.filter(p => p.source === "erp").length), delta: "synced, read-only here" }),
    kpi({ c: pg("store", "KpiTile"), label: "Own", icon: "edit", value: String(st.filter(p => p.source === "own").length), delta: "created in the portal" }),
    kpi({ c: pg("store", "KpiTile"), label: "Out of stock", icon: "alert", value: String(st.filter(p => p.level === 0 && !p.retired).length), delta: "level 0" }),
  ].join("");
  const t = panel({ c: pg("store", "DataTable"), flush: true, title: "Products and offers", meta: String(st.length),
    tools: `<button class="btn primary" onclick="UI.toast('New own product form…','info')">${icon("plus")} New own product</button>`,
    body: table({ searchPlaceholder: "Title or reference", filters: [{ k: "Source", v: "any" }, { k: "State", v: "any" }],
      cols: [{ label: "Product" }, { label: "Reference" }, { label: "Source" }, { label: "Price", num: true }, { label: "Offer" }, { label: "Window" }, { label: "Stock", num: true }, { label: "Held", num: true }, { label: "" }],
      rows: st.map(p => [`<span style="font-weight:500">${esc(p.title)}</span><div class="muted" style="font-size:11.5px">${p.id} · ${p.kind || "physical"}</div>`, mono(p.ref),
        badge(p.source, p.source === "erp" ? "info" : ""), `<span class="mono">${m(p.price, p.currency)}</span>`,
        p.retired ? badge("retired", "") + `<div class="muted" style="font-size:11.5px">${p.retired}</div>` : p.active ? badge("active", "ok") : badge("inactive", "warn"),
        p.from || p.until ? `<span class="dim">${p.from || "…"} → ${p.until || "…"}</span>` : dash,
        p.level === 0 ? `<span style="color:var(--err);font-weight:600">0</span>` : String(p.level), p.held ? String(p.held) : dash, ""]),
      rowMenu: (r, i) => rowMenuBtn("product", st[i].ref), total: `${st.length} products`, page: "1 / 1" }) });
  const wrote = f => f.from ? badge(`from ${f.from}`, "info") : f.at ? badge("written", "ok") : dash;
  const shown = f => ["PL", "EN"].map((lang, i) => [lang, f.texts.name[i] || (f.feed || [])[i]]).filter(([, n]) => n).map(([lang, n]) => `${lang} ${esc(n)}`).join("<br>") || dash;
  const fam = panel({ c: pg("store", "DataTable"), flush: true, title: "Families and shop texts",
    body: `<div class="banner info">${icon("info")} The shop's own words, one row per family or per product standing alone. They win over the feed's texts field by field, and a sync never changes them.</div>` + table({ searchPlaceholder: "Name or reference",
      cols: [{ label: "Family" }, { label: "Reference" }, { label: "Source" }, { label: "Variants", num: true }, { label: "Name in the shop" }, { label: "Shop texts" }, { label: "Edited" }, { label: "" }],
      rows: S.families.map(f => [`<span style="font-weight:500">${esc(f.name)}</span><div class="muted" style="font-size:11.5px">${f.id}</div>`, mono(f.ref), badge(f.source, "info"),
        `${f.variants}<div class="muted" style="font-size:11.5px">${f.onSale} on sale</div>`, shown(f), wrote(f), f.at ? dim(f.at) + `<div class="muted" style="font-size:11.5px">${f.by}</div>` : dash, ""]),
      rowMenu: (r, i) => rowMenuBtn("family", S.families[i].id), total: `${S.families.length} families`, page: "1 / 1" }) });
  const note = `<div class="banner info">${icon("info")} ERP products come from the sync and cannot be edited here; their price, active flag and stock level follow the ERP. Skipped invalid ERP products are listed on the <a href="erp.html">ERP page</a>.</div>`;
  return P.head("Products & offers", "The store catalog: a product, its fiat offer and its stock level.", "") + note + `<div class="grid g-tiles" style="margin:12px 0">${k}</div><div class="stack">${t}${fam}</div>`;
},
  };

  // ---------- store: orders ----------
  P.refundByRef = (provider, ref) => {
const mm = S.mismatches.find(x => x.ref === ref);
const paid = S.orders.find(o => ref && o.ref === ref);
UI.modal(`${frag({ module: "store", point: "page", prim: "Form" }, `<div class="modal-head"><div class="modal-icon warn">${icon("coins")}</div><div><h2>Refund payment ${esc(ref)}</h2><div class="muted" style="font-size:12px">Refunds by payment ref, with the payment provider ${esc(provider)}.</div></div></div><div class="modal-body">${UI.form({ actions: false, fields: [
  { label: "Provider", value: provider, mono: true, disabled: true },
  { label: "Payment ref", value: ref, mono: true, required: true, help: "The payment to refund; it may belong to an order or sit in the mismatch list." },
  { label: "Amount", value: mm ? m(mm.amount, mm.currency) : "full payment", disabled: true, help: "The store refunds the whole payment." + (paid && paid.card ? ` Back to the gift card: ${m(paid.card.amount, paid.currency)}.` : "") },
] })}${mm ? `<div class="banner info" style="margin-top:10px">${icon("info")} After the provider verifies the refund, the <span class="tag">payment_mismatch</span> reason on ${esc(mm.order)} is cleared and its mismatch row is removed. The refund stays in the refund history.</div>` : ""}</div>`, { left: true })}<div class="modal-foot"><button class="btn" onclick="UI.closeModal()">Cancel</button><button class="btn danger" onclick="UI.closeModal();UI.toast('Refund requested')">Request refund</button></div>`);
  };
  const sub = text => `<div class="muted" style="font-size:11.5px">${text}</div>`;
  // Only a paid order's customer still waits; the choice stays on the order after it.
  const choiceLabel = o => o.choice === "refund" ? "customer asked for money back" : o.state === "paid" ? "customer waits" : "customer chose to wait";
  // The operator alone gives the card's part back after a dispute, once; the bank decides only about the provider's part.
  P.returnCard = id => { const o = S.orders.find(x => x.id === id); UI.modal(`${frag({ module: "store", point: "table.row", prim: "Form" }, `<div class="modal-head"><div class="modal-icon info">${icon("coins")}</div><div><h2>Give the gift card its part back</h2><div class="muted" style="font-size:12px">${m(o.card.left, o.currency)} goes back to the gift card of the customer, once. The bank decides only about the part paid at the payment provider, and this does not change it.</div></div></div><div class="modal-body">${UI.form({ actions: false, fields: [{ label: "Why", required: true, value: "", help: "Kept with the order and in the audit log. Write no personal details here." }] })}</div>`, { left: true })}<div class="modal-foot"><button class="btn" onclick="UI.closeModal()">Cancel</button><button class="btn primary" onclick="UI.closeModal();UI.toast('The gift card gets its part back')">Give back</button></div>`); };
  const cardPart = o => o.card ? sub(`${m(o.card.amount, o.currency)} from a gift card <a href="gift-cards.html?c=${o.card.id}">${esc(o.card.number)}</a>`) + o.card.lines.map(sub).join("") : "";
  const ordActions = o => {
if (o.card && o.card.left) return `<span class="row" style="justify-content:flex-end;gap:4px"><button class="btn sm" onclick="PAGES.returnCard('${o.id}')">${icon("coins")} Give the gift card its part back…</button></span>`;
const ref = o.ref || (S.mismatches.find(x => x.order === o.id) || {}).ref;
if (!o.attention.length || !ref) return "";
return `<span class="row" style="justify-content:flex-end;gap:4px"><button class="btn sm danger" onclick="PAGES.refundByRef('fake','${ref}')">${icon("coins")} Refund</button></span>`;
  };
  P.storeOrders = {
meta: { nav: "store.orders", crumbs: [shop, ["Orders"]] },
render: () => {
  const after = qs().get("stage") === "after";
  const tab = P.ordTab || "attention";
  // After a verified refund of the mismatch payment: reason and mismatch row gone, refund kept in the history.
  const orders = S.orders.map(o => after && o.id === "o-79a0" ? { ...o, attention: [] } : o);
  const mism = after ? [] : S.mismatches;
  const hist = after ? [S.mismatchRefund, ...S.refunds] : S.refunds;
  const counts = [["attention", "Needs attention", orders.filter(o => o.attention.length).length], ["pending", "Pending", orders.filter(o => o.state === "pending").length], ["paid", "Paid", orders.filter(o => o.state === "paid").length], ["fulfilled", "Fulfilled", orders.filter(o => o.state === "fulfilled").length], ["closed", "Refunded, chargeback, cancelled", orders.filter(o => ["refunded", "chargeback", "cancelled"].includes(o.state)).length]];
  const waits = P.ordCustomer === "waits";
  const list = orders.filter(o => !waits || (o.state === "paid" && o.choice === "wait")).filter(o => tab === "attention" ? o.attention.length : tab === "closed" ? ["refunded", "chargeback", "cancelled"].includes(o.state) : o.state === tab);
  const stageBar = `<div class="banner ${after ? "ok" : "info"}">${icon(after ? "check" : "info")} Page state: <b>${after ? "after the verified refund of pay_fk_c409" : "before refunding the mismatch payment pay_fk_c409"}</b>. <a href="store-orders.html?stage=${after ? "before" : "after"}" style="margin-left:8px">Show ${after ? "before" : "after"}</a></div>`;
  const waitNote = `<div class="muted" style="font-size:12px;padding:8px 14px">An order marked out of stock stays in the queue until its money is refunded in full. A customer who asks for the money back is refunded without an operator. A customer's choice to wait is shown on the order, and the automatic refund after STORE_AUTO_REFUND_AFTER skips it.</div>`;
  const q = panel({ c: pg("store", "WorkQueue"), flush: true, title: "Orders", meta: "attention queue",
    body: `<div class="q-counts">${counts.map(([k, l, n]) => `<div class="q-count ${tab === k ? "on" : ""}" onclick="PAGES.ordTab='${k}';REG.render()"><div class="n">${n}</div><div class="l">${l}</div></div>`).join("")}</div>` +
      (list.length || waits ? table({ searchPlaceholder: "Order id, user or payment ref", filters: [P.pick("ordCustomer", "Customer", ["waits"], P.ordCustomer)],
        cols: [{ label: "Order" }, { label: "User" }, { label: "State" }, { label: "Needs attention" }, { label: "Total", num: true }, { label: "Payment" }, { label: "Created" }, { label: "" }],
        rows: list.map(o => [mono(o.id), UI.userCell(o.user), badge(o.state, orderTone[o.state]),
          o.attention.map(a => badge(reasonLabel[a.reason], reasonTone[a.reason]) + sub("since " + a.since)).join("") + (o.choice ? badge(choiceLabel(o), "info") + sub("chosen " + o.chosenAt) : "") || dash,
          `<span class="mono">${m(o.total, o.currency)}</span>` + (o.sums || []).map(t => sub(esc(t))).join(""), o.ref ? `<span class="tag">${o.provider}:${o.ref}</span>` + (o.method ? sub("paid by " + o.method) : "") + cardPart(o) : (S.mismatches.find(x => x.order === o.id) && !after ? none("unpaid; mismatch payment below") : none("no payment")),
          dim(o.at), ordActions(o)]),
        total: `${list.length} orders`, page: "1 / 1" }) : UI.stateBlock("empty", { title: "Nothing in this state", detail: "No order needs attention.", icon: "check", actions: "" })) + waitNote });
  const mp = panel({ c: pg("store", "DataTable"), flush: true, title: "Payment mismatches", meta: String(mism.length),
    body: mism.length ? table({ pager: false, cols: [{ label: "Payment" }, { label: "Order" }, { label: "Paid", num: true }, { label: "Why" }, { label: "Seen" }, { label: "" }],
      rows: mism.map(x => [`<span class="tag">${x.provider}:${x.ref}</span>`, mono(x.order), `<span class="mono">${m(x.amount, x.currency)}</span>`, esc(x.why) + (x.asked ? "<br>" + badge("customer asked for it back", "warn") + sub("asked " + x.asked) : ""), dim(x.at),
        `<span class="row" style="justify-content:flex-end;gap:4px"><button class="btn sm danger" onclick="PAGES.refundByRef('${x.provider}','${x.ref}')">${icon("coins")} Refund this payment</button></span>`]) })
      : UI.stateBlock("empty", { title: "No mismatched payments", detail: "A refund that the provider verified removed the row.", icon: "check", actions: "" }) });
  const rh = panel({ c: pg("store", "DataTable"), flush: true, title: "Refund history", meta: "by payment ref",
    tools: `<button class="btn sm" onclick="PAGES.refundByRef('fake','')">${icon("coins")} Refund by payment ref…</button>`,
    body: table({ pager: false, cols: [{ label: "Payment" }, { label: "Order" }, { label: "Amount", num: true }, { label: "State" }, { label: "Requested" }, { label: "Last error", wrap: true }],
      rows: hist.map(x => [`<span class="tag">${x.provider}:${x.ref}</span>`, mono(x.order), `<span class="mono">${m(x.amount, x.currency)}</span>`, badge(x.state, x.state === "done" ? "ok" : x.state === "parked" ? "err" : "info"),
        dim(x.at), x.err ? `<span class="mono" style="font-size:11.5px">${esc(x.err)}</span>` : (x.ref === "pay_fk_c409" ? none("mismatch cleared") : dash)]) }) });
  return P.head("Orders", "Orders, the attention queue and refunds by payment ref.", "") + stageBar + `<div class="stack" style="margin-top:12px">${q}${mp}${rh}</div>`;
},
  };

  // ---------- store: providers ----------
  P.storeProviders = {
meta: { nav: "store.providers", crumbs: [shop, ["Payment providers"]] },
render: () => {
  const unset = qs().get("secret") === "unset";
  const cards = S.providers.map(p => {
    const set = p.secretSet && !unset;
    return panel({ c: pg("store", "Form"), title: `${esc(p.label)} <span class="tag">${p.name}</span>`, meta: set ? badge("registered", "ok") : badge("not registered", "warn"),
      body: `<div style="padding:12px 14px">${props([["Provider", mono(p.name)], ["Webhook endpoint", mono(p.webhook)], ["Webhook inbox", `${p.inbox} events · last ${p.lastEvent}`], ["Checkout sessions", String(p.sessions)]])}
        ${p.fields ? p.fields.map(f => secretField({ label: f, set, help: "" })).join("") + `<div class="muted" style="font-size:12px;margin-top:6px">${esc(p.secretNote)}. Webhook endpoint: ${mono(p.webhook)}${set ? "" : ". Until both are set the provider stays unregistered and checkout cannot take payment."}</div>`
          : secretField({ label: "Webhook secret", set, help: p.secretNote + ". It is stored sealed and never shown back; enter a new value to replace it." + (set ? "" : " Without it the provider stays unregistered and checkout cannot take payment.") })}</div>` });
  }).join("");
  const sw = `<div class="banner info">${icon("info")} Secret state: <b>${unset ? "not set" : "set"}</b>. <a href="store-providers.html${unset ? "" : "?secret=unset"}" style="margin-left:8px">Show ${unset ? "set" : "not set"}</a></div>`;
  // The fake provider can restrict a payment to one method, so it alone has a switch here.
  const choices = panel({ c: pg("store", "DataTable"), flush: true, title: "Card or BLIK",
    body: `<div class="banner warn">${icon("alert")} Turn the choice on only after every store process runs this version and you have made a test payment with card and with BLIK at the provider. An older store process ignores the method.</div>` + table({ pager: false,
      cols: [{ label: "Provider" }, { label: "Choice" }, { label: "Methods" }, { label: "" }],
      rows: S.providers.map(p => p.restricts
        ? [mono(p.name), badge("off", ""), "card, BLIK", `<span class="row" style="justify-content:flex-end"><button class="btn sm" onclick="UI.toast('Card or BLIK form…','info')">${icon("edit")} Turn on or off…</button></span>`]
        : [mono(p.name), dash, "cannot restrict a payment to one method; its own page offers what its account has on", ""]) }) });
  return P.head("Payment providers", "Registered payment providers and their write-only secrets.", "") + sw + `<div class="stack" style="margin-top:12px">${cards}${choices}</div>`;
},
  };

  // ---------- store: extras ----------
  const extrasWarning = "Before an extra is switched on, every store, erp, loyalty and shipping process and the shop page must run this version: an older one does not count the price of an extra.";
  const extrasNote = `An extra is something done to a piece of a product for a price, such as an engraving or a gift wrap. A customer adds it to the product in the cart. ${extrasWarning}`;
  P.extraForm = key => {
const e = S.extras.find(x => x.key === key);
const v = (value, empty = "") => e ? String(value(e) || empty) : empty;
const bytes = most => `At most ${most} bytes; a Polish letter such as ż takes two.`;
UI.modal(`${frag({ module: "store", point: "page", prim: "Form" }, `<div class="modal-head"><div class="modal-icon ok">${icon(e ? "edit" : "plus")}</div><div><h2>${e ? "Extra: " + esc(e.key) : "New extra"}</h2></div></div><div class="modal-body">${UI.form({ actions: false, fields: [
  ...(e ? [] : [{ label: "Key", required: true, mono: true, value: "", placeholder: "engraving", help: "Orders keep it, so it never changes: at most 32 lowercase letters, digits and hyphens." }]),
  { label: "Name (Polish)", required: true, value: v(x => x.name[0]), help: bytes(80) }, { label: "Name (English)", required: true, value: v(x => x.name[1]), help: bytes(80) },
  { label: "Description (Polish)", required: true, value: v(x => x.text[0]), help: "One short line for the customer. " + bytes(300) }, { label: "Description (English)", required: true, value: v(x => x.text[1]), help: "One short line for the customer. " + bytes(300) },
  { label: "Price", required: true, typeName: "int", value: v(x => x.price), help: "For one piece, in minor units, tax included: 1900 is 19.00. Two wrapped knives are two wraps." },
  { label: "VAT rate", required: true, typeName: "int", value: v(x => x.vat), help: "Of the price, in hundredths of a percent, 0 to 10000: 2300 is 23 %." },
  { label: "Currency", required: true, mono: true, value: v(x => x.currency, S.currency), help: "The extra is offered with products in this currency." },
  { label: "ERP product", mono: true, value: v(x => x.erp), help: "Reference of the ERP product the extra is sold as. Every extra needs one while the shop sells products of an ERP, a free one too. While an extra names a product, on or off, the shop does not show or sell it as goods." },
  { label: "Longest text", typeName: "int", value: v(x => x.textMax), help: "How many characters the customer can write, such as the words to engrave: 1 to 100. Empty is an extra without a text." },
  { label: "Takes away the right to return", type: "bool", value: !!e && e.noReturn, help: "A customer can then send the piece back only when it is damaged, wrong or not as described." },
  { label: "Applies to", type: "select", typeName: "enum", value: v(x => x.applies, "every product"), options: ["every product", "named categories", "named products"], help: "Fill in only the lists of what you choose here." },
  { label: "Categories", type: "textarea", typeName: "text", value: v(x => x.names), help: "All of them, one per line: a category's reference, id or name, at most 50. A product that joins a category later is covered." },
  { label: "Add products", type: "textarea", typeName: "text", value: "", help: "One per line, a product's reference or id. An extra names at most 500." },
  { label: "Add all variants of families", type: "textarea", typeName: "text", value: "", help: "One per line, a family's reference or id. Adds the variants it has now; one that joins later is not covered." },
  { label: "On", type: "bool", value: !!e && e.on, help: `Customers can add an extra that is on. ${extrasWarning}` },
] })}${e ? `<div class="muted" style="font-size:12px;margin-top:10px">An edit changes no order already made. An extra is never deleted: switch it off.</div>` : ""}</div>`, { left: true })}<div class="modal-foot"><button class="btn" onclick="UI.closeModal()">Cancel</button><button class="btn primary" onclick="UI.closeModal();UI.toast('Extra saved')">${e ? "Save extra" : "Add extra"}</button></div>`);
  };
  P.storeExtras = {
meta: { nav: "store.extras", crumbs: [shop, ["Extras"]] },
render: () => {
  const list = qs().get("extras") === "none" ? [] : S.extras;
  const applies = e => e.names ? `${e.names.split("\n").length} categories` : e.applies;
  const t = panel({ c: pg("store", "DataTable"), flush: true, title: "Extras", tools: `<button class="btn sm primary" onclick="PAGES.extraForm('')">${icon("plus")} New extra…</button>`,
    body: list.length ? `<div class="banner info">${icon("info")} ${extrasNote}</div>` + table({
      cols: [{ label: "Extra" }, { label: "State" }, { label: "Price of a piece", num: true }, { label: "Customer's text" }, { label: "Applies to" }, { label: "Return" }, { label: "ERP product" }, { label: "Edited (UTC)" }, { label: "" }],
      rows: list.map(e => ["PL " + esc(e.name[0]) + sub("EN " + esc(e.name[1])) + sub(mono(e.key)), e.on ? badge("on", "ok") : badge("off", ""), `<span class="mono">${m(e.price, e.currency)}</span>` + sub(`VAT ${(e.vat / 100).toFixed(2)} %`),
        e.textMax ? `up to ${e.textMax} characters` : dash, applies(e), e.noReturn ? badge("only when faulty", "warn") : badge("as usual", ""), mono(e.erp), dim(e.at) + sub(esc(e.by)),
        `<span class="row" style="justify-content:flex-end"><button class="btn sm" onclick="PAGES.extraForm('${e.key}')">${icon("edit")} Edit extra…</button></span>`]),
      total: `${list.length} extras`, page: "1 / 1" }) : UI.stateBlock("empty", { title: "No extras yet", detail: extrasNote, actions: "" }) });
  return P.head("Extras", "What a customer can add to a product for a price: an engraving, a gift wrap.", "") + `<div class="stack">${t}</div>`;
},
  };

  // ---------- store: payouts ----------
  const payoutSum = (p, of) => p.lines.reduce((n, l) => n + of(l), 0);
  const payoutFees = p => payoutSum(p, l => l.what === "Provider's fee" ? l.amount : l.fee);
  const payoutNet = p => p.net ?? payoutSum(p, l => l.amount + l.fee);
  const payoutDiffs = p => p.lines.filter(l => l.diff).length;
  const sumCell = (n, c) => `<span class="mono">${m(n, c)}</span>`;
  const lineSum = (p, n) => p.lines.length ? sumCell(n, p.currency) : dash;
  const orderLink = id => id ? `<a class="mono" href="store-orders.html">${esc(id)}</a>` : dash;
  const payoutState = p => badge(p.state, p.tone || "ok") + (p.why ? sub(esc(p.why)) : "");
  const onlyDiffs = () => P.pick("payShow", "Show", ["only differences"], P.payShow);
  const payoutDetail = p => {
const lines = p.lines.filter(l => !P.payShow || l.diff);
const facts = panel({ c: { module: "store", point: "entity.payout.tab", prim: "PropertyList" }, title: "What the transfer is made of",
  body: `<div style="padding:12px 14px">${p.why ? `<div class="banner ${p.tone}">${icon("alert")} ${esc(p.why)}</div>` : ""}${props([
    ["Payments", lineSum(p, payoutSum(p, l => l.what === "Payment" ? l.amount : 0))], ["Refunds", lineSum(p, payoutSum(p, l => l.what === "Refund" ? l.amount : 0))],
    ["Fees of the provider", lineSum(p, payoutFees(p))], ["To the bank", sumCell(payoutNet(p), p.currency)], ["Lines", String(p.lines.length)], ["Differences", String(payoutDiffs(p))], ["Reference at the provider", mono(p.ref)]])}</div>` });
const t = panel({ c: { module: "store", point: "entity.payout.tab", prim: "DataTable" }, flush: true, title: "Lines",
  body: table({ filters: [onlyDiffs()],
    cols: [{ label: "What" }, { label: "Order" }, { label: "Amount", num: true }, { label: "Fee", num: true }, { label: "To the bank", num: true }, { label: "Does it fit", wrap: true }, { label: "Payment at the provider" }, { label: "Made" }],
    rows: lines.map(l => [l.what, orderLink(l.order), sumCell(l.amount, p.currency), sumCell(l.fee, p.currency), sumCell(l.amount + l.fee, p.currency),
      l.diff ? badge(l.diff, l.err ? "err" : "warn") + sub(esc(l.why)) : l.order ? badge("fits", "ok") : none("needs no order"), l.ref ? `<span class="tag">${esc(l.ref)}</span>` : dash, dim(l.at)]),
    total: `${lines.length} lines`, page: "1 / 1" }) });
return P.head(`Payout of ${m(payoutNet(p), p.currency)}`, `${p.provider} · arrives ${p.arrives}`, badge(p.state, p.tone || "ok")) + `<div class="stack">${facts}${t}</div>`;
  };
  P.storePayouts = {
meta: { nav: "store.payouts", crumbs: [shop, ["Payouts"]] },
render: () => {
  const one = S.payouts.find(p => p.id === qs().get("p"));
  if (one) return payoutDetail(one);
  const list = S.payouts.filter(p => !P.payShow || payoutDiffs(p));
  const t = panel({ c: pg("store", "DataTable"), flush: true, title: "Payouts", meta: "last checked again 2026-12-20 03:10 UTC",
    tools: `<button class="btn sm" onclick="UI.toast('The differences of the last 60 days and the paid orders are checked again')">${icon("refresh")} Check again</button>`,
    body: (S.payoutLook ? `<div style="padding:12px 14px 0"><div class="banner ${S.payoutLook.tone}">${icon("alert")} ${esc(S.payoutLook.text)}</div></div>` : "") + table({ filters: [onlyDiffs()],
      cols: [{ label: "Arrives" }, { label: "Provider" }, { label: "To the bank", num: true }, { label: "Fees", num: true }, { label: "Differences", num: true }, { label: "State", wrap: true }],
      rows: list.map(p => [`<a href="store-payouts.html?p=${p.id}">${p.arrives}</a>`, mono(p.provider), sumCell(payoutNet(p), p.currency), lineSum(p, payoutFees(p)),
        payoutDiffs(p) ? badge(String(payoutDiffs(p)), "err") : "0", payoutState(p)]), page: "1 / 1" })
      + `<div class="muted" style="font-size:12px;padding:8px 14px">A payout is one transfer to the bank account, for many orders at once and less the provider's fees. It is complete when all its lines are here and add up to the transfer. Open one to see its orders.</div>` });
  const miss = panel({ c: pg("store", "DataTable"), flush: true, title: "Paid, but in no payout",
    body: table({ cols: [{ label: "Order" }, { label: "Provider" }, { label: "Paid", num: true }, { label: "Paid at" }, { label: "Days ago", num: true }, { label: "Why" }],
      rows: S.missingPayouts.map(x => [orderLink(x.order), mono(x.provider), sumCell(x.total, x.currency), dim(x.paid), String(x.days), badge(x.why, "err")]), total: `${S.missingPayouts.length} order`, page: "1 / 1" })
      + `<div class="muted" style="font-size:12px;padding:8px 14px">Orders paid more than 14 days ago whose money no payout brought. With a provider that pays out once a month most orders are here until its next payout, and that is no fault. If one stays longer, look its payment up at the provider.</div>` });
  const pretend = panel({ c: pg("store", "Form"), title: "Pretended payout",
    body: `<div style="padding:12px 14px"><div class="muted" style="font-size:12px;margin-bottom:8px">Puts the payments and refunds of the pretended checkout that are in no payout yet, the oldest first and at most 200 at once, into one payout per currency, together with the pretended charges. No money moves, and nothing is paid out twice. Shown only while the pretended provider is on.</div>${UI.form({ actions: false, fields: [{ label: "Add a line that fits no order", type: "select", typeName: "enum", value: "no", options: ["no", "yes"] }] })}<button class="btn primary" onclick="UI.toast('Made 1 pretended payout')">Make a pretended payout</button></div>` });
  return P.head("Payouts", "What the payment providers sent to the bank account, and the orders it was for.", "") + `<div class="stack">${t}${miss}${pretend}</div>`;
},
  };

  // ---------- gift cards ----------
  const giftTone = { active: "ok", "not added yet": "info", blocked: "err", closed: "" };
  const giftOwner = c => c.user ? UI.userCell(c.user) : none("nobody");
  const giftLeft = c => `<span class="mono">${m(c.left, S.currency)}</span>` + (c.held ? sub(`and ${m(c.held, S.currency)} held by orders`) : "");
  const WHY = { label: "Why, for the other operators. No personal data belongs here: no name, address or phone number", required: true, value: "", help: "At most 500 characters." };
  const giftForm = (title, ic, note, fields, submit) => UI.modal(`${frag({ module: "giftcards", point: "page", prim: "Form" }, `<div class="modal-head"><div class="modal-icon info">${icon(ic)}</div><div><h2>${title}</h2><div class="muted" style="font-size:12px">${note}</div></div></div><div class="modal-body">${UI.form({ actions: false, fields })}</div>`, { left: true })}<div class="modal-foot"><button class="btn" onclick="UI.closeModal()">Cancel</button><button class="btn primary" onclick="UI.closeModal();UI.toast('${submit}: done')">${submit}</button></div>`);
  const GIFT_SWITCH = "Switch gift cards on only when every store process runs this version: an older one stops at refunds to cards and asks the payment provider for the whole total. Switched off, customers see no cards, add none and pay with none; what was paid with a card stays paid, and money still goes back to cards.";
  const GIFT_SELLING = "Customers with a verified email address buy a card for somebody, who gets its code by mail on a chosen day at 9:00 in Warsaw. It needs gift cards that are on and a payment provider. Switched off, nothing new is bought; what was paid before is still sent.";
  const GIFT_FORMS = {
selling: () => giftForm("Change selling", "edit", GIFT_SELLING, [{ label: "Gift cards are sold", type: "select", typeName: "bool", value: "yes", options: ["yes", "no"] }, { label: "Amounts to choose from", value: "50.00, 100.00, 200.00", help: "In PLN with commas between them, such as 50, 100, 200. Can be empty when a free amount is sold." }, { label: "Smallest free amount", value: "20.00", help: "Both limits empty: only the amounts above are sold." }, { label: "Largest free amount", value: "2000.00" }], "Save"),
settings: () => giftForm("Change settings", "edit", GIFT_SWITCH, [{ label: "Gift cards are on", type: "select", typeName: "bool", value: "yes", options: ["yes", "no"] }], "Save settings"),
issue: () => giftForm("Issue a gift card", "plus", "An account has the card at once, without a code. To an email address the code goes by mail, and only there. Otherwise the code is shown to you once, right after this form, and nobody can see it again.", [
  { label: "Who gets it", type: "select", typeName: "enum", value: "an account", options: ["an account", "an email address", "nobody yet, show me the code"] }, { label: "User id", value: "", mono: true, help: "Only for an account. It must be one that can sign in, not a guest." },
  { label: "Email", value: "", help: "Only for an email address. It is not kept with the card." }, { label: "Language of the mail", type: "select", typeName: "enum", value: "Polish", options: ["Polish", "English"] }, { label: "Value (PLN)", required: true, value: "", help: "What is on the card at the start." }, WHY], "Issue the card"),
block: () => giftForm("Block the card", "ban", "No order can take money from the card, and nobody can add it by its code. An order that holds money of it can still be paid, and refunds still go back to it.", [WHY], "Block"),
unblock: () => giftForm("Unblock the card", "check", "The card can be used again as before.", [WHY], "Unblock"),
correct: () => giftForm("Correct what is on the card", "edit", "The owner sees the correction in the history, without the reason. It cannot be changed: a wrong one is put right by another one.", [{ label: "What to do", type: "select", typeName: "enum", value: "add to the card", options: ["add to the card", "take off the card"] }, { label: "Amount (PLN)", required: true, value: "" }, WHY], "Correct"),
  };
  P.giftForm = what => GIFT_FORMS[what]();
  const giftDetail = c => {
const at = prim => ({ module: "giftcards", point: "entity.gift_card.tab", prim });
const cols = (...labels) => labels.map(label => ({ label }));
const moves = c.state === "closed" ? [] : [[c.state === "blocked" ? "unblock" : "block", c.state === "blocked" ? "Unblock…" : "Block…"], ["correct", "Correct…"]];
const buttons = `<span class="row" style="justify-content:flex-end;gap:4px">${moves.map(([w, l]) => `<button class="btn sm ${w === "block" ? "danger" : ""}" onclick="PAGES.giftForm('${w}')">${l}</button>`).join("")}</span>`;
const list = (title, heads, rows, empty) => panel({ c: at("DataTable"), flush: true, title, body: rows.length ? table({ pager: false, cols: cols(...heads), rows }) : UI.stateBlock("empty", { title: empty, detail: "", actions: "" }) });
const state = list("State", ["State", "Since (UTC)", "On the card", "Held by orders", ""], [[badge(c.state, giftTone[c.state]), dim(c.since), m(c.left, S.currency), m(c.held, S.currency), buttons]]);
const facts = panel({ c: at("PropertyList"), title: "About the card", body: `<div style="padding:12px 14px">${props([["Number", mono(c.number)], ["Belongs to", giftOwner(c)], ["Made with", m(c.value, S.currency)], ["Comes from", c.origin], ["Made (UTC)", dim(c.made)], ["Added to the account (UTC)", c.owned ? dim(c.owned) : dash]])}</div>` });
const ledger = list("What came and went", ["When (UTC)", "What", "Amount", "Order", "Why", "Made by"], c.lines.map(l => [dim(l[0]), l[1], m(l[2], S.currency), l[3] ? `<a href="store-orders.html">${mono(l[3])}</a>` : dash, l[4] ? esc(l[4]) : dash, l[5] || dash]), "Nothing yet");
const changes = list("Blocked and unblocked", ["When (UTC)", "Operator", "Change", "Why"], c.changes.map(x => [dim(x[0]), x[1], badge(x[2], ""), esc(x[3])]), "The card was never blocked");
return P.head("Gift card " + esc(c.number), `${c.origin} · made ${c.made} UTC`, badge(c.state, giftTone[c.state])) + `<div class="stack">${state}${facts}${ledger}${changes}</div>`;
  };
  const SALE_TABS = [["all", "All"], ["waiting", "Waiting for the day"], ["sent", "Sent"], ["stranded", "Could not be sent"], ["taken back", "Taken back"]];
  const SALE_BADGE = { waiting: ["waits for its day", "info"], sent: ["sent", "ok"], stranded: ["could not be sent", "warn"], "taken back": ["taken back", ""] };
  const giftSelling = () => panel({ c: pg("giftcards", "PropertyList"), title: "Selling", tools: `<button class="btn sm" onclick="PAGES.giftForm('selling')">${icon("edit")} Change selling…</button>`,
body: `<div style="padding:12px 14px">${props([["Selling", badge("on", "ok")], ["Amounts", "50.00 PLN, 100.00 PLN, 200.00 PLN"], ["Free amount", "20.00 PLN to 2000.00 PLN"], ["Changed (UTC)", dim("2026-12-20 09:05") + " ola"]])}<div class="muted" style="font-size:12px;margin-top:8px">${GIFT_SELLING}</div></div>` });
  const giftSales = () => {
const tab = P.saleTab || "all";
const of = k => S.giftSales.filter(s => k === "all" || s.state === k);
const counts = SALE_TABS.map(([k, l]) => `<div class="q-count ${tab === k ? "on" : ""}" onclick="PAGES.saleTab='${k}';REG.render()"><div class="n">${of(k).length}</div><div class="l">${l}</div></div>`).join("");
return panel({ c: pg("giftcards", "WorkQueue"), flush: true, title: "Sales", body: `<div class="q-counts">${counts}</div>` + table({ searchPlaceholder: "Number of a card, key of the payment or id of the buyer",
  cols: ["Card", "Sale", "Price", "Buyer", "Paid (UTC)", "Day of the mail", "Used for orders", "Money back"].map(label => ({ label })),
  rows: of(tab).map(s => [mono(s.number), badge(...SALE_BADGE[s.state]) + (s.why ? sub(esc(s.why)) : ""), m(s.price, S.currency), s.user ? UI.userCell(s.user) : none("a deleted account"), dim(s.paid), dim(s.day), m(s.used, S.currency), s.money ? badge(s.money, s.money === "given back" ? "ok" : "info") : dash]), total: `${of(tab).length} sales`, page: "1 / 1" }) });
  };
  P.giftCards = {
meta: { nav: "gift-cards", crumbs: [shop, ["Gift cards"]] },
render: () => {
  const one = S.giftCards.find(c => c.id === qs().get("c"));
  if (one) return giftDetail(one);
  const tab = P.giftTab || "active";
  const within = (c, k) => k === "all" || c.state === k;
  const counts = [["active", "Active"], ["not added yet", "Not added yet"], ["blocked", "Blocked"], ["closed", "Closed"], ["all", "All"]].map(([k, l]) => `<div class="q-count ${tab === k ? "on" : ""}" onclick="PAGES.giftTab='${k}';REG.render()"><div class="n">${S.giftCards.filter(c => within(c, k)).length}</div><div class="l">${l}</div></div>`).join("");
  const list = S.giftCards.filter(c => within(c, tab));
  const settings = panel({ c: pg("giftcards", "PropertyList"), title: "Settings", tools: `<button class="btn sm" onclick="PAGES.giftForm('settings')">${icon("edit")} Change settings…</button>`,
    body: `<div style="padding:12px 14px">${props([["Gift cards", badge("on", "ok")], ["Changed (UTC)", dim("2026-12-20 09:00") + " ola"]])}<div class="muted" style="font-size:12px;margin-top:8px">${GIFT_SWITCH}</div></div>` });
  const code = qs().get("issued") ? `<div class="banner ok">${icon("check")} Code of the card GC-7K2M-0031: <span class="mono">K7QF-X2MN-94RT-HB3W-PD6C-VY8J</span>. Shown only now. Whoever has it can add the card to their account.</div>` : "";
  const t = panel({ c: pg("giftcards", "WorkQueue"), flush: true, title: "Cards", tools: `<button class="btn primary" onclick="PAGES.giftForm('issue')">${icon("plus")} Issue a card…</button>`,
    body: `<div class="q-counts">${counts}</div>` + table({ searchPlaceholder: "Number of a card, or id of a card or user",
      cols: [{ label: "Number" }, { label: "State" }, { label: "On the card" }, { label: "Made with" }, { label: "Belongs to" }, { label: "Comes from" }, { label: "Made (UTC)" }],
      rows: list.map(c => [`<a href="gift-cards.html?c=${c.id}">${mono(c.number)}</a>`, badge(c.state, giftTone[c.state]), giftLeft(c), m(c.value, S.currency), giftOwner(c), c.origin, dim(c.made)]), total: `${list.length} cards`, page: "1 / 1" }) });
  return P.head("Gift cards", "Cards customers pay with: what is on them, whose they are, and giving one away.", "") + code + `<div class="stack">${settings}${giftSelling()}${giftSales()}${t}</div>`;
},
  };

  // ---------- subscriptions ----------
  const subTone = { active: "ok", paused: "warn", starting: "info", ended: "" };
  const subUser = s => s.deleted ? mono(s.user) + sub(badge("account deleted", "err")) : UI.userCell(s.user);
  const subState = s => badge(s.state, subTone[s.state]) + (s.why ? sub(esc(s.why)) : "");
  const subNext = s => s.next ? s.next + sub(esc(s.nextNote)) : dash;
  const subWhat = s => `<a href="shop-subscriptions.html?s=${s.id}">${esc(s.product)}</a>` + sub(esc(s.wish));
  const subWhy = s => s.attention.map(([label, since, tone]) => badge(label, tone) + sub("since " + since)).join("") || dash;
  const MOVES = { pause: ["Pause", "clock", "Nothing is delivered or charged until it is resumed. A charge that is on its way is not stopped. The customer gets a mail."],
resume: ["Resume", "refresh", "Deliveries go on with the card, the address and the price discount it had. The next one is at least three days away, and the customer is mailed before it is charged."],
end: ["End", "x", "Nothing more is delivered or charged. A charge that is on its way is not stopped. The customer gets a mail, and it can be taken up again within 30 days."] };
  P.moveSubscription = what => { const [label, ic, note] = MOVES[what]; UI.modal(`${frag({ module: "subscriptions", point: "table.row", prim: "Form" }, `<div class="modal-head"><div class="modal-icon info">${icon(ic)}</div><div><h2>${label} the subscription</h2><div class="muted" style="font-size:12px">${note}</div></div></div><div class="modal-body">${UI.form({ actions: false, fields: [{ label: "Why, for the other operators", required: true, value: "", help: "At most 500 characters. Emptied when the account is deleted." }] })}</div>`, { left: true })}<div class="modal-foot"><button class="btn" onclick="UI.closeModal()">Cancel</button><button class="btn primary" onclick="UI.closeModal();UI.toast('${label} saved')">${label}</button></div>`); };
  const subscriptionDetail = s => {
const c = prim => ({ module: "subscriptions", point: "entity.shop_subscription.tab", prim });
const moves = s.deleted ? [] : s.state === "active" ? ["pause", "end"] : s.state === "paused" ? ["resume", "end"] : [];
const buttons = `<span class="row" style="justify-content:flex-end;gap:4px">${moves.map(w => `<button class="btn sm ${w === "end" ? "danger" : ""}" onclick="PAGES.moveSubscription('${w}')">${icon(MOVES[w][1])} ${MOVES[w][0]}…</button>`).join("")}</span>`;
const banner = s.attention.length ? `<div class="banner warn">${icon("alert")} ${s.attention.map(a => `${a[0]}: ${a[3]}`).join(" ")}</div>` : "";
const list = (title, cols, rows, empty) => panel({ c: c("DataTable"), flush: true, title, body: rows.length ? table({ pager: false, cols, rows }) : UI.stateBlock("empty", { title: empty, detail: "", actions: "" }) });
const cols = (...labels) => labels.map(label => ({ label }));
const state = panel({ c: c("DataTable"), flush: true, title: "State", body: banner + table({ pager: false, cols: cols("State", "Since (UTC)", "Next delivery", ""), rows: [[subState(s), dim(s.since), subNext(s), buttons]] }) });
const facts = panel({ c: c("PropertyList"), title: "What is delivered", body: `<div style="padding:12px 14px">${props([["Product", esc(s.product)], ["Customer", subUser(s)], ["Each delivery", s.wish], ["Discount", s.percent + "%"]])}</div>` });
const deliveries = list("Deliveries", cols("No.", "Day", "State", "Price mailed", "In the way", "Try", "Last error"), s.periods.map(p => [p[0], p[1], badge(p[2], p[2] === "paid" ? "ok" : "info"), p[3] ? sumCell(+p[3], S.currency) : none("not mailed yet"), p[4] ? badge(p[4], "warn") : dash, p[5], p[6] || dash]), "No delivery yet");
const orders = list("Orders", cols("Delivery", "Try", "Order", "Total", "Result", "Made (UTC)"), s.orders.map(o => [o[0], o[1], orderLink(o[2]), sumCell(o[3], S.currency), o[4] === "paid" ? badge("paid", "ok") : badge("not paid", "warn") + sub(o[4]), dim(o[5])]), "No order yet");
const mails = list("Mails", cols("Mail", "Delivery", "State", "Tries", "Last error", "Written (UTC)"), s.mails.map(x => [x[0], x[1] || dash, badge(x[2], x[2] === "sent" ? "ok" : "info"), x[3], x[4] || dash, dim(x[5])]), "No mail yet");
const schedule = panel({ c: c("PropertyList"), title: "Schedule and card", body: `<div style="padding:12px 14px">${props([["Schedule", mono("ref-" + s.id)], ["Clock in payments", badge(s.state, subTone[s.state])], ["Card", s.deleted ? dash : "Visa 4242 " + badge("can be charged", "ok")], ["Payments is told next", none("nothing to tell")]])}</div>` });
const changes = list("Changes by operators", cols("When (UTC)", "Operator", "Change", "Why"), s.changes.map(x => [dim(x[0]), x[1], badge(x[2], ""), x[3] ? esc(x[3]) : none("gone with the account")]), "No operator has changed it");
return P.head("Subscription", `${s.wish} · started ${s.started} UTC`, badge(s.state, subTone[s.state])) + `<div class="stack">${state}${facts}${deliveries}${orders}${mails}${schedule}${changes}</div>`;
  };
  P.shopSubscriptions = {
meta: { nav: "subscriptions", crumbs: [shop, ["Subscriptions"]] },
render: () => {
  const one = S.subscriptions.find(s => s.id === qs().get("s"));
  if (one) return subscriptionDetail(one);
  const tab = P.subTab || "attention";
  const within = (s, k) => k === "all" || (k === "attention" ? s.attention.length > 0 : s.state === k);
  const tabs = [["attention", "Needs attention"], ["active", "Active"], ["paused", "Paused"], ["ended", "Ended"], ["starting", "Starting"], ["all", "All"]];
  const list = S.subscriptions.filter(s => within(s, tab));
  const counts = tabs.map(([k, l]) => `<div class="q-count ${tab === k ? "on" : ""}" onclick="PAGES.subTab='${k}';REG.render()"><div class="n">${S.subscriptions.filter(s => within(s, k)).length}</div><div class="l">${l}</div></div>`).join("");
  const t = panel({ c: pg("subscriptions", "WorkQueue"), flush: true, title: "Subscriptions", body: `<div class="q-counts">${counts}</div>` + table({ searchPlaceholder: "Id of a subscription, customer or order",
    cols: [{ label: "Product" }, { label: "Customer" }, { label: "State" }, { label: "Next delivery" }, { label: "Needs attention (UTC)" }, { label: "Started (UTC)" }],
    rows: list.map(s => [subWhat(s), subUser(s), subState(s), subNext(s), subWhy(s), dim(s.started)]), total: `${list.length} subscriptions`, page: "1 / 1" })
    + `<div class="muted" style="font-size:12px;padding:8px 14px">Most of what needs attention is tried again by itself, and the customer is mailed. Open a subscription to see its deliveries, orders and mails, and to pause, end or resume it.</div>` });
  return P.head("Subscriptions", "What customers have delivered again and again, and which of it needs somebody to look.", "") + `<div class="stack">${t}</div>`;
},
  };

  // ---------- shipping ----------
  P.markShipped = id => UI.modal(`${frag({ module: "shipping", point: "page", prim: "Form" }, `<div class="modal-head"><div class="modal-icon ok">${icon("send")}</div><div><h2>Mark ${esc(id)} shipped</h2><div class="muted" style="font-size:12px">The buyer sees the tracking number in My orders.</div></div></div><div class="modal-body">${UI.form({ actions: false, fields: [
{ label: "Tracking number", required: true, mono: true, value: "", help: "At most 128 bytes. Replaying the same request (same idempotency key) is a no-op; a new request with the same tracking is a conflict (already shipped with this tracking); a new tracking number replaces the old one." },
  ] })}</div>`, { left: true })}<div class="modal-foot"><button class="btn" onclick="UI.closeModal()">Cancel</button><button class="btn primary" onclick="UI.closeModal();UI.toast('${id} marked shipped')">Mark shipped</button></div>`);
  P.markDelivered = id => UI.confirm({ c: { module: "shipping", point: "page", prim: "ConfirmAction" }, title: `Mark ${id} delivered?`, tone: "info", icon: "check", body: "The shipment moves from shipped to delivered. It cannot go back.", impact: [["Order", id], ["Status", `${badge("shipped", "info")} → ${badge("delivered", "ok")}`]], confirm: "Mark delivered", done: `${id} delivered` });
  const shipTone = { awaiting: "warn", shipped: "info", delivered: "ok", cancelled: "" };
  P.shipping = {
meta: { nav: "shipping", crumbs: [shop, ["Shipping"]] },
render: () => {
  const sh = S.shipments;
  const n = s => sh.filter(x => x.status === s).length;
  const k = ["awaiting", "shipped", "delivered", "cancelled"].map(s => kpi({ c: pg("shipping", "KpiTile"), label: s[0].toUpperCase() + s.slice(1), value: String(n(s)), delta: s === "awaiting" ? "paid, not yet shipped" : "" })).join("");
  const acts = x => x.status === "awaiting" ? `<button class="btn sm primary" ${x.purged ? "disabled title=\"the address was purged\"" : ""} onclick="PAGES.markShipped('${x.order}')">${icon("send")} Mark shipped</button>`
    : x.status === "shipped" ? `<button class="btn sm" onclick="PAGES.markDelivered('${x.order}')">${icon("check")} Mark delivered</button>` : "";
  const t = panel({ c: pg("shipping", "DataTable"), flush: true, title: "Shipments", meta: String(sh.length),
    body: table({ searchPlaceholder: "Order id, user or tracking", filters: [{ k: "Status", v: "any" }],
      cols: [{ label: "Order" }, { label: "Buyer" }, { label: "Status" }, { label: "Tracking" }, { label: "Ship to" }, { label: "Updated" }, { label: "" }],
      rows: sh.map(x => [mono(x.order), UI.userCell(x.user), badge(x.status, shipTone[x.status]) + (x.present ? ` ${badge("present", "info")}` : ""), x.tracking ? mono(x.tracking) : dash,
        x.purged ? badge("address purged", "err") : `${esc(x.recipient)}<div class="muted" style="font-size:11.5px">${esc(x.city)}, ${esc(x.country)}</div>`, dim(x.at), `<span class="row" style="justify-content:flex-end">${acts(x)}</span>`]),
      total: `${sh.length} shipments`, page: "1 / 1" }) });
  const jobs = panel({ c: pg("shipping", "DataTable"), flush: true, title: "Fulfilment jobs needing attention", meta: String(S.fulfilJobs.length),
    body: S.fulfilJobs.length ? table({ pager: false, cols: [{ label: "Order" }, { label: "State" }, { label: "Attempts", num: true }, { label: "Last error", wrap: true }],
      rows: S.fulfilJobs.map(j => [mono(j.order), badge(j.state, "err"), String(j.attempts), `<span class="mono" style="font-size:11.5px">${esc(j.err)}</span>`]) }) : UI.stateBlock("empty", { title: "No parked fulfilment jobs", detail: "Every delivered shipment was reported to the store.", icon: "check", actions: "" }) });
  return P.head("Shipping", "Shipments of paid orders: mark shipped with a tracking number, then delivered.", "") + `<div class="grid g-tiles" style="margin-bottom:12px">${k}</div><div class="stack">${t}${jobs}</div>`;
},
  };

  // ---------- returns ----------
  const returnTone = { requested: "warn", accepted: "info", received: "warn" };
  const EXTRAS_UNREAD = "Store did not tell about the order now, so extras such as an engraving are not shown here.";
  const storeAway = () => qs().get("store") === "away";
  const returnWorth = r => r.lines.reduce((sum, l) => sum + l[3] * l[4], 0);
  const returnProducts = r => r.lines.map(l => [`${l[3]} × ${l[1]}`, ...(storeAway() ? [] : l[2])].join(", ")).join("\n");
  const RETURN_MOVES = {
accept: ["Accept", "check", "The customer is asked to send the parcel."],
receive: ["Parcel received", "download", "Confirms that the parcel is back. No money moves. The ERP is not told about a return: make its return and its credit note by hand in the ERP."],
refund: ["Refund", "coins", "The money goes back to the customer the way they paid. The return is refunded once the payment provider confirms it."],
  };
  P.returnForm = (what, id) => {
const r = S.returns.find(x => x.id === id);
const [label, ic, told] = RETURN_MOVES[what];
const worth = m(returnWorth(r), S.currency);
const outside = what !== "refund" ? "" : storeAway() ? " Store did not tell about the order now, so it is not known here whether a part of it was already given back: look at its partial refunds on Shop → Orders."
  : r.outside ? ` ${m(r.outside, S.currency)} of this order was already given back outside its returns: look at its partial refunds on Shop → Orders. If it was for these products or their extras, give back that much less: store refuses the full price.` : "";
const fields = [{ label: "Products", type: "textarea", typeName: "text", readonly: true, value: returnProducts(r), help: storeAway() ? EXTRAS_UNREAD : "" }];
if (what === "accept") fields.push({ label: "How and where to send the parcel", type: "textarea", typeName: "text", required: true, value: "", help: "The customer reads this text with the return. At most 2000 bytes." });
if (what === "refund") fields.push({ label: "For the products", typeName: "money", value: worth, help: `At most ${worth}, what the products cost with their extras.` },
  { label: "For the delivery", typeName: "money", value: "", help: `The customer paid ${m(r.delivery, S.currency)} for the delivery. Leave it empty to give none of it back.` },
  { label: "Reason for a lower amount", type: "textarea", typeName: "text", value: "", help: `Required when the amount for the products is lower than ${worth}. The customer reads this text with the return. At most 2000 bytes.` });
UI.modal(`${frag({ module: "shipping", point: "table.row", prim: "Form" }, `<div class="modal-head"><div class="modal-icon info">${icon(ic)}</div><div><h2>${label}</h2><div class="muted" style="font-size:12px">${told}${outside}</div></div></div><div class="modal-body">${UI.form({ actions: false, fields })}</div>`, { left: true })}<div class="modal-foot"><button class="btn" onclick="UI.closeModal()">Cancel</button><button class="btn primary" onclick="UI.closeModal();UI.toast('${label}: done')">${label}</button></div>`);
  };
  const returnButtons = r => ({ requested: ["accept"], accepted: ["receive"], received: ["refund"] })[r.state].map(w => `<button class="btn sm" onclick="PAGES.returnForm('${w}','${r.id}')">${icon(RETURN_MOVES[w][1])} ${RETURN_MOVES[w][0]}…</button>`).join("");
  const returnDetail = r => {
const at = prim => ({ module: "shipping", point: "entity.return.tab", prim });
const state = panel({ c: at("DataTable"), flush: true, title: "State", body: table({ pager: false, cols: [{ label: "State" }, { label: "Since (UTC)" }, { label: "" }], rows: [[badge(r.state, returnTone[r.state]), dim(r.changed), `<span class="row" style="justify-content:flex-end">${returnButtons(r)}</span>`]] }) });
const facts = panel({ c: at("PropertyList"), title: "Return", body: `<div style="padding:12px 14px">${props([["Order", mono(r.order)], ["Buyer", UI.userCell(r.user)], ["Reason", r.reason], ["Value of the products", m(returnWorth(r), S.currency)], ["Delivery price of the order", m(r.delivery, S.currency)], ["Asked", dim(r.asked)]])}</div>` });
const lines = panel({ c: at("DataTable"), flush: true, title: "Products", body: table({ pager: false, cols: [{ label: "Order line" }, { label: "Product", wrap: true }, { label: "Extras of each piece", wrap: true }, { label: "Pieces", num: true }, { label: "Price of one", num: true }],
  rows: r.lines.map(l => [String(l[0]), esc(l[1]), storeAway() ? none("not known now") : l[2].length ? esc(l[2].join(", ")) : dash, String(l[3]), m(l[4], S.currency)]) })
  + `<div class="muted" style="font-size:12px;padding:8px 14px">The price of one is what was paid for it with its extras, such as an engraving.${storeAway() ? " " + EXTRAS_UNREAD : ""}</div>` });
return P.head("Return", `order ${r.order} · asked ${r.asked} UTC`, badge(r.state, returnTone[r.state])) + `<div class="stack">${facts}${state}${lines}</div>`;
  };
  P.shopReturns = {
meta: { nav: "returns", crumbs: [shop, ["Returns"]] },
render: () => {
  const one = S.returns.find(r => r.id === qs().get("r"));
  if (one) return returnDetail(one);
  const t = panel({ c: pg("shipping", "WorkQueue"), flush: true, title: "Returns", meta: String(S.returns.length), body: table({ searchPlaceholder: "Return id, order id or user",
    cols: [{ label: "Return" }, { label: "State" }, { label: "Products" }, { label: "Value", num: true }, { label: "Reason" }, { label: "Order" }, { label: "Buyer" }, { label: "Asked" }, { label: "" }],
    rows: S.returns.map(r => [`<a href="shop-returns.html?r=${r.id}">${mono(r.id)}</a>`, badge(r.state, returnTone[r.state]), `${r.lines.reduce((n, l) => n + l[3], 0)} pieces`, m(returnWorth(r), S.currency), r.reason, mono(r.order), UI.userCell(r.user), dim(r.asked), returnButtons(r)]), total: `${S.returns.length} returns`, page: "1 / 1" }) });
  return P.head("Returns", "What customers send back: accept or reject, receive the parcel, then refund it.", "") + `<div class="stack">${t}</div>`;
},
  };

  // ---------- erp ----------
  P.erp = {
meta: { nav: "erp", crumbs: [shop, ["ERP"]] },
render: () => {
  const e = S.erp;
  const provider = qs().get("provider") || e.provider;
  const fake = provider === "fake";
  const keySet = qs().get("key") !== "unset" && e.keySet;
  const conn = panel({ c: pg("erp", "Form"), title: "Connection", meta: badge(provider, fake ? "" : "info"),
    body: `<div style="padding:12px 14px">${props([["Provider", `${mono(provider)} <span class="muted">fake | odoo</span>`],
      ["Odoo URL", fake ? none("not used by the fake provider") : mono(e.url)], ["Odoo database", fake ? none("not used by the fake provider") : mono(e.database)],
      ["Outbound allowlist", mono(e.allowlist)], ["Anonymize on delete", e.anonymize ? badge("on", "ok") : badge("off", "")]])}
      ${fake ? "" : secretField({ label: "Odoo API key", set: keySet, updated: e.keyUpdated, help: "Sealed with the ERP key-encryption key and never shown back. Enter a new value to replace it." })}
      <div class="muted" style="font-size:12px;margin-top:8px">The provider, URL, database and allowlist come from the process environment and are shown read-only. <a href="erp.html?provider=${fake ? "odoo" : "fake"}">Show ${fake ? "odoo" : "fake"} provider</a> · <a href="erp.html?key=${keySet ? "unset" : "set"}">Show key ${keySet ? "not set" : "set"}</a></div></div>` });
  const sync = panel({ c: pg("erp", "PropertyList"), title: "Sync", meta: e.sync.lastError ? badge("failed", "err") : badge("ok", "ok"),
    tools: `<button class="btn sm" onclick="UI.toast('Sync requested')">${icon("refresh")} Sync now</button>`,
    body: `<div style="padding:12px 14px">${props([["Last sync", `${e.sync.lastFinished} <span class="muted">(${e.sync.lastError ? "failed" : "succeeded"})</span>`], ["Last error", e.sync.lastError ? mono(e.sync.lastError) : dash], ["Source revision", String(e.sync.sourceRev)], ["Products synced", String(e.sync.products)], ["Sync queued", e.sync.due ? "yes" : "no"]])}
      <div style="margin-top:10px" class="row">${Object.entries(e.jobs).map(([k, v]) => `<span class="badge ${k === "attention" || k === "parked" ? "warn" : ""}">${k} ${v}</span>`).join(" ")}<span class="muted" style="font-size:12px">order jobs</span></div></div>` });
  const att = panel({ c: pg("erp", "DataTable"), flush: true, title: "Attention", meta: String(e.attention.filter(a => !a.cleared).length) + " open",
    body: table({ pager: false, cols: [{ label: "Order" }, { label: "Reason" }, { label: "Since" }, { label: "Cleared" }],
      rows: e.attention.map(a => [mono(a.order), badge(a.reason.replace(/_/g, " "), a.cleared ? "" : "err"), dim(a.at), a.cleared ? dim(a.cleared) : none("open")]) }) });
  const skip = panel({ c: pg("erp", "DataTable"), flush: true, title: "Skipped invalid products", meta: String(e.skipped.length), tools: `<span class="muted" style="font-size:12px">erp.skipped_products</span>`,
    body: e.skipped.length ? table({ pager: false, cols: [{ label: "Reference" }, { label: "Reason", wrap: true }, { label: "Seen" }],
      rows: e.skipped.map(s => [mono(s.ref), esc(s.reason), dim(s.seen)]) }) : UI.stateBlock("empty", { title: "No skipped products", detail: "Every product of the last sync was valid.", icon: "check", actions: "" }) });
  const notes = panel({ c: pg("erp", "DataTable"), flush: true, title: "Products with notes", meta: String(e.notes.length), tools: `<span class="muted" style="font-size:12px">erp.product_notes</span>`,
    body: e.notes.length ? table({ pager: false, cols: [{ label: "Reference" }, { label: "Note", wrap: true }, { label: "Seen" }],
      rows: e.notes.map(n => [mono(n.ref), esc(n.note), dim(n.seen)]) }) : UI.stateBlock("empty", { title: "No notes", detail: "No synced product had anything left out.", icon: "check", actions: "" }) });
  let fakePanels = "";
  if (fake) {
    const fp = panel({ c: pg("erp", "DataTable"), flush: true, title: "Fake ERP: products", meta: String(e.fakeProducts.length), tools: `<button class="btn sm primary">${icon("plus")} Add product</button> <button class="btn sm" onclick="UI.toast('Demo catalogue added; the next sync applies it')">${icon("box")} Load demo catalogue</button>`,
      body: table({ pager: false, cols: [{ label: "Reference" }, { label: "Title" }, { label: "Price", num: true }, { label: "Active" }, { label: "Stock level", num: true }, { label: "" }],
        rows: e.fakeProducts.map(p => [mono(p.ref), esc(p.title), `<span class="mono">${m(p.price, p.currency)}</span>`, `<span class="toggle ${p.active ? "on" : ""}" role="switch" onclick="this.classList.toggle('on')"></span>`, `<input class="input" style="width:70px;text-align:right" value="${p.level}">`, `<button class="btn sm" onclick="UI.toast('Saved in the fake ERP')">Save</button>`]) }) });
    const fo = panel({ c: pg("erp", "DataTable"), flush: true, title: "Fake ERP: sales orders", meta: String(e.fakeOrders.length),
      body: table({ pager: false, cols: [{ label: "Sales order" }, { label: "Reference" }, { label: "Customer" }, { label: "State" }, { label: "Picking" }, { label: "Tracking" }, { label: "" }],
        rows: e.fakeOrders.map(o => [mono(o.id), mono(o.reference), esc(o.customer), badge(o.state, o.state === "sale" ? "ok" : ""), o.picking ? badge("done", "ok") : badge("open", "warn"), o.tracking ? mono(o.tracking) : `<input class="input" style="width:150px" placeholder="tracking">`,
          o.state === "sale" && !o.picking ? `<button class="btn sm primary" onclick="UI.toast('Picking reported shipped')">${icon("send")} Complete picking</button>` : ""]) }) });
    fakePanels = fp + fo;
  } else fakePanels = `<div class="banner info">${icon("info")} The fake ERP controls appear only when the provider is <span class="tag">fake</span>.</div>`;
  return P.head("ERP", "Product sync and order forwarding to the ERP, plus what needs an operator.", "") + `<div class="grid g-2" style="margin-bottom:12px">${conn}${sync}</div><div class="stack">${att}${skip}${notes}${fakePanels}</div>`;
},
  };
})();

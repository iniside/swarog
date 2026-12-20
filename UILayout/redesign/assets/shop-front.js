// Storefront mockups (catalog, product, cart, checkout, my orders). Plain pages on the design system;
// they show what the buyer sees of the store and shipping modules. Uses DATA.shop (data-shop.js).
(() => {
  const { icon, esc, badge } = UI;
  const S = DATA.shop;
  const m = (n, c) => S.money(n, c);
  const q = new URLSearchParams(location.search);
  const nav = [["catalog", "Catalog", "shop-catalog.html"], ["cart", "Cart (2)", "shop-cart.html"], ["orders", "My orders", "shop-orders.html"]];
  const visible = () => S.products.filter(p => p.active && !p.retired);
  // The buyer sees only StockView.available: the level minus reservations and committed paid lines.
  const avail = p => Math.max(0, p.level - p.held);
  const stock = p => avail(p) === 0 ? badge("out of stock", "err") : avail(p) <= 3 ? badge(`only ${avail(p)} left`, "warn") : badge("in stock", "ok");
  const shell = (active, inner) => `<div style="min-height:100vh;background:var(--bg)">
    <header style="display:flex;align-items:center;gap:20px;padding:12px 24px;border-bottom:1px solid var(--border)">
      <b style="font-size:18px">Emberline store</b>
      ${nav.map(n => `<a href="${n[2]}" style="${n[0] === active ? "font-weight:600" : ""}">${n[1]}</a>`).join("")}
      <span style="margin-left:auto" class="muted">MiraVoss · <a href="index.html">admin mockups</a></span></header>
    <main style="max-width:980px;margin:0 auto;padding:20px 24px">${inner}
      <div class="muted" style="font-size:12px;margin-top:24px">Mockup: prices are minor units of the offer currency; stock is the available count only (level minus reservations); the page-state links at the foot of each page are mockup-only.</div></main></div>`;
  const stateLinks = (page, states) => `<div class="muted" style="font-size:12px;margin-top:16px">Page state: ${states.map(s => `<a href="${page}${s === "default" ? "" : "?state=" + s}">${s}</a>`).join(" · ")}</div>`;
  const state = q.get("state") || "default";
  const empty = (t, d) => UI.stateBlock("empty", { title: t, detail: d, icon: "box", actions: "" });
  const pages = {};

  pages.catalog = () => {
    if (state === "empty") return shell("catalog", `<h1>Catalog</h1>${empty("No products on sale", "Nothing is offered right now.")}${stateLinks("shop-catalog.html", ["default", "empty"])}`);
    const cards = visible().map(p => `<a href="shop-product.html?p=${p.ref}" class="panel" style="padding:14px;color:inherit;text-decoration:none;display:block">
      <div style="height:90px;background:var(--surface-2,#8881);border-radius:6px;margin-bottom:10px"></div>
      <div style="font-weight:600">${esc(p.title)}</div><div class="muted" style="font-size:12px">${esc(p.ref)}</div>
      <div class="row" style="margin-top:8px;justify-content:space-between"><span class="mono">${m(p.price, p.currency)}</span>${stock(p)}</div>
      ${p.until ? `<div class="muted" style="font-size:11.5px;margin-top:4px">on sale until ${p.until}</div>` : ""}</a>`).join("");
    return shell("catalog", `<h1>Catalog</h1><div class="grid g-tiles">${cards}</div>${stateLinks("shop-catalog.html", ["default", "empty"])}`);
  };
  pages.product = () => {
    const p = S.products.find(x => x.ref === q.get("p")) || S.products[0];
    const out = avail(p) === 0;
    return shell("catalog", `<div class="muted"><a href="shop-catalog.html">Catalog</a> / ${esc(p.title)}</div>
      <div style="display:grid;grid-template-columns:1fr 1fr;gap:24px;margin-top:12px"><div style="height:280px;background:var(--surface-2,#8881);border-radius:8px"></div>
      <div><h1>${esc(p.title)}</h1><div class="muted">${esc(p.ref)} · physical</div><div style="font-size:22px;margin:12px 0" class="mono">${m(p.price, p.currency)}</div>
        <div>${stock(p)}</div>
        <div class="row" style="margin-top:16px;gap:8px"><input class="input" type="number" min="1" value="1" style="width:70px" ${out ? "disabled" : ""}><button class="btn primary" ${out ? "disabled" : ""} onclick="location.href='shop-cart.html'">${icon("plus")} Add to cart</button></div>
        ${out ? `<div class="banner warn" style="margin-top:12px">${icon("alert")} Out of stock. The ERP raises the level when it restocks.</div>` : ""}
        <p style="margin-top:16px">Hand-forged by the studio; the description comes from the ERP product.</p></div></div>`);
  };
  pages.cart = () => {
    if (state === "empty") return shell("cart", `<h1>Cart</h1>${empty("Your cart is empty", "Add something from the catalog.")}${stateLinks("shop-cart.html", ["default", "empty", "stock"])}`);
    const lines = [[S.products[0], 1], [S.products[3], 2]];
    const total = lines.reduce((a, [p, n]) => a + p.price * n, 0);
    const short = state === "stock";
    return shell("cart", `<h1>Cart</h1>
      <div class="banner info">${icon("clock")} Items are reserved for you for 14:32 once you start checkout.</div>
      ${short ? `<div class="banner err" style="margin-top:8px">${icon("alert")} ${esc(lines[1][0].title)} is no longer available; remove it to continue.</div>` : ""}
      <div class="panel" style="margin-top:12px"><table class="tbl"><thead><tr><th>Product</th><th>Price</th><th>Qty</th><th>Subtotal</th><th></th></tr></thead><tbody>
      ${lines.map(([p, n]) => `<tr><td>${esc(p.title)}<div class="muted" style="font-size:11.5px">${esc(p.ref)}</div></td><td class="mono">${m(p.price, p.currency)}</td><td><input class="input" type="number" value="${n}" style="width:64px"></td><td class="mono">${m(p.price * n, p.currency)}</td><td><button class="btn sm">Remove</button></td></tr>`).join("")}
      </tbody></table></div>
      <div class="row" style="justify-content:flex-end;margin-top:12px;gap:16px"><b>Total <span class="mono">${m(total, "PLN")}</span></b><button class="btn primary" ${short ? "disabled" : ""} onclick="location.href='shop-checkout.html'">Checkout</button></div>
      ${stateLinks("shop-cart.html", ["default", "empty", "stock"])}`);
  };
  pages.checkout = () => {
    const total = S.products[0].price + 2 * S.products[3].price;
    const field = (l, v, w = "100%", req = true) => `<div class="field" style="margin-bottom:10px"><label class="field-label">${l}${req ? " *" : ""}</label><input class="input" style="width:${w}" value="${esc(v)}"></div>`;
    if (state === "redirect") return shell("cart", `<h1>Checkout</h1><div class="panel" style="padding:24px;text-align:center">${icon("clock")} <b>Order o-7e12 created.</b><div class="muted">Redirecting to the payment provider (fake)… Your reservation holds until 18:34.</div><div style="margin-top:12px"><a class="btn" href="shop-orders.html">Back to my orders</a></div></div>${stateLinks("shop-checkout.html", ["default", "redirect", "address-error"])}`);
    return shell("cart", `<h1>Checkout</h1><div style="display:grid;grid-template-columns:2fr 1fr;gap:24px">
      <div class="panel" style="padding:16px"><h2 style="margin-top:0">Delivery address</h2>
        ${state === "address-error" ? `<div class="banner err">${icon("alert")} Postal code is required.</div>` : ""}
        ${field("Recipient", "Mira Voss")}${field("Address line 1", "ul. Kuznicza 12")}${field("Address line 2", "m. 4", "100%", false)}
        <div class="row" style="gap:10px">${field("Postal code", state === "address-error" ? "" : "50-138", "120px")}${field("City", "Wroclaw", "240px")}${field("Country", "PL", "70px")}</div>${field("Phone", "+48 600 100 200", "240px")}
        <h2>Payment</h2><label><input type="radio" checked> Fake payment provider <span class="tag">fake</span></label></div>
      <div class="panel" style="padding:16px;height:max-content"><h2 style="margin-top:0">Summary</h2><div>Chef knife 200 mm x1</div><div>Honing steel x2</div><hr><b>Total <span class="mono">${m(total, "PLN")}</span></b>
        <div class="muted" style="font-size:12px;margin:8px 0">The address is kept for shipping and deleted with your account.</div><button class="btn primary" style="width:100%" onclick="location.href='shop-checkout.html?state=redirect'">Place order and pay</button></div></div>
      ${stateLinks("shop-checkout.html", ["default", "redirect", "address-error"])}`);
  };
  pages.orders = () => {
    // my_shipments lists only paid orders: an unpaid or cancelled-before-payment order has no shipment line.
    const mine = [
      { id: "o-7e12", at: "2026-12-20 18:20", state: "pending", total: 48900, ship: null, note: "Waiting for payment" },
      { id: "o-7c08", at: "2026-12-20 17:41", state: "paid", total: 31900, ship: { status: "awaiting", tracking: "" } },
      { id: "o-7640", at: "2026-12-18 12:10", state: "fulfilled", total: 12900, ship: { status: "delivered", tracking: "DPD-0049913320" } },
      { id: "o-7311", at: "2026-12-15 10:14", state: "refunded", total: 8900, ship: { status: "cancelled", tracking: "" } },
      { id: "o-7102", at: "2026-12-10 09:30", state: "fulfilled", total: 62000, ship: { status: "delivered", tracking: "DPD-0049901177" } },
      { id: "o-7088", at: "2026-12-08 21:02", state: "cancelled", total: 8900, ship: null, note: "Cancelled before payment" },
    ];
    if (state === "empty") return shell("orders", `<h1>My orders</h1>${empty("No orders yet", "Orders you place show up here.")}${stateLinks("shop-orders.html", ["default", "empty"])}`);
    const tone = { pending: "info", paid: "ok", fulfilled: "ok", refunded: "", cancelled: "" };
    const stt = { awaiting: "warn", shipped: "info", delivered: "ok", cancelled: "" };
    return shell("orders", `<h1>My orders</h1><div class="panel"><table class="tbl"><thead><tr><th>Order</th><th>Placed</th><th>Order state</th><th>Shipment</th><th>Tracking</th><th>Total</th></tr></thead><tbody>
      ${mine.map(o => `<tr><td class="mono">${o.id}</td><td class="dim">${o.at}</td><td>${badge(o.state, tone[o.state])}</td>
        <td>${o.ship ? badge(o.ship.status, stt[o.ship.status]) : `<span class="muted">${o.note || "no shipment"}</span>`}</td>
        <td class="mono">${o.ship && o.ship.tracking ? esc(o.ship.tracking) : "—"}</td><td class="mono">${m(o.total, "PLN")}</td></tr>`).join("")}</tbody></table></div>
      <div class="muted" style="font-size:12px;margin-top:8px">Only paid orders have a shipment. An order refunded before it shipped shows its shipment as cancelled; after it shipped, the shipment stays as it was.</div>
      ${stateLinks("shop-orders.html", ["default", "empty"])}`);
  };
  window.SF = { boot: name => { document.body.innerHTML = pages[name](); document.title = "Emberline store · mockup"; } };
})();

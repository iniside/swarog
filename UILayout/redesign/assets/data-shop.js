// Fake shop data (store, shipping, erp modules). Money is minor units + ISO currency, as the store keeps it.
window.DATA = window.DATA || {};
DATA.shop = (() => {
  const CUR = "PLN";
  const products = [
{ id: "p-1001", source: "erp", ref: "KVN-CHEF-200", title: "Chef knife 200 mm", price: 48900, currency: CUR, active: true, from: "", until: "", level: 14, held: 2, retired: "" },
{ id: "p-1002", source: "erp", ref: "KVN-PAN-26", title: "Forged pan 26 cm", price: 31900, currency: CUR, active: true, from: "", until: "", level: 3, held: 1, retired: "" },
{ id: "p-1003", source: "erp", ref: "KVN-AXE-HAND", title: "Hand axe", price: 62000, currency: CUR, active: true, from: "", until: "", level: 0, held: 0, retired: "" },
{ id: "p-1004", source: "erp", ref: "KVN-STEEL-HONE", title: "Honing steel", price: 12900, currency: CUR, active: true, from: "", until: "", level: 41, held: 0, retired: "" },
{ id: "p-1005", source: "erp", ref: "KVN-FIRE-STRIKER", title: "Fire striker", price: 8900, currency: CUR, active: false, from: "", until: "", level: 27, held: 0, retired: "2026-12-11 09:02" },
{ id: "p-2001", source: "own", ref: "GIFT-CARD-100", title: "Gift card 100 PLN", price: 10000, currency: CUR, active: true, from: "", until: "", level: 500, held: 0, retired: "" },
{ id: "p-2002", source: "own", ref: "SEASON-2026-SET", title: "Winter set (limited)", price: 89900, currency: CUR, active: true, from: "2026-12-01 00:00", until: "2027-01-06 23:59", level: 8, held: 0, retired: "" },
  ];
  // Families (a group of the feed, or a product standing alone) with the shop's own words, store.shop_texts.
  // `from` names the product the words were written for before it joined the family.
  const families = [
{ id: "f-3001", ref: "KVN-CHEF", source: "erp", name: "Chef knife", variants: 4, onSale: 3, by: "mira", at: "2026-12-21 14:05", from: "",
  texts: { name: ["Nóż szefa", "Chef's knife"], tagline: ["Do wszystkiego w kuchni", "For everything in the kitchen"], badge: ["Bestseller", "Bestseller"], description: ["", ""], care: ["Myj ręcznie i od razu osusz.", "Wash by hand and dry at once."], tags: "Do kuchni | For the kitchen\nPrezent | Gift", specs: "Twardość: 60 HRC | Hardness: 60 HRC\nStal: 1.4116 | Steel: 1.4116" } },
{ id: "f-3002", ref: "KVN-PAN", source: "erp", name: "Forged pan", variants: 2, onSale: 2, by: "mira", at: "2026-12-18 09:40", from: "KVN-PAN-26", held: "KVN-PAN-20",
  texts: { name: ["Patelnia kuta", ""], tagline: ["", ""], badge: ["", ""], description: ["", ""], care: ["Nie myj w zmywarce.", ""], tags: "", specs: "" } },
{ id: "p-1003", ref: "KVN-AXE-HAND", source: "erp", name: "Hand axe", variants: 1, onSale: 1, by: "", at: "", from: "", feed: ["Siekierka", ""],
  texts: { name: ["", ""], tagline: ["", ""], badge: ["", ""], description: ["", ""], care: ["", ""], tags: "", specs: "" } },
  ];
  const orders = [
{ id: "o-7d31", user: "NightOwl_77", source: "erp", state: "pending", total: 48900, currency: CUR, provider: "", ref: "", at: "2026-12-20 18:20", note: "reservation expires in 14 min", attention: [] },
{ id: "o-7c08", user: "MiraVoss", source: "erp", state: "paid", total: 31900, currency: CUR, provider: "fake", ref: "pay_fk_9a1e", at: "2026-12-20 17:41", sums: ["lines 270.00 PLN", "extras 49.00 PLN", "1 × KVN-PAN-26: Gift wrap 9.00 PLN", "1 × KVN-PAN-26: Engraving 40.00 PLN, text: Ala"], card: { id: "gc-2", number: "GC-3F8T-0017", amount: 5000, left: 0, lines: ["20.00 PLN is back on it"] }, attention: [] },
{ id: "o-7b52", user: "kestrel", source: "erp", state: "refunded", total: 12900, currency: CUR, provider: "fake", ref: "pay_fk_8d20", at: "2026-12-19 11:05", choice: "refund", chosenAt: "2026-12-20 10:10", attention: [] },
{ id: "o-7a90", user: "Volkhv", source: "own", state: "paid", total: 10000, currency: CUR, provider: "fake", ref: "pay_fk_77c3", at: "2026-12-20 09:12", choice: "wait", chosenAt: "2026-12-20 11:40", attention: [{ reason: "out_of_stock", since: "2026-12-20 09:12" }] },
{ id: "o-79e4", user: "MiraVoss", source: "erp", state: "paid", total: 62000, currency: CUR, provider: "fake", ref: "pay_fk_5b2e", at: "2026-12-19 22:48", attention: [{ reason: "paid_after_cancel", since: "2026-12-19 23:31" }] },
{ id: "o-79a0", user: "kestrel", source: "erp", state: "pending", total: 48900, currency: CUR, provider: "", ref: "", at: "2026-12-19 16:02", attention: [{ reason: "payment_mismatch", since: "2026-12-19 16:09" }] },
{ id: "o-78a7", user: "Volkhv", source: "erp", state: "paid", total: 31900, currency: CUR, provider: "fake", ref: "pay_fk_41dd", method: "BLIK", at: "2026-12-18 13:30", attention: [{ reason: "refund_failed", since: "2026-12-19 08:00" }] },
{ id: "o-7955", user: "NightOwl_77", source: "erp", state: "refunded", total: 8900, currency: CUR, provider: "fake", ref: "pay_fk_3f09", at: "2026-12-17 10:14", attention: [] },
{ id: "o-78f2", user: "Volkhv", source: "erp", state: "chargeback", total: 62000, currency: CUR, provider: "fake", ref: "pay_fk_2c71", at: "2026-12-16 20:50", card: { id: "gc-3", number: "GC-9P4L-0022", amount: 10000, left: 10000, lines: ["100.00 PLN of it was not given back after the dispute"] }, attention: [] },
  ];
  // store.payment_mismatches: a verified payment that does not match its order (amount, currency or another payment).
  const mismatches = [
{ provider: "fake", ref: "pay_fk_c409", order: "o-79a0", amount: 38900, currency: CUR, at: "2026-12-19 16:09", asked: "2026-12-19 17:20", why: "amount 389.00 PLN paid, order total 489.00 PLN" },
  ];
  // store.payment_jobs kind=refund: the refund history, by payment ref.
  const refunds = [
{ provider: "fake", ref: "pay_fk_3f09", order: "o-7955", amount: 8900, currency: CUR, state: "done", at: "2026-12-17 10:40", err: "" },
{ provider: "fake", ref: "pay_fk_8d20", order: "o-7b52", amount: 12900, currency: CUR, state: "done", at: "2026-12-20 10:10", err: "" },
{ provider: "fake", ref: "pay_fk_41dd", order: "o-78a7", amount: 31900, currency: CUR, state: "parked", at: "2026-12-19 08:00", err: "provider rejected: refund window closed (8 attempts)" },
  ];
  // The mismatch refund after it was verified: shown when the page is opened with ?stage=after.
  const mismatchRefund = { provider: "fake", ref: "pay_fk_c409", order: "o-79a0", amount: 38900, currency: CUR, state: "done", at: "2026-12-20 18:52", err: "" };
  const providers = [
{ name: "fake", label: "Fake payment provider", restricts: true, registered: true, secretSet: true, secretNote: "HMAC key that signs the fake provider's webhooks", webhook: "/store/webhooks/fake", inbox: 1204, lastEvent: "2026-12-20 17:41", sessions: 38 },
{ name: "stripe", label: "Stripe (test mode)", registered: true, secretSet: true, webhook: "/store/webhooks/stripe", inbox: 86, lastEvent: "2026-12-20 16:58", sessions: 12,
  secretNote: "Stripe test-mode keys, stored sealed and never shown back. The provider is registered once both are set; leave a field empty to keep its stored value",
  fields: ["Secret key (sk_test_…)", "Webhook signing secret (whsec_…)"] },
  ];
  // store.extra_offers: what a customer adds to a piece of a product, at a price per piece.
  const extras = [
{ key: "gift-wrap", name: ["Pakowanie na prezent", "Gift wrap"], text: ["Papier i wstążka, bez cen w paczce", "Paper and a ribbon, no prices in the parcel"], price: 1900, currency: CUR, vat: 2300, erp: "KVN-SRV-WRAP", textMax: 0, noReturn: false, applies: "every product", names: "", on: true, by: "mira", at: "2026-12-29 10:12" },
{ key: "engraving", name: ["Grawer", "Engraving"], text: ["Twój tekst na ostrzu", "Your text on the blade"], price: 4900, currency: CUR, vat: 2300, erp: "KVN-SRV-ENGRAVE", textMax: 40, noReturn: true, applies: "named categories", names: "knives\naxes", on: false, by: "mira", at: "2026-12-29 10:20" },
  ];
  // store.payouts with store.payout_lines: what a provider paid out, and the order behind each line. Fees are what the provider kept.
  const payouts = [
{ id: "ppo-31", provider: "fake", ref: "po_fk_0031", arrives: "2026-12-21", currency: CUR, state: "complete", lines: [
  { what: "Payment", order: "o-7c08", amount: 31900, fee: -479, ref: "pay_fk_9a1e", at: "2026-12-20 17:41" },
  { what: "Payment", order: "o-79a0", amount: 38900, fee: -584, ref: "pay_fk_c409", at: "2026-12-19 16:09", diff: "did not pay the order", why: "A wrong amount, or a second payment of the same order. If the money is still here, give it back under Payment mismatches on the Orders page." },
  { what: "Refund", order: "o-7b52", amount: -12900, fee: 0, ref: "pay_fk_8d20", at: "2026-12-20 10:10" },
  { what: "Payment", order: "", amount: 4200, fee: -63, ref: "pay_fk_stray", at: "2026-12-20 12:00", diff: "no order", err: true, why: "Nobody here knows this payment. Look it up at the provider by its reference: it may be of another shop on the same account." },
  { what: "Provider's fee", order: "", amount: -500, fee: 0, ref: "", at: "2026-12-20 23:59" },
] },
{ id: "ppo-30", provider: "fake", ref: "po_fk_0030", arrives: "2026-12-14", currency: CUR, state: "does not add up", tone: "warn", why: "The provider's lines do not add up to the transfer yet. They are read again by themselves; if it stays so for days, ask the provider.", net: 61070, lines: [] },
{ id: "ppo-29", provider: "fake", ref: "po_fk_0029", arrives: "2026-12-07", currency: CUR, state: "failed", tone: "err", why: "The money did not arrive: the bank refused the transfer or the provider cancelled it. The provider normally sends this money again in another payout. Its orders are among its lines. One that is still in no payout more than 14 days after it was paid appears under \"Paid, but in no payout\".", lines: [
  { what: "Payment", order: "o-7610", amount: 62000, fee: -930, ref: "pay_fk_1a07", at: "2026-12-05 22:48" },
] },
  ];
  // payments.payout_looks: the last look for payouts at a provider, when it failed. null when it worked.
  const payoutLook = { tone: "err", text: "The last look for payouts at stripe failed on 2026-12-20 17:40 UTC: the key may not read payouts. At the provider, give the restricted key the rights to read payouts, the balance, charges and disputes, or enter a key that has them on Economy → Charging providers. It is tried again by itself every ten minutes. The last look that worked ended on 2026-12-19 17:30 UTC. Until a look works, payouts can be missing here, and \"Paid, but in no payout\" can miss orders." };
  // store.payout_missing: paid more than 14 days ago and in no payout.
  const missingPayouts = [{ order: "o-7610", provider: "fake", total: 62000, currency: CUR, paid: "2026-12-05 22:48", days: 15, why: "its payout failed" }];
  // giftcards.cards with their movements [at, what, amount, order, why, made by] and operator_changes [at, operator, change, why].
  const giftCards = [
{ id: "gc-1", number: "GC-7K2M-0031", state: "not added yet", since: "2026-12-20 18:40", user: "", left: 5000, held: 0, value: 5000, origin: "issued by an operator", made: "2026-12-20 18:40", owned: "",
  lines: [["2026-12-20 18:40", "made with", 5000, "", "For a parcel that came late", "ola"]], changes: [] },
{ id: "gc-2", number: "GC-3F8T-0017", state: "active", since: "2026-12-14 10:05", user: "MiraVoss", left: 5500, held: 2000, value: 10000, origin: "issued by an operator", made: "2026-12-13 09:00", owned: "2026-12-14 10:05",
  lines: [["2026-12-20 18:10", "taken by an order", -2000, "o-7d31", "", ""], ["2026-12-20 18:00", "refunded", 2000, "o-7c08", "", ""], ["2026-12-20 17:41", "taken by an order", -5000, "o-7c08", "", ""], ["2026-12-15 12:00", "correction", 500, "", "Paid in cash for an order", "ola"], ["2026-12-13 09:00", "made with", 10000, "", "A prize", "mira"]], changes: [] },
{ id: "gc-3", number: "GC-9P4L-0022", state: "blocked", since: "2026-12-18 09:30", user: "Volkhv", left: 0, held: 0, value: 10000, origin: "issued by an operator", made: "2026-12-10 11:20", owned: "2026-12-10 12:00",
  lines: [["2026-12-16 20:50", "taken by an order", -10000, "o-78f2", "", ""], ["2026-12-10 11:20", "made with", 10000, "", "A complaint", "ola"]], changes: [["2026-12-18 09:30", "ola", "blocked", "Its order is disputed"]] },
{ id: "gc-4", number: "GC-1B6D-0009", state: "closed", since: "2026-12-01 08:00", user: "", left: 0, held: 0, value: 5000, origin: "issued by an operator", made: "2026-11-02 10:00", owned: "",
  lines: [["2026-12-01 08:00", "removed, the card is closed", -5000, "", "", ""], ["2026-11-02 10:00", "made with", 5000, "", "A complaint", "ola"]], changes: [] },
  ];
  // giftcards.purchases that were paid, newest first. card: one of giftCards, or none here; money: how the price goes back.
  const giftSales = [
{ number: "GC-5R1V-0036", state: "waiting", price: 10000, user: "kestrel", paid: "2026-12-20 16:12", day: "2026-12-24", used: 0, money: "" },
{ number: "GC-2N7C-0034", state: "stranded", why: "the buyer's account was deleted before the day", price: 5000, user: "", paid: "2026-12-19 11:30", day: "2027-01-06", used: 0, money: "on its way" },
{ number: "GC-8W4J-0029", state: "sent", price: 20000, user: "MiraVoss", paid: "2026-12-18 19:05", day: "2026-12-19", used: 7500, money: "" },
{ number: "GC-6D3H-0025", state: "taken back", price: 5000, user: "Volkhv", paid: "2026-12-16 08:44", day: "2026-12-16", used: 0, money: "given back" },
  ];
  // subscriptions.subscriptions with their periods, orders, mails and operator_changes. attention: [reason, since, detail].
  const subscriptions = [
{ id: "sub-41", user: "MiraVoss", product: "Blade oil 100 ml", wish: "2 pcs, every month", percent: 10, state: "active", since: "2026-10-22 09:14", started: "2026-10-22 09:12", next: "2026-12-22", nextNote: "not mailed yet",
  attention: [["out of stock", "2026-12-19 03:10", "warn", "The shop has too few pieces. The delivery is made once there are enough."], ["mail not sent", "2026-12-19 03:10", "warn", "A mail to the customer does not go out. A delivery is not charged before its mail went."]],
  periods: [[3, "2026-12-22", "open", "", "out of stock", 1, ""], [2, "2026-11-22", "paid", "9100", "", 1, ""], [1, "2026-10-22", "paid", "9100", "", 1, ""]],
  orders: [[2, 1, "o-7a90", 9100, "paid", "2026-11-22 00:00"], [1, 1, "o-7610", 9100, "paid", "2026-10-22 09:14"]],
  mails: [["Something is in the way of a delivery", 3, "waiting", 4, "accounts did not answer", "2026-12-19 03:10"], ["A delivery is coming, with its price", 2, "sent", 1, "", "2026-11-19 03:10"], ["The subscription started", 1, "sent", 1, "", "2026-10-22 09:14"]], changes: [] },
{ id: "sub-38", user: "kestrel", product: "Honing steel", wish: "1 pcs, every 3 months", percent: 5, state: "paused", why: "by ola, as the customer asked", since: "2026-12-18 12:40", started: "2026-09-02 18:01", next: "2027-01-02", nextNote: "if it goes on today", attention: [],
  periods: [[2, "2026-12-02", "paid", "13755", "", 2, ""], [1, "2026-09-02", "paid", "13755", "", 1, ""]],
  orders: [[2, 2, "o-79e4", 13755, "paid", "2026-12-05 00:00"], [2, 1, "o-79a0", 13755, "declined: no funds", "2026-12-02 00:00"], [1, 1, "o-7b52", 13755, "paid", "2026-09-02 18:02"]],
  mails: [["The subscription is paused", "", "sent", 1, "", "2026-12-18 12:40"], ["The charge failed", 2, "sent", 1, "", "2026-12-02 00:01"]], changes: [["2026-12-18 12:40", "ola", "paused", "Called: away until January"]] },
{ id: "sub-22", user: "u-5c1f90", deleted: true, product: "Blade oil 100 ml", wish: "1 pcs, every month", percent: 10, state: "ended", why: "the account was deleted", since: "2026-12-01 08:00", started: "2026-08-14 10:30", next: "", attention: [],
  periods: [[1, "2026-08-14", "paid", "4900", "", 1, ""]], orders: [[1, 1, "o-7c08", 4900, "paid", "2026-08-14 10:31"]], mails: [], changes: [["2026-11-02 09:20", "ola", "resumed", ""]] },
  ];
  const shipments = [
{ order: "o-7c08", user: "MiraVoss", status: "awaiting", tracking: "", recipient: "Mira Voss", city: "Wroclaw", country: "PL", paid: true, present: true, at: "2026-12-20 17:41" },
{ order: "o-7b52", user: "kestrel", status: "shipped", tracking: "DPD-0049913320", recipient: "K. Estrel", city: "Gdansk", country: "PL", paid: true, at: "2026-12-19 15:20" },
{ order: "o-7a31", user: "Volkhv", status: "delivered", tracking: "DPD-0049901177", recipient: "V. Olkhv", city: "Poznan", country: "PL", paid: true, at: "2026-12-17 09:02" },
{ order: "o-7955", user: "NightOwl_77", status: "cancelled", tracking: "", recipient: "Night Owl", city: "Krakow", country: "PL", paid: true, at: "2026-12-17 10:40" },
{ order: "o-78d0", user: "MiraVoss", status: "awaiting", tracking: "", recipient: "", city: "", country: "", paid: true, at: "2026-12-18 12:00", purged: true },
  ];
  // shipping.returns with their lines; the extras and their texts are store's, read with the order. `outside`: what refunds from Shop, Orders gave back of it.
  // lines: [order line, product, extras, pieces, paid for one with its extras].
  const returns = [
{ id: "ret-31", order: "o-7a31", user: "Volkhv", state: "received", reason: "damaged", delivery: 1900, asked: "2026-12-18 09:14", changed: "2026-12-20 12:02", outside: 4900,
  lines: [[0, "Chef knife 200 mm", ["Gift wrap", 'Engraving "Ala i Jan"'], 1, 55700], [1, "Honing steel", [], 1, 14500]] },
{ id: "ret-30", order: "o-7a90", user: "MiraVoss", state: "requested", reason: "not as described", delivery: 0, asked: "2026-12-20 08:40", changed: "2026-12-20 08:40", outside: 0,
  lines: [[0, "Forged pan 26 cm", ['Engraving "Mira"'], 1, 36800]] },
  ];
  // shipping.fulfil_jobs exist only for delivered shipments whose report to the store failed; none are parked here.
  const fulfilJobs = [];
  // erp module
  const erp = {
provider: "fake", url: "https://erp.kovan.example", database: "kovan_prod", allowlist: "erp.kovan.example", anonymize: true,
keyName: "odoo_api_key", keySet: true, keyUpdated: "2026-12-14 08:30", kek: true,
sync: { due: false, lastFinished: "2026-12-20 18:30", lastError: "", sourceRev: 5120, products: 58 },
jobs: { pending: 2, confirmed: 31, cancelled: 3, attention: 2, parked: 1 },
attention: [
  { order: "o-78d0", reason: "address_purged", at: "2026-12-18 12:04", cleared: "" },
  { order: "o-7b52", reason: "refund_after_shipped", at: "2026-12-20 10:15", cleared: "" },
],
skipped: [
  { ref: "KVN-SET-BOARD", reason: "price must be 0..=1000000000", seen: "2026-12-20 18:30" },
  { ref: "KVN-LADLE", reason: "title must be 1..=200 bytes", seen: "2026-12-20 18:30" },
  { ref: "KVN-DUP-TONGS", reason: "external_ref appears more than once in the ERP list", seen: "2026-12-20 18:30" },
  { ref: "KVN-OLD-ANVIL", reason: "currency must be an ISO 4217 code such as PLN", seen: "2026-12-20 18:30" },
],
notes: [
  { ref: "KOVAN-CHEF-210-WALNUT-SATIN", note: "same axis values as KOVAN-CHEF-210-OAK-SATIN: listed on its own", seen: "2026-12-20 18:30" },
  { ref: "KOVAN-PAN-CARBON-32", note: "description (pl) shortened to 600 bytes", seen: "2026-12-20 18:30" },
],
fakeProducts: [
  { ref: "KVN-CHEF-200", title: "Chef knife 200 mm", price: 48900, currency: CUR, active: true, level: 14 },
  { ref: "KVN-PAN-26", title: "Forged pan 26 cm", price: 31900, currency: CUR, active: true, level: 3 },
  { ref: "KVN-AXE-HAND", title: "Hand axe", price: 62000, currency: CUR, active: true, level: 0 },
],
fakeOrders: [
  { id: "so-0031", reference: "o-7c08", customer: "Mira Voss", state: "sale", picking: false, tracking: "" },
  { id: "so-0030", reference: "o-7b52", customer: "K. Estrel", state: "sale", picking: true, tracking: "DPD-0049913320" },
  { id: "so-0029", reference: "o-7955", customer: "Night Owl", state: "cancel", picking: false, tracking: "" },
],
  };
  const money = (n, c) => (n / 100).toFixed(2) + " " + c;
  return { currency: CUR, products, families, orders, mismatches, refunds, mismatchRefund, providers, extras, payouts, payoutLook, missingPayouts, subscriptions, giftCards, giftSales, shipments, returns, fulfilJobs, erp, money };
})();

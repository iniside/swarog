import type { PlatformEvent } from '../../../state/hood';

export type AmbientEvent = Omit<PlatformEvent, 'id' | 'at'>;
type Rng = () => number;

export function seededRng(seed: number): Rng {
  let a = seed >>> 0;
  return () => {
    a = (a + 0x6d2b79f5) >>> 0;
    let t = a;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

const int = (r: Rng, min: number, max: number) => min + Math.floor(r() * (max - min + 1));
const one = <T,>(r: Rng, list: readonly T[]): T => list[Math.floor(r() * list.length)] as T;
const hex = (r: Rng, n: number) => Array.from({ length: n }, () => int(r, 0, 15).toString(16)).join('');

const products = [
  { id: 'chef-210', sku: 'KV-CHEF-210', en: "Chef's knife 210", pl: 'Nóż szefa kuchni 210' },
  { id: 'santoku-165', sku: 'KV-SANT-165', en: 'Santoku 165', pl: 'Santoku 165' },
  { id: 'pan-carbon', sku: 'KV-PAN-CS28', en: 'Carbon-steel pan', pl: 'Patelnia ze stali węglowej' },
  { id: 'axe-splitting', sku: 'KV-AXE-SPL', en: 'Splitting axe', pl: 'Siekiera do łupania' },
  { id: 'hatchet', sku: 'KV-HATCH', en: 'Hatchet', pl: 'Toporek' },
  { id: 'candle-holder', sku: 'KV-CNDL', en: 'Candle holder', pl: 'Świecznik' },
  { id: 'care-oil', sku: 'KV-OIL-100', en: 'Care oil', pl: 'Olej do pielęgnacji' },
] as const;

const orderNos = ['KV-1002', 'KV-1003', 'KV-1004', 'KV-1010', 'KV-2001'] as const;

const templates: ((r: Rng) => AmbientEvent)[] = [
  (r) => {
    const p = one(r, products);
    const qty = int(r, 0, 14);
    return {
      name: 'erp.stock_synced',
      plain: { en: `Odoo sent the current stock for ${p.en}: ${qty} in the workshop`, pl: `Odoo przesłało aktualny stan: ${p.pl}, ${qty} szt. w warsztacie` },
      source: 'odoo', destination: 'shop', path: ['odoo', 'swarog', 'shop'], proposed: false,
      payload: { product_id: p.id, default_code: p.sku, qty_available: qty, location: 'WH/Stock', write_date: 'live' },
    };
  },
  (r) => {
    const changed = r() < 0.3 ? 1 : 0;
    return {
      name: 'erp.pricelist_synced',
      plain: changed
        ? { en: 'Price list synced from Odoo: one price changed and the shop shows it now', pl: 'Cennik z Odoo zsynchronizowany: zmieniła się jedna cena i sklep już ją pokazuje' }
        : { en: 'Price list synced from Odoo: 16 products checked, nothing changed', pl: 'Cennik z Odoo zsynchronizowany: 16 produktów sprawdzonych, bez zmian' },
      source: 'odoo', destination: 'swarog', path: ['odoo', 'swarog'], proposed: false,
      payload: { pricelist: 'Public PLN', items: 16, changed, currency: 'PLN', took_ms: int(r, 80, 260) },
    };
  },
  (r) => ({
    name: 'payment.webhook_retry_verified',
    plain: { en: 'Stripe resent a webhook; the signature is valid and it was a duplicate, so nothing changed', pl: 'Stripe ponowił webhook; podpis się zgadza, to duplikat, więc nic się nie zmieniło' },
    source: 'stripe', destination: 'swarog', path: ['stripe', 'swarog'], proposed: false,
    payload: { id: `evt_${hex(r, 14)}`, type: 'payment_intent.succeeded', attempt: int(r, 2, 4), signature: 'valid', duplicate: true },
  }),
  (r) => {
    const order = one(r, orderNos);
    const moving = r() < 0.6;
    return {
      name: 'shipment.status_polled',
      plain: moving
        ? { en: `Swarog asked Odoo about the parcel for ${order}: on its way`, pl: `Swarog zapytał Odoo o paczkę do ${order}: jest w drodze` }
        : { en: `Swarog asked Odoo about the parcel for ${order}: no change since the last check`, pl: `Swarog zapytał Odoo o paczkę do ${order}: bez zmian od ostatniego sprawdzenia` },
      source: 'swarog', destination: 'odoo', path: ['swarog', 'odoo'], proposed: false,
      payload: { order, picking: `WH/OUT/${String(int(r, 400, 499)).padStart(5, '0')}`, state: moving ? 'in_transit' : 'unchanged', carrier: one(r, ['InPost', 'DPD', 'Poczta Polska']) },
    };
  },
  (r) => {
    const order = one(r, orderNos);
    return {
      name: 'notification.queued',
      plain: { en: `An email about ${order} is queued and goes out within a minute`, pl: `E-mail w sprawie ${order} czeka w kolejce i wyjdzie w ciągu minuty` },
      source: 'swarog', destination: 'shop', path: ['swarog', 'shop'], proposed: false,
      payload: { template: one(r, ['order_shipped', 'order_paid', 'review_request']), channel: 'email', to: 'a***@example.com', order, queue_depth: int(r, 0, 3) },
    };
  },
  (r) => {
    const took = int(r, 18, 64);
    return {
      name: 'catalog.cache_refreshed',
      plain: { en: `The shop refreshed its catalogue from Swarog in ${took} ms`, pl: `Sklep odświeżył katalog ze Swaroga w ${took} ms` },
      source: 'swarog', destination: 'shop', path: ['swarog', 'shop'], proposed: false,
      payload: { keys: 16, took_ms: took, reason: 'ttl', etag: `W/"${hex(r, 8)}"` },
    };
  },
  (r) => {
    const released = r() < 0.25 ? 1 : 0;
    return {
      name: 'reservation.expired_swept',
      plain: released
        ? { en: 'One expired checkout reservation went back to stock in Odoo', pl: 'Jedna wygasła rezerwacja z zamówienia wróciła do stanu w Odoo' }
        : { en: 'Checked checkout reservations: none expired, nothing to release', pl: 'Sprawdzono rezerwacje zamówień: żadna nie wygasła, nic do zwolnienia' },
      source: 'swarog', destination: 'odoo', path: ['swarog', 'odoo'], proposed: false,
      payload: { checked: int(r, 0, 6), released, hold_minutes: 35 },
    };
  },
  (r) => {
    const qty = int(r, 0, 9);
    return {
      name: 'erp.partner_stock_synced',
      plain: { en: `The partner smithy reported stock for fire tongs: ${qty}`, pl: `Kuźnia partnerska podała stan szczypiec do kominka: ${qty} szt.` },
      source: 'odoo', destination: 'shop', path: ['odoo', 'swarog', 'shop'], proposed: false,
      payload: { product_id: 'fire-tongs', supplier: 'partner', route: 'dropship', qty_available: qty },
    };
  },
  (r) => {
    const amount = int(r, 900, 4800) * 100;
    return {
      name: 'payment.payout_reconciled',
      plain: { en: 'Stripe paid out to the bank and the payout was matched to invoices in Odoo', pl: 'Stripe przelał wypłatę na konto, a Odoo dopasowało ją do faktur' },
      source: 'stripe', destination: 'odoo', path: ['stripe', 'swarog', 'odoo'], proposed: true,
      payload: { payout: `po_${hex(r, 12)}`, amount, currency: 'pln', invoices: int(r, 2, 9) },
    };
  },
  (r) => {
    const ms = int(r, 70, 190);
    return {
      name: 'health.erp_ping',
      plain: { en: `Swarog checked that Odoo is up: it answered in ${ms} ms`, pl: `Swarog sprawdził, czy Odoo działa: odpowiedź w ${ms} ms` },
      source: 'swarog', destination: 'odoo', path: ['swarog', 'odoo'], proposed: false,
      payload: { latency_ms: ms, server_version: '18.0', status: 'ok' },
    };
  },
];

const rng = seededRng(1729);
let last = -1;

export function nextAmbientEvent(): AmbientEvent {
  let index = Math.floor(rng() * templates.length);
  if (index === last) index = (index + 1) % templates.length;
  last = index;
  return { ...(templates[index] as (r: Rng) => AmbientEvent)(rng), ambient: true };
}

export function nextAmbientDelay(): number {
  return 10_000 + Math.floor(rng() * 10_000);
}

/** Answers shaped like `store`'s: an absent optional field is left out, as the server leaves it. */
import { vi } from 'vitest';

export interface Spec {
  id: string;
  price?: number;
  currency?: string;
  available?: number;
  /** Axis name to value. */
  axes?: Record<string, string>;
  vat?: number;
  /** The lowest price before an announced reduction. */
  lowest?: number;
  texts?: object;
  description?: string;
}

const reduction = (lowest?: number) => (lowest === undefined ? {} : { reduction: { lowest_price: lowest, starts_at: '2026-12-01T00:00:00Z' } });

const axes = (values: Record<string, string> = {}) => Object.entries(values);

export const card = (id: string, variants: Spec[] = [{ id }], extra: object = {}) => ({
  id,
  source: 'fake',
  name: `Name ${id}`,
  ...extra,
  variants: variants.map((v) => ({
    product_id: v.id,
    ...(v.axes ? { axes: axes(v.axes).map(([axis, value]) => ({ axis, value })) } : {}),
    price: v.price ?? 1000,
    currency: v.currency ?? 'EUR',
    available: v.available ?? 2,
    ...(v.vat === undefined ? {} : { vat_rate_bp: v.vat }),
    ...reduction(v.lowest),
  })),
});

export const family = (id: string, variants: Spec[] = [{ id }], extra: object = {}) => ({
  id,
  source: 'fake',
  name: `Name ${id}`,
  ...extra,
  variants: variants.map((v) => ({
    product: {
      product: { id: v.id, source: 'fake', external_ref: v.id, kind: 'good', title: `Title ${v.id}`, description: v.description ?? `About ${v.id}` },
      offer: { price: v.price ?? 1000, price_source: 'fiat', currency: v.currency ?? 'EUR', available_from: null, available_until: null, active: true },
      stock: { available: v.available ?? 2 },
      ...reduction(v.lowest),
    },
    ...(v.axes
      ? { axes: axes(v.axes).map(([axis, value]) => ({ axis, value, axis_label: { en: `${axis} en`, pl: `${axis} pl` }, value_label: { en: `${value} en` } })) }
      : {}),
    ...(v.texts ? { texts: v.texts } : {}),
    ...(v.vat === undefined ? {} : { vat_rate_bp: v.vat }),
  })),
});

/** The `facets` of a first page. */
export const facets = (extra: object = {}) => ({ total: 1, in_stock: 1, categories: [], axes: [], prices: [], ...extra });

export const json = (body: unknown, status = 200) => new Response(JSON.stringify(body), { status, headers: { 'Content-Type': 'application/json' } });

/** An operation refused as the gateway answers it: the bare text. */
export const refuse = (status: number, words = 'words') => new Response(words, { status, headers: { 'Content-Type': 'text/plain; charset=utf-8' } });

/** A refusal of `url`: the session routes alone word theirs in JSON. */
export const refuseAt = (url: string, status: number, words?: string) => (url.startsWith('/accounts/session/') ? json({ status: 'Refused', err: words ?? 'words' }, status) : refuse(status, words));

type Answer = () => Response | Promise<Response>;

/**
 * A server with a config, the families by the id in the address (an unknown one is a 404) and a
 * list that answers each cursor with `page`.
 */
export function serve({ families = {}, page, config = () => json({ api_key: 'browser-key' }) }: { families?: Record<string, Answer>; page?: (cursor: string, body: Record<string, unknown>) => Response | Promise<Response>; config?: () => Response }) {
  const calls: { url: string; init: RequestInit }[] = [];
  vi.stubGlobal('fetch', async (url: string, init: RequestInit) => {
    calls.push({ url, init });
    if (url === 'config.json') return config();
    if (url === '/store/families/list' && page) {
      const body = JSON.parse(init.body as string) as Record<string, unknown>;
      return page(body.cursor as string, body);
    }
    return (families[url.replace('/store/families/', '')] ?? (() => refuse(404, 'no such family')))();
  });
  return calls;
}

export const netOf = (gross: number) => Math.round(gross / 1.23);
export const SOON = '2026-12-30T10:00:00Z';

/** A request as the store answers it: a piece is 9.00 gross, the delivery 15.00. */
export const approval = (id: string, extra: Record<string, unknown> = {}, lines: { product_id: string; quantity: number }[] = [{ product_id: 'a', quantity: 10 }]) => {
  const products = lines.reduce((sum, l) => sum + l.quantity * 900, 0);
  return {
    id,
    company_id: 'c1',
    user_id: 'ann',
    state: 'waiting',
    revision: 1,
    currency: 'EUR',
    lines: lines.map((l) => ({ ...l, title: `Knife ${l.product_id}`, unit_price: 900, net_price: netOf(900), net_total: netOf(900 * l.quantity) })),
    products_total: products,
    delivery: { key: 'courier', names: { en: 'Courier', pl: 'Kurier' }, price: 1500, net_price: netOf(1500) },
    total: products + 1500,
    net_total: netOf(products + 1500),
    limit: { amount: 5000, currency: 'EUR' },
    created_at: '2026-12-20T10:00:00Z',
    asked_at: '2026-12-20T10:00:00Z',
    expires_at: SOON,
    ...extra,
  };
};

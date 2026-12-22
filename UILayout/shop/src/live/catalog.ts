/** The catalogue as `store` answers it (`api/store`: `ProductView`, `ProductPage`). */
import { ApiError } from '../api/error';
import { connect } from './client';

export interface LiveProduct {
  id: string;
  title: string;
  description: string;
  /** Minor units of `currency`. */
  price: number;
  currency: string;
  available: number;
  active: boolean;
  /** RFC 3339; an absent bound is open. */
  availableFrom?: string;
  availableUntil?: string;
}

const PAGE_LIMIT = 100;
export const MAX_PAGES = 100;

const malformed = () => new ApiError('Unavailable', 'The shop answered with something that is not a catalogue.');

type Fields = Record<string, unknown>;
const fields = (value: unknown): Fields => (typeof value === 'object' && value !== null ? (value as Fields) : {});

const isBound = (value: unknown): value is string | null | undefined => value === undefined || value === null || typeof value === 'string';

export function toProduct(view: unknown): LiveProduct {
  const { product, offer, stock } = fields(view);
  const { id, title, description } = fields(product);
  const { price, currency, active, available_from: from, available_until: until } = fields(offer);
  const { available } = fields(stock);
  if (typeof id !== 'string' || id === '' || typeof title !== 'string' || typeof description !== 'string') throw malformed();
  if (typeof price !== 'number' || !Number.isSafeInteger(price) || typeof currency !== 'string' || !/^[A-Z]{3}$/.test(currency)) throw malformed();
  if (typeof available !== 'number' || typeof active !== 'boolean' || !isBound(from) || !isBound(until)) throw malformed();
  return { id, title, description, price, currency, available, active, availableFrom: from ?? undefined, availableUntil: until ?? undefined };
}

const RFC_3339 = /^(\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d)(\.\d+)?(Z|[+-]\d\d:\d\d)$/;

/** Milliseconds since the epoch, or NaN for anything that is not an RFC 3339 timestamp. */
function instant(timestamp: string): number {
  const parts = RFC_3339.exec(timestamp);
  if (!parts) return Number.NaN;
  // `Date` is specified for three fraction digits; the server writes six.
  return Date.parse(`${parts[1]}${(parts[2] ?? '').slice(0, 4)}${parts[3]}`);
}

/**
 * The list query's rule (`store`'s `LIST_SQL`), for a product read by id: the offer is active,
 * `from <= now` and `until > now`. A bound that cannot be read keeps the product off sale.
 */
export function onSale({ active, availableFrom, availableUntil }: LiveProduct, now: number): boolean {
  if (!active) return false;
  if (availableFrom !== undefined && !(instant(availableFrom) <= now)) return false;
  return availableUntil === undefined || instant(availableUntil) > now;
}

/** One product by id, on sale or not. An unknown id is `ApiError` `NotFound`. */
export async function getProduct(id: string): Promise<LiveProduct> {
  const { get } = await connect();
  return toProduct(await get(`/store/products/${encodeURIComponent(id)}`));
}

/**
 * Every product on sale. A list that cannot be read to its end is an error, never a shorter list:
 * a cursor that comes back twice or more than `MAX_PAGES` pages stops the walk.
 */
export async function listProducts(): Promise<LiveProduct[]> {
  const { post } = await connect();
  const products: LiveProduct[] = [];
  const seen = new Set<string>();
  let cursor = '';
  for (let page = 0; page < MAX_PAGES; page += 1) {
    const body = fields(await post('/store/products/list', { cursor, limit: PAGE_LIMIT }));
    if (!Array.isArray(body.items) || typeof body.next_cursor !== 'string') throw malformed();
    products.push(...body.items.map(toProduct));
    cursor = body.next_cursor;
    if (cursor === '') return products;
    if (seen.has(cursor)) throw new ApiError('Unavailable', 'The shop repeated a page of the catalogue.');
    seen.add(cursor);
  }
  throw new ApiError('Unavailable', 'The catalogue is longer than this page can read.');
}

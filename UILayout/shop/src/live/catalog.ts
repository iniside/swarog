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
}

const PAGE_LIMIT = 100;
export const MAX_PAGES = 100;

const malformed = () => new ApiError('Unavailable', 'The shop answered with something that is not a catalogue.');

type Fields = Record<string, unknown>;
const fields = (value: unknown): Fields => (typeof value === 'object' && value !== null ? (value as Fields) : {});

export function toProduct(view: unknown): LiveProduct {
  const { product, offer, stock } = fields(view);
  const { id, title, description } = fields(product);
  const { price, currency } = fields(offer);
  const { available } = fields(stock);
  if (typeof id !== 'string' || id === '' || typeof title !== 'string' || typeof description !== 'string') throw malformed();
  if (typeof price !== 'number' || !Number.isSafeInteger(price) || typeof currency !== 'string' || !/^[A-Z]{3}$/.test(currency)) throw malformed();
  if (typeof available !== 'number') throw malformed();
  return { id, title, description, price, currency, available };
}

/**
 * Every product on sale. A list that cannot be read to its end is an error, never a shorter list:
 * a cursor that comes back twice or more than `MAX_PAGES` pages stops the walk.
 */
export async function listProducts(): Promise<LiveProduct[]> {
  const post = await connect();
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

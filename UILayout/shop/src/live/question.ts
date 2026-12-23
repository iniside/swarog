/**
 * What the listing is asked, and its place in the address. The address is the state: the live page
 * reads the question from it and writes it back, and anything it cannot read is ignored.
 */
import { exponent } from '../lib/money';

export type SortKey = 'price_asc' | 'price_desc' | 'rating';

export interface Question {
  query: string;
  sort?: SortKey;
  category?: { source: string; reference: string };
  /** One value per axis, in axis order. */
  axes: { axis: string; value: string }[];
  /** ISO 4217; the price bounds are in its minor units and need it. */
  currency?: string;
  min?: number;
  max?: number;
  stock: boolean;
  /** Families whose average is at least this many whole stars. */
  stars?: number;
}

// The caps of `api/store`: a question beyond one of them is refused whole.
const MAX_QUERY_BYTES = 200;
const MAX_QUERY_WORDS = 10;
const MAX_VALUES = 100;
const MAX_PRICE = 1_000_000_000;

const bytes = (text: string) => new TextEncoder().encode(text).length;
const named = (text: string, cap: number) => text !== '' && bytes(text) <= cap && !/\p{Cc}/u.test(text);

/** A query as the server takes it: one line, its first words only, cut between characters. */
export function cleanQuery(text: string): string {
  let out = text.replace(/\p{Cc}/gu, ' ').trim();
  const extra = [...out.matchAll(/[\p{L}\p{N}]+/gu)][MAX_QUERY_WORDS];
  if (extra) out = out.slice(0, extra.index);
  const points = [...out];
  while (bytes(points.join('')) > MAX_QUERY_BYTES) points.pop();
  return points.join('').trim();
}

function amount(text: string | null): number | undefined {
  const value = text !== null && /^\d{1,10}$/.test(text) ? Number(text) : undefined;
  return value !== undefined && value <= MAX_PRICE ? value : undefined;
}

export function readQuestion(params: URLSearchParams): Question {
  const sort = params.get('sort');
  const cat = params.get('cat') ?? '';
  const slash = cat.indexOf('/');
  const source = cat.slice(0, Math.max(0, slash));
  const reference = cat.slice(slash + 1);
  const axes = new Map<string, string>();
  for (const [name, value] of params) {
    const axis = name.slice(2);
    if (name.startsWith('a.') && named(axis, 32) && named(value, 48) && !axes.has(axis) && axes.size < MAX_VALUES - 1) axes.set(axis, value);
  }
  const code = params.get('cur') ?? '';
  const currency = /^[A-Z]{3}$/.test(code) ? code : undefined;
  let min = currency ? amount(params.get('min')) : undefined;
  let max = currency ? amount(params.get('max')) : undefined;
  if (min !== undefined && max !== undefined && min > max) min = max = undefined;
  return {
    query: cleanQuery(params.get('q') ?? ''),
    sort: sort === 'price_asc' || sort === 'price_desc' || sort === 'rating' ? sort : undefined,
    category: named(source, 32) && named(reference, 64) ? { source, reference } : undefined,
    axes: [...axes].map(([axis, value]) => ({ axis, value })).sort((a, b) => a.axis.localeCompare(b.axis)),
    currency,
    min,
    max,
    stock: params.get('stock') === '1',
    stars: /^[1-5]$/.test(params.get('stars') ?? '') ? Number(params.get('stars')) : undefined,
  };
}

/** The one spelling of a question, so equal questions have equal addresses. */
export function writeQuestion(q: Question): URLSearchParams {
  const params = new URLSearchParams();
  if (q.query) params.set('q', q.query);
  if (q.category) params.set('cat', `${q.category.source}/${q.category.reference}`);
  for (const { axis, value } of q.axes) params.set(`a.${axis}`, value);
  if (q.currency) params.set('cur', q.currency);
  if (q.min !== undefined) params.set('min', String(q.min));
  if (q.max !== undefined) params.set('max', String(q.max));
  if (q.stock) params.set('stock', '1');
  if (q.stars) params.set('stars', String(q.stars));
  if (q.sort) params.set('sort', q.sort);
  return params;
}

export const hasFilters = (q: Question) => Boolean(q.category || q.axes.length || q.currency || q.stock || q.stars);

/** The question without its filters; the query and the order stay. */
export const unfiltered = ({ query, sort }: Question): Question => ({ query, sort, axes: [], stock: false });

/** The fields of `store.listFamilies` that say what is asked; absent ones are left out. */
export function requestOf(q: Question) {
  const filter = {
    ...(q.category && { categories: [q.category] }),
    ...(q.currency && { currency: q.currency }),
    ...(q.min !== undefined && { price_min: q.min }),
    ...(q.max !== undefined && { price_max: q.max }),
    ...(q.stock && { in_stock: true }),
    ...(q.stars && { stars_min: q.stars }),
    ...(q.axes.length > 0 && { axes: q.axes.map(({ axis, value }) => ({ axis, values: [value] })) }),
  };
  return {
    ...(Object.keys(filter).length > 0 && { filter }),
    ...(q.sort && { sort: q.sort }),
    ...(q.query && { query: q.query }),
  };
}

/**
 * An amount as people write it (comma or dot, spaces between thousands) in minor units, read digit by
 * digit so no fraction is rounded. Empty is undefined; anything else that is no such amount is null.
 */
export function parseAmount(text: string, currency: string): number | undefined | null {
  const plain = text.replace(/\s/g, '');
  if (plain === '') return undefined;
  const parts = /^(\d+)(?:[.,](\d*))?$/.exec(plain);
  const digits = exponent(currency);
  if (!parts || (parts[2]?.length ?? 0) > digits) return null;
  const minor = Number(parts[1] + (parts[2] ?? '').padEnd(digits, '0'));
  return minor <= MAX_PRICE ? minor : null;
}

/** Minor units back as the field shows them, without a currency. */
export function amountText(minor: number, currency: string, separator: string): string {
  const digits = exponent(currency);
  const padded = String(minor).padStart(digits + 1, '0');
  const whole = padded.slice(0, padded.length - digits);
  const fraction = padded.slice(padded.length - digits);
  return digits === 0 || /^0*$/.test(fraction) ? whole : `${whole}${separator}${fraction}`;
}

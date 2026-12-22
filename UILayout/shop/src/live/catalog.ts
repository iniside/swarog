/** The catalogue as `store` answers its family reads (`api/store`: `FamilyPage`, `FamilyView`). */
import { ApiError } from '../api/error';
import { connect } from './client';

/** A text in Polish, English, both or neither. */
export interface LocalText {
  pl?: string;
  en?: string;
}

export interface LiveAxis {
  axis: string;
  value: string;
}

export interface LiveLabelledAxis extends LiveAxis {
  axisLabel: LocalText;
  valueLabel: LocalText;
}

/** What a card and a page both know about one product of a family. */
export interface LiveOption {
  id: string;
  axes: LiveAxis[];
  /** Gross, in minor units of `currency`. */
  price: number;
  currency: string;
  /** 0 is sold out. */
  available: number;
  /** The lowest price of the 30 days before the announced reduction, in minor units of `currency`. */
  lowestPrice?: number;
  /** Basis points; information only. */
  vatRateBp?: number;
}

/** A file of the shop, at `path` on the origin that answered. */
export interface LiveImage {
  path: string;
  alt: LocalText;
}

export interface LiveMedia extends LiveImage {
  kind: 'image' | 'model';
}

export interface LiveVariant extends LiveOption {
  axes: LiveLabelledAxis[];
  /** The product's words of no stated language. */
  title: string;
  description: string;
  localDescription: LocalText;
  /** Pictures and the 3D model, in the feeder's order. */
  media: LiveMedia[];
}

interface LiveHead {
  id: string;
  name: string;
  names: LocalText;
  tagline: LocalText;
  badge: LocalText;
  category: LocalText;
}

export interface LiveCard extends LiveHead {
  image?: LiveImage;
  variants: LiveOption[];
}

export interface LiveFamily extends LiveHead {
  description: LocalText;
  care: LocalText;
  tags: LocalText[];
  specs: { label: LocalText; value: LocalText }[];
  /** The ones on sale; empty when none is. */
  variants: LiveVariant[];
}

const PAGE_LIMIT = 100;
export const MAX_PAGES = 100;

const malformed = () => new ApiError('Unavailable', 'The shop answered with something that is not a catalogue.');

type Fields = Record<string, unknown>;
const fields = (value: unknown): Fields => (typeof value === 'object' && value !== null ? (value as Fields) : {});

function text(value: unknown): string {
  if (typeof value !== 'string') throw malformed();
  return value;
}

function id(value: unknown): string {
  if (text(value) === '') throw malformed();
  return value as string;
}

/** The server leaves an empty list out. */
function list(value: unknown): unknown[] {
  if (value === undefined) return [];
  if (!Array.isArray(value)) throw malformed();
  return value;
}

/** The server leaves a missing language, and a text with neither, out. */
function localText(value: unknown): LocalText {
  const { pl, en } = fields(value);
  const out: LocalText = {};
  if (pl !== undefined && pl !== null) out.pl = text(pl);
  if (en !== undefined && en !== null) out.en = text(en);
  return out;
}

/** The server leaves `reduction` out when there is none. */
function lowestPrice(reduction: unknown): number | undefined {
  if (reduction === undefined || reduction === null) return undefined;
  const { lowest_price: lowest } = fields(reduction);
  if (typeof lowest !== 'number' || !Number.isSafeInteger(lowest)) throw malformed();
  return lowest;
}

function amounts(price: unknown, currency: unknown, available: unknown, vat: unknown) {
  if (typeof price !== 'number' || !Number.isSafeInteger(price) || typeof currency !== 'string' || !/^[A-Z]{3}$/.test(currency)) throw malformed();
  if (typeof available !== 'number') throw malformed();
  if (vat !== undefined && vat !== null && typeof vat !== 'number') throw malformed();
  return { price, currency, available, vatRateBp: typeof vat === 'number' ? vat : undefined };
}

function axis(value: unknown): LiveLabelledAxis {
  const view = fields(value);
  return { axis: id(view.axis), value: id(view.value), axisLabel: localText(view.axis_label), valueLabel: localText(view.value_label) };
}

function image(value: unknown): LiveImage {
  const view = fields(value);
  return { path: id(view.path), alt: localText(view.alt) };
}

/** A kind this page cannot show is left out. */
function media(value: unknown): LiveMedia[] {
  return list(value).flatMap((item) => {
    const { kind } = fields(item);
    return kind === 'image' || kind === 'model' ? [{ kind, ...image(item) }] : [];
  });
}

function head(view: Fields): LiveHead {
  return {
    id: id(view.id),
    name: text(view.name),
    names: localText(view.names),
    tagline: localText(view.tagline),
    badge: localText(view.badge),
    category: localText(fields(view.category).name),
  };
}

export function toCard(value: unknown): LiveCard {
  const view = fields(value);
  const variants = list(view.variants).map((item) => {
    const v = fields(item);
    return { id: id(v.product_id), axes: list(v.axes).map(axis), ...amounts(v.price, v.currency, v.available, v.vat_rate_bp), lowestPrice: lowestPrice(v.reduction) };
  });
  if (variants.length === 0) throw malformed();
  return { ...head(view), image: view.image === undefined ? undefined : image(view.image), variants };
}

function toVariant(value: unknown): LiveVariant {
  const v = fields(value);
  const { product, offer, stock, reduction } = fields(v.product);
  const { id: productId, title, description } = fields(product);
  const { price, currency } = fields(offer);
  return {
    id: id(productId),
    title: text(title),
    description: text(description),
    localDescription: localText(fields(v.texts).description),
    media: media(v.media),
    axes: list(v.axes).map(axis),
    ...amounts(price, currency, fields(stock).available, v.vat_rate_bp),
    lowestPrice: lowestPrice(reduction),
  };
}

export function toFamily(value: unknown): LiveFamily {
  const view = fields(value);
  if (!Array.isArray(view.variants)) throw malformed();
  return {
    ...head(view),
    description: localText(view.description),
    care: localText(view.care),
    tags: list(view.tags).map(localText),
    specs: list(view.specs).map((item) => {
      const { label, value: cell } = fields(item);
      return { label: localText(label), value: localText(cell) };
    }),
    variants: view.variants.map(toVariant),
  };
}

/** One family by its id or by the id of any of its products. An unknown id is `ApiError` `NotFound`. */
export async function getFamily(familyOrProductId: string): Promise<LiveFamily> {
  const { get } = await connect();
  return toFamily(await get(`/store/families/${encodeURIComponent(familyOrProductId)}`));
}

/**
 * Every family with something on sale, each id once. A list that cannot be read to its end is an
 * error, never a shorter list: a cursor that comes back twice or more than `MAX_PAGES` pages stops
 * the walk.
 */
export async function listFamilies(): Promise<LiveCard[]> {
  const { post } = await connect();
  // A family that changes between two pages can be on both.
  const families = new Map<string, LiveCard>();
  const seen = new Set<string>();
  let cursor = '';
  for (let page = 0; page < MAX_PAGES; page += 1) {
    const body = fields(await post('/store/families/list', { cursor, limit: PAGE_LIMIT }));
    if (!Array.isArray(body.items) || typeof body.next_cursor !== 'string') throw malformed();
    for (const card of body.items.map(toCard)) if (!families.has(card.id)) families.set(card.id, card);
    cursor = body.next_cursor;
    if (cursor === '') return [...families.values()];
    if (seen.has(cursor)) throw new ApiError('Unavailable', 'The shop repeated a page of the catalogue.');
    seen.add(cursor);
  }
  throw new ApiError('Unavailable', 'The catalogue is longer than this page can read.');
}

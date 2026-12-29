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
  /** In a listing: the variant does not match what the family was found by. */
  filteredOut?: boolean;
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

/** The public reviews of a family's products. */
export interface LiveRating {
  count: number;
  /** Hundredths of a star: 450 is 4.5. */
  averageHundredths: number;
}

/** `code`, `title`, `titles` and the labels are absent from an older server, and from the last cards of a very large answer. */
export interface LiveCardVariant extends LiveOption {
  axes: LiveLabelledAxis[];
  /** As the feeder wrote it. */
  code?: string;
  /** The product's own words, `title` in no stated language. */
  title?: string;
  titles: LocalText;
}

export interface LiveCard extends LiveHead {
  /** The shop's source of the products; one order takes one. */
  source: string;
  image?: LiveImage;
  /** Absent without a review, and from a server that knows none. */
  rating?: LiveRating;
  variants: LiveCardVariant[];
}

/** How many families each filter would leave. */
export interface Facets {
  total: number;
  inStock: number;
  categories: { source: string; reference: string; name: LocalText; families: number }[];
  axes: { axis: string; label: LocalText; values: { value: string; label: LocalText; families: number }[] }[];
  /** By currency code, in minor units. */
  prices: { currency: string; min: number; max: number }[];
  /** How many families `from n stars` lets through; empty when none is rated, or from a server that knows no reviews. */
  stars: { stars: number; families: number }[];
}

export interface Page {
  cards: LiveCard[];
  /** Empty on the last page. */
  cursor: string;
  facets?: Facets;
  /** A close query that finds something, when the one asked finds nothing. */
  suggestion?: string;
}

/** A product that fills a part of a set; it may be of another family. Prices are gross, in minor units of the set's currency. */
export interface LiveSetProduct {
  productId: string;
  familyId: string;
  name: string;
  names: LocalText;
  axes: LiveLabelledAxis[];
  image?: LiveImage;
  /** What a piece costs alone, and what it costs in the set. */
  price: number;
  setPrice: number;
  available: number;
}

/** Products that cost less bought together, one of each part; only those that can be bought are told. */
export interface LiveSet {
  id: string;
  name: LocalText;
  text: LocalText;
  percent: number;
  currency: string;
  parts: LiveSetProduct[][];
}

/** What a customer can add to every piece of some variants for a price, such as an engraving. */
export interface LiveExtra {
  key: string;
  names: LocalText;
  description: LocalText;
  /** For one piece, gross, in minor units of `currency`. */
  price: number;
  currency: string;
  /** How many characters the customer can write; absent for an extra without a text. */
  textMax?: number;
  /** The piece then comes back only when it is damaged, wrong or not as described. */
  noReturn: boolean;
  productIds: string[];
}

export interface LiveFamily extends LiveHead {
  /** Empty from a shop with none, and from an older server. */
  extras: LiveExtra[];
  /** The product sets to offer with this family; empty from a shop with none, and from an older server. */
  sets: LiveSet[];
  /** The shop's source of the products; one order takes one. */
  source: string;
  description: LocalText;
  care: LocalText;
  tags: LocalText[];
  specs: { label: LocalText; value: LocalText }[];
  /** The ones on sale; empty when none is. */
  variants: LiveVariant[];
}

export const PAGE_LIMIT = 24;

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

const optionalText = (value: unknown) => (value === undefined || value === null ? undefined : text(value));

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

function rating(value: unknown): LiveRating | undefined {
  if (value === undefined || value === null) return undefined;
  const view = fields(value);
  const read = { count: count(view.count), averageHundredths: count(view.average_hundredths) };
  return read.count > 0 ? read : undefined;
}

export function toCard(value: unknown): LiveCard {
  const read = readCard(value);
  if (read.variants.length === 0) throw malformed();
  return read;
}

/** A card with no variant is a family with nothing on sale. */
function readCard(value: unknown): LiveCard {
  const view = fields(value);
  const variants = list(view.variants).map((item) => {
    const v = fields(item);
    const read = {
      id: id(v.product_id),
      code: optionalText(v.code),
      title: optionalText(v.title),
      titles: localText(v.titles),
      axes: list(v.axes).map(axis),
      ...amounts(v.price, v.currency, v.available, v.vat_rate_bp),
      lowestPrice: lowestPrice(v.reduction),
    };
    return v.filtered_out === true ? { ...read, filteredOut: true } : read;
  });
  return { ...head(view), source: id(view.source), image: view.image === undefined ? undefined : image(view.image), rating: rating(view.rating), variants };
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

function toSetProduct(value: unknown): LiveSetProduct {
  const v = fields(value);
  return {
    productId: id(v.product_id),
    familyId: id(v.family_id),
    name: text(v.name),
    names: localText(v.names),
    axes: list(v.axes).map(axis),
    image: v.image === undefined ? undefined : image(v.image),
    price: count(v.price),
    setPrice: count(v.set_price),
    available: count(v.available),
  };
}

function toSet(value: unknown): LiveSet {
  const view = fields(value);
  const currency = text(view.currency);
  if (!/^[A-Z]{3}$/.test(currency)) throw malformed();
  const parts = list(view.parts).map((part) => list(fields(part).products).map(toSetProduct));
  if (parts.length === 0 || parts.some((products) => products.length === 0)) throw malformed();
  return { id: id(view.id), name: localText(view.name), text: localText(view.text), percent: count(view.percent), currency, parts };
}

function toExtra(value: unknown): LiveExtra {
  const e = fields(value);
  const currency = text(e.currency);
  if (!/^[A-Z]{3}$/.test(currency)) throw malformed();
  return {
    key: id(e.key),
    names: localText(e.names),
    description: localText(e.description),
    price: count(e.price),
    currency,
    ...(e.text_max !== undefined && e.text_max !== null && { textMax: count(e.text_max) }),
    noReturn: e.no_return === true,
    productIds: list(e.product_ids).map(id),
  };
}

export function toFamily(value: unknown): LiveFamily {
  const view = fields(value);
  if (!Array.isArray(view.variants)) throw malformed();
  return {
    ...head(view),
    source: id(view.source),
    description: localText(view.description),
    care: localText(view.care),
    tags: list(view.tags).map(localText),
    specs: list(view.specs).map((item) => {
      const { label, value: cell } = fields(item);
      return { label: localText(label), value: localText(cell) };
    }),
    variants: view.variants.map(toVariant),
    sets: list(view.sets).map(toSet),
    extras: list(view.extras).map(toExtra),
  };
}

/** One family by its id or by the id of any of its products. An unknown id is `ApiError` `NotFound`. */
export async function getFamily(familyOrProductId: string): Promise<LiveFamily> {
  const { get } = await connect();
  return toFamily(await get(`/store/families/${encodeURIComponent(familyOrProductId)}`));
}

function count(value: unknown): number {
  if (typeof value !== 'number' || !Number.isSafeInteger(value)) throw malformed();
  return value;
}

function toFacets(value: unknown): Facets {
  const view = fields(value);
  return {
    total: count(view.total),
    inStock: count(view.in_stock),
    categories: list(view.categories).map((item) => {
      const c = fields(item);
      return { source: id(c.source), reference: id(c.reference), name: localText(c.name), families: count(c.families) };
    }),
    axes: list(view.axes).map((item) => {
      const a = fields(item);
      return {
        axis: id(a.axis),
        label: localText(a.label),
        values: list(a.values).map((entry) => {
          const v = fields(entry);
          return { value: id(v.value), label: localText(v.label), families: count(v.families) };
        }),
      };
    }),
    prices: list(view.prices).map((item) => {
      const p = fields(item);
      return { currency: id(p.currency), min: count(p.min), max: count(p.max) };
    }),
    stars: list(view.stars).map((item) => {
      const s = fields(item);
      return { stars: count(s.stars), families: count(s.families) };
    }),
  };
}

/**
 * One page of the listing. `asked` is `requestOf` a question. The facets describe the whole listing,
 * so only the first page asks for them.
 */
export async function listPage(asked: object, cursor: string): Promise<Page> {
  const { post } = await connect();
  const body = fields(await post('/store/families/list', { cursor, limit: PAGE_LIMIT, ...asked, ...(cursor === '' && { facets: true }) }));
  if (!Array.isArray(body.items) || typeof body.next_cursor !== 'string') throw malformed();
  return {
    cards: body.items.map(toCard),
    cursor: body.next_cursor,
    facets: body.facets === undefined ? undefined : toFacets(body.facets),
    suggestion: typeof body.suggestion === 'string' && body.suggestion !== '' ? body.suggestion : undefined,
  };
}

/** How many products one `familyCards` names (`api/store`). */
export const MAX_CARD_PRODUCTS = 50;

export interface AskedFamily {
  /** Those of the asked products that are in the family. */
  productIds: string[];
  card: LiveCard;
}

/** The families of up to 50 products, those with nothing on sale too; an id the shop does not know is left out. */
export async function familyCards(productIds: string[]): Promise<AskedFamily[]> {
  const { post } = await connect();
  const body = await post('/store/families/cards', { product_ids: productIds });
  if (!Array.isArray(body)) throw malformed();
  return body.map((item) => {
    const view = fields(item);
    return { productIds: list(view.product_ids).map(id), card: readCard(view.card) };
  });
}

/** How many codes one `productsByCode` names, and the bytes of the longest one a product can have (`api/store`). */
export const MAX_ASKED_CODES = 50;
export const MAX_CODE_BYTES = 128;

/** A product on sale found by the code its feeder gave it. */
export interface CodeProduct {
  productId: string;
  source: string;
  /** As the feeder wrote it. */
  code: string;
  familyId: string;
  /** The family's. */
  name: string;
  names: LocalText;
  /** The product's own. */
  title: string;
  titles: LocalText;
  axes: LiveLabelledAxis[];
  /** The public price, gross, in minor units of `currency`. */
  price: number;
  currency: string;
  /** 0 is sold out. */
  available: number;
  /** Basis points; without it the product cannot be ordered for a company. */
  vatRateBp?: number;
}

/** What a code fits; no products when nothing on sale has it. */
export interface CodeMatch {
  products: CodeProduct[];
  /** Others fit too and are not told. */
  more: boolean;
}

function toCodeProduct(value: unknown): CodeProduct {
  const v = fields(value);
  return {
    productId: id(v.product_id),
    source: id(v.source),
    code: id(v.code),
    familyId: id(v.family_id),
    name: text(v.name),
    names: localText(v.names),
    title: text(v.title),
    titles: localText(v.titles),
    axes: list(v.axes).map(axis),
    ...amounts(v.price, v.currency, v.available, v.vat_rate_bp),
  };
}

/** What each of up to 50 codes fits, in the order asked. Undefined when the shop has no such call: an older server answers 404, a key without the operation 403. */
export async function productsByCode(codes: string[]): Promise<CodeMatch[] | undefined> {
  const { post } = await connect();
  let body: unknown;
  try {
    body = await post('/store/products/by-code', { codes });
  } catch (error) {
    if (error instanceof ApiError && (error.status === 404 || error.status === 403)) return undefined;
    throw error;
  }
  if (!Array.isArray(body) || body.length !== codes.length) throw malformed();
  return body.map((item) => {
    const match = fields(item);
    return { products: list(match.products).map(toCodeProduct), more: match.more === true };
  });
}

/** A product of a cart as it is now. */
export interface ProductCheck {
  productId: string;
  /** Minor units of `currency`. */
  price: number;
  currency: string;
  onSale: boolean;
  available: number;
}

/** Price, stock and sale state of up to 50 products; an id the shop does not know is left out. */
export async function checkProducts(productIds: string[]): Promise<ProductCheck[]> {
  const { post } = await connect();
  const body = await post('/store/products/check', { product_ids: productIds });
  if (!Array.isArray(body)) throw malformed();
  return body.map((item) => {
    const v = fields(item);
    if (typeof v.on_sale !== 'boolean') throw malformed();
    const { price, currency, available } = amounts(v.price, v.currency, v.available, undefined);
    return { productId: id(v.product_id), price, currency, onSale: v.on_sale, available };
  });
}

/** What a cart costs, as `store` counts it with its product sets and a promo code (`api/store`: `CartQuote`), and why a code or a checkout is refused. */
import { create } from 'zustand';
import { ApiError } from '../api/error';
import { keyOf } from './cart';
import type { LocalText } from './catalog';
import { connect } from './client';
import type { OrderLine } from './orders';

/** The fixed words of `api/store`; any other is told in general terms. */
export const CODE_NOT_VALID = 'code_not_valid';
export const CODE_ALREADY_USED = 'code_already_used';
export const CODE_HELD_BY_UNPAID_ORDER = 'code_held_by_unpaid_order';
export const CODE_OTHER_CURRENCY = 'code_other_currency';
export const CODE_NO_PRODUCT = 'code_no_product';
export const CODE_SUM_TOO_SMALL = 'code_sum_too_small';
export const CODE_TAKES_NOTHING = 'code_takes_nothing';
export const CODE_TOTAL_TOO_SMALL = 'code_total_too_small';
export const CODE_SETS_CHEAPER = 'code_sets_cheaper';

/** Why an extra of a line cannot be had, by the same rule. */
export const EXTRA_NOT_OFFERED = 'extra_not_offered';
/** The call takes no extras at all: one for a company. */
export const EXTRAS_NOT_TAKEN = 'extras_not_taken';

/** The word a refusal's message starts with; undefined when it has none. */
export const refusalWord = (message: string) => /^([a-z_]+): /.exec(message)?.[1];

/** Pieces of a product that are in one set and cost the same in it, before the code. */
export interface SetPieces {
  quantity: number;
  price: number;
  percent: number;
}

/** What a set takes off the shop's prices. */
export interface SetSaving {
  id: string;
  names: LocalText;
  percent: number;
  takenOff: number;
}

/** The asked extras of a line: what those it has cost, and why it cannot have the others. */
export interface LineExtras {
  /** `price` is for one piece, `total` for all of the line. */
  had: { key: string; price: number; total: number }[];
  refused: { key: string; reason: string }[];
}

/** A priced cart, every amount in minor units of `currency`. It is kept with a sent order, so it is plain data. */
export interface CartPrice {
  currency: string;
  /** The code it is counted with, and its percentage. */
  code?: string;
  percent?: number;
  /** The shop's price of a piece, by product id. */
  listPrices: Record<string, number>;
  /** By the key of a line (`keyOf`), here and in `lowered` and `extras`. */
  inSets?: Record<string, SetPieces[]>;
  /** The pieces the code lowered; only when there are sets and it left other pieces alone. */
  lowered?: Record<string, LoweredPieces[]>;
  sets?: SetSaving[];
  /** Of the lines that ask for some. */
  extras?: Record<string, LineExtras>;
  /** What all of them cost, beside the products; absent when that is nothing. */
  extrasTotal?: number;
  listTotal: number;
  /** What the code takes off. */
  takenOff: number;
  productsTotal: number;
  /** 0 when it is free or none is offered; absent while a method is still to be chosen. */
  delivery?: number;
  /** `productsTotal`, `extrasTotal` and `delivery`. */
  total: number;
  /** The VAT in `total`; absent when the shop does not tell it. */
  vat?: number;
  /** Set when it is counted for a company; `listPrices` are then the company's. Never kept in the browser. */
  company?: CompanyAmounts;
}

/** The net amounts of a cart. An absent one has no known VAT rate. */
export interface CompanyAmounts {
  /** Of the whole `total`; it can differ from the sum of the net amounts of the lines. */
  net?: number;
  deliveryNet?: number;
  /** By the key of a line: a piece and all its pieces, gross and net. */
  lines: Record<string, { price: number; total: number; net?: number; netTotal?: number }>;
}

/** Why a cart cannot be ordered for a company, and what of it is in the way. */
export interface Obstacle {
  reason: string;
  productIds: string[];
  delivery: boolean;
  /** The buyer's, with `company_over_limit`. */
  limit?: OrderLimit;
}

/** Whether a manager's approval counts for a cart; `reason` is the store's word when not, and `orderId` the order that used it. */
export interface ApprovalFit {
  fits: boolean;
  reason?: string;
  orderId?: string;
}

/** The most one order for a company may come to: net, with the delivery, in minor units. */
export interface OrderLimit {
  amount: number;
  currency: string;
}

/** Joins the pieces with those of the same set price. */
export function addSetPieces(inSets: Record<string, SetPieces[]>, key: string, piece: SetPieces) {
  const held = (inSets[key] ??= []);
  const same = held.find((one) => one.price === piece.price && one.percent === piece.percent);
  if (same) same.quantity += piece.quantity;
  else held.push({ ...piece });
}

/** What the extras of an order's line cost. */
export const soldExtras = ({ quantity, extras = [] }: { quantity: number; extras?: { key: string; price: number }[] }): LineExtras => ({ had: extras.map(({ key, price }) => ({ key, price, total: price * quantity })), refused: [] });

/** Joins the extras of an order's line with those of the other parts of the line that was asked for. */
export function addSoldExtras(all: Record<string, LineExtras>, key: string, line: Parameters<typeof soldExtras>[0]) {
  const held = all[key];
  const sold = soldExtras(line);
  all[key] = held ? { ...held, had: held.had.map((one) => ({ ...one, total: one.total + (sold.had.find((extra) => extra.key === one.key)?.total ?? 0) })) } : sold;
}

/** Pieces the code lowered, at what each costs with it. */
export interface LoweredPieces {
  quantity: number;
  price: number;
}

/** By `key`, that of the pieces' line. `before` is the price of a piece without the code, `price` what is paid for it. */
export function loweredByCode(pieces: { key: string; quantity: number; before: number; price: number }[]): Record<string, LoweredPieces[]> | undefined {
  const lowered = pieces.filter((piece) => piece.price < piece.before);
  if (lowered.length === 0 || lowered.length === pieces.length) return undefined;
  const byKey: Record<string, LoweredPieces[]> = {};
  for (const { key, quantity, price } of lowered) {
    const held = (byKey[key] ??= []);
    const same = held.find((one) => one.price === price);
    if (same) same.quantity += quantity;
    else held.push({ quantity, price });
  }
  return byKey;
}

export interface CodeRefusal {
  reason: string;
  /** The amount that is not reached. */
  least?: number;
}

export type CartAnswer =
  /** With a `refusal` of the asked code the price is that without it. */
  | { kind: 'price'; price: CartPrice; refusal?: CodeRefusal; obstacle?: Obstacle; approval?: ApprovalFit }
  /** The products are not on sale as they were asked: the cart has to be checked again. */
  | { kind: 'changed' };

/** Whether the shop quotes carts; unknown until it has answered once. */
export const useQuoting = create<{ offered?: boolean }>()(() => ({}));

type Fields = Record<string, unknown>;
export const fields = (value: unknown): Fields => (typeof value === 'object' && value !== null ? (value as Fields) : {});
export const present = (value: unknown) => value !== undefined && value !== null;
export const malformed = () => new ApiError('Unavailable', 'The shop answered with something that is not a quote.');

export function amount(value: unknown): number {
  if (!Number.isSafeInteger(value) || (value as number) < 0) throw malformed();
  return value as number;
}

export function readLimit(value: unknown): OrderLimit | undefined {
  if (!present(value)) return undefined;
  const limit = fields(value);
  if (typeof limit.currency !== 'string') throw malformed();
  return { amount: amount(limit.amount), currency: limit.currency };
}

/** The VAT breakdown only adds to a price: one this page cannot read is left out and the price stands. */
export function vatOf(value: unknown): { net?: number; vat?: number } {
  const { net, vat } = fields(value);
  const readable = [net, vat].every((one) => Number.isSafeInteger(one) && (one as number) >= 0);
  return readable ? { net: net as number, vat: vat as number } : {};
}

const whole = (n: unknown) => Number.isSafeInteger(n);

export function isCartPrice(value: unknown): value is CartPrice {
  const p = fields(value);
  return (
    typeof p.currency === 'string' &&
    (p.code === undefined || (typeof p.code === 'string' && whole(p.percent))) &&
    [p.listTotal, p.takenOff, p.productsTotal, p.total].every(whole) &&
    (p.delivery === undefined || whole(p.delivery)) &&
    (p.vat === undefined || whole(p.vat)) &&
    (p.extrasTotal === undefined || whole(p.extrasTotal)) &&
    (p.extras === undefined || Object.values(fields(p.extras)).every((one) => Array.isArray(fields(one).had) && Array.isArray(fields(one).refused))) &&
    typeof p.listPrices === 'object' &&
    p.listPrices !== null &&
    Object.values(p.listPrices).every(whole) &&
    (p.inSets === undefined || Object.values(fields(p.inSets)).every((pieces) => Array.isArray(pieces) && pieces.every((one) => [fields(one).quantity, fields(one).price, fields(one).percent].every(whole)))) &&
    (p.lowered === undefined || Object.values(fields(p.lowered)).every((pieces) => Array.isArray(pieces) && pieces.every((one) => [fields(one).quantity, fields(one).price].every(whole)))) &&
    (p.sets === undefined || (Array.isArray(p.sets) && p.sets.every((set) => typeof fields(set).id === 'string' && [fields(set).percent, fields(set).takenOff].every(whole))))
  );
}

/** Undefined when the shop has no quote: an older server answers 404, a key without the operation 403. */
async function ask(lines: OrderLine[], code?: string, method?: string): Promise<Fields | undefined> {
  const { post } = await connect();
  try {
    const body = fields(await post('/store/cart/quote', { lines, code, delivery_method: method }));
    useQuoting.setState({ offered: true });
    return body;
  } catch (error) {
    const absent = error instanceof ApiError && (error.status === 404 || error.status === 403);
    useQuoting.setState({ offered: !absent });
    if (absent) return undefined;
    throw error;
  }
}

function quotedSet(value: unknown): SetSaving {
  const set = fields(value);
  if (typeof set.id !== 'string') throw malformed();
  return { id: set.id, names: fields(set.name) as LocalText, percent: amount(set.percent), takenOff: amount(set.taken_off) };
}

/** `keys` are those of `lines`. */
function piecesInSets(lines: Fields[], keys: string[], sets: SetSaving[]): Record<string, SetPieces[]> {
  const inSets: Record<string, SetPieces[]> = {};
  for (const [at, line] of lines.entries()) {
    for (const piece of Array.isArray(line.pieces) ? line.pieces.map(fields) : []) {
      if (!present(piece.set)) continue;
      const set = sets.find(({ id }) => id === piece.set);
      if (!set) throw malformed();
      addSetPieces(inSets, keys[at]!, { quantity: amount(piece.quantity), price: amount(piece.set_price), percent: set.percent });
    }
  }
  return inSets;
}

/** An extra the answer passes over is one an older shop does not know. */
function extrasOfLine(asked: { key: string }[], line: Fields): LineExtras {
  const read = (value: unknown) => (Array.isArray(value) ? value.map(fields) : []);
  const had = read(line.extras).map((extra) => ({ key: String(extra.key), price: amount(extra.price), total: amount(extra.total) }));
  const refused = read(line.refused_extras).map((extra) => ({ key: String(extra.key), reason: String(extra.reason) }));
  const answered = new Set([...had, ...refused].map(({ key }) => key));
  return { had, refused: [...refused, ...asked.filter(({ key }) => !answered.has(key)).map(({ key }) => ({ key, reason: EXTRA_NOT_OFFERED }))] };
}

/** Finds out whether the shop quotes carts, for a page that has its price from elsewhere. */
export const probeQuote = (lines: OrderLine[]) => ask(lines).then(
  () => undefined,
  () => undefined,
);

/** `lines` are the ones that can be bought, in one currency, with the list prices the page shows. Undefined when the shop has no quote. */
export async function quoteCart(lines: (OrderLine & { price: number })[], currency: string, code?: string, method?: string): Promise<CartAnswer | undefined> {
  const body = await ask(lines.map(({ price: _, ...line }) => line), code, method);
  if (!body) return undefined;
  if (!Array.isArray(body.lines) || !Array.isArray(body.left_out) || typeof body.currency !== 'string') throw malformed();
  const quoted = body.lines.map(fields);
  const agrees =
    body.currency === currency &&
    body.left_out.length === 0 &&
    quoted.length === lines.length &&
    lines.every((line, at) => quoted[at]!.product_id === line.product_id && quoted[at]!.quantity === line.quantity && quoted[at]!.list_price === line.price);
  if (!agrees) return { kind: 'changed' };
  let refusal: CodeRefusal | undefined;
  let applied: { code: string; percent: number } | undefined;
  if (present(body.refusal)) {
    const { reason, least } = fields(body.refusal);
    if (typeof reason !== 'string') throw malformed();
    refusal = { reason, ...(present(least) && { least: amount(least) }) };
  } else if (code !== undefined) {
    const answered = fields(body.code);
    if (typeof answered.code !== 'string') throw malformed();
    applied = { code, percent: amount(answered.percent) };
  }
  const sets = Array.isArray(body.sets) ? body.sets.map(quotedSet) : [];
  const keys = lines.map((line) => keyOf(line.product_id, line.extras));
  const extras = Object.fromEntries(lines.flatMap((line, at) => (line.extras ? [[keys[at]!, extrasOfLine(line.extras, quoted[at]!)]] : [])));
  const extrasTotal = present(body.extras_total) ? amount(body.extras_total) : 0;
  const { vat } = vatOf(body.vat);
  const lowered = sets.length > 0 ? loweredByCode(quoted.flatMap((line, at) => (Array.isArray(line.pieces) ? line.pieces.map(fields) : []).map((piece) => ({ key: keys[at]!, quantity: amount(piece.quantity), before: amount(piece.set_price), price: amount(piece.unit_price) })))) : undefined;
  return {
    kind: 'price',
    ...(refusal && { refusal }),
    price: {
      currency,
      ...applied,
      listPrices: Object.fromEntries(lines.map((line) => [line.product_id, line.price])),
      ...(sets.length > 0 && { sets, inSets: piecesInSets(quoted, keys, sets) }),
      ...(lowered && { lowered }),
      ...(Object.keys(extras).length > 0 && { extras }),
      ...(extrasTotal > 0 && { extrasTotal }),
      listTotal: amount(body.list_total),
      takenOff: amount(body.taken_off),
      productsTotal: amount(body.products_total),
      ...(present(body.delivery) && { delivery: amount(body.delivery) }),
      total: amount(body.total),
      ...(vat !== undefined && { vat }),
    },
  };
}

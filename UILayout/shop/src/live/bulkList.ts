/** A pasted list of codes and quantities: what its lines say, what their codes fit, and what each line comes to with the cart. */
import { codeOf, fit, MAX_LINES, MAX_QUANTITY } from './cart';
import type { CartLine, Wanted } from './cart';
import { MAX_ASKED_CODES, MAX_CODE_BYTES, productsByCode } from './catalog';
import type { CodeMatch, CodeProduct } from './catalog';
import type { OrderLine } from './orders';

export const MAX_LIST_LINES = 500;

export interface ListLine {
  /** Its place in the text, from 0; blank lines count. */
  at: number;
  /** As typed, without the spaces around it. */
  code: string;
  /** Absent when there is none or it is wrong. */
  quantity?: number;
  /** What stands for the quantity; empty when nothing does. */
  typed: string;
}

export interface List {
  lines: ListLine[];
  /** The first line, left out as the headings of the columns. */
  heading?: string;
  /** How many lines after the first 500 are not read. */
  over: number;
}

const HEADING_WORDS = new Set(
  'sku code codes kod kody symbol indeks index id ref reference product products produkt produktu produkty towar towaru item name nazwa number numer nr no qty quantity ilość ilosc liczba sztuk sztuki szt pcs pieces amount'.split(' '),
);

const rowsOf = (text: string) => text.split(/\r\n?|\n/);

/** A separator and its cell; a sheet can write a cell in quotes, with its own quotes doubled. */
const CELL = /[\t;|](?:[^\S\t]*"((?:[^"]|"")*)"[^\S\t]*(?=[\t;|]|$)|([^\t;|]*))/g;

function split(row: string): [code: string, typed: string] {
  if (/[\t;|]/.test(row)) {
    const [code = '', ...rest] = [...`;${row}`.matchAll(CELL)].map(([, quoted, plain = '']) => (quoted?.replaceAll('""', '"') ?? plain).trim());
    while (rest.at(-1) === '') rest.pop();
    // Nobody knows which of several cells is the quantity: joined like this they never read as one.
    return [code, rest.join('; ')];
  }
  const [, code, typed] = /^(.*\S)\s+(\S+)$/.exec(row.trim()) ?? [];
  if (code === undefined || typed === undefined) return [row.trim(), ''];
  return typed.startsWith(',') ? [code, typed.slice(1)] : [code.replace(/\s*,$/, ''), typed];
}

export function quantityOf(typed: string): number | undefined {
  const quantity = /^\d+$/.test(typed) ? Number(typed) : 0;
  return Number.isSafeInteger(quantity) && quantity > 0 ? quantity : undefined;
}

function isHeading(row: string): boolean {
  const words = row
    .toLowerCase()
    .split(/[\s,;|.:_()/#"-]+/)
    .filter(Boolean);
  return words.length > 0 && words.every((word) => HEADING_WORDS.has(word));
}

export function readList(text: string): List {
  const rows = rowsOf(text).flatMap((row, at) => (/[^\s;|]/.test(row) ? [{ row, at }] : []));
  const heading = rows[0] && isHeading(rows[0].row) ? rows.shift()!.row.trim() : undefined;
  const lines = rows.slice(0, MAX_LIST_LINES).map(({ row, at }) => {
    const [code, typed] = split(row);
    return { at, code, quantity: quantityOf(typed), typed };
  });
  return { lines, heading, over: rows.length - lines.length };
}

/** What the codes fit, by `codeOf` the code. */
export type Matches = ReadonlyMap<string, CodeMatch>;

export type LookedUp =
  | { kind: 'found'; matches: Matches }
  /** An older shop, or a key without the call. */
  | { kind: 'unsupported' }
  /** `wanted` said no; what was read is dropped. */
  | { kind: 'stopped' };

/** Reads what the codes fit, 50 at a time, one part after another; `wanted` is asked before and after each. A part that fails throws while it is wanted. */
export async function lookUpCodes(codes: string[], wanted: () => boolean = () => true): Promise<LookedUp> {
  const matches = new Map<string, CodeMatch>();
  const keys = [...new Set(codes.map(codeOf))];
  const possible = (key: string) => key !== '' && new TextEncoder().encode(key).length <= MAX_CODE_BYTES;
  for (const key of keys) if (!possible(key)) matches.set(key, { products: [], more: false });
  const asked = keys.filter(possible);
  for (let from = 0; from < asked.length; from += MAX_ASKED_CODES) {
    if (!wanted()) return { kind: 'stopped' };
    const part = asked.slice(from, from + MAX_ASKED_CODES);
    let answers: CodeMatch[] | undefined;
    try {
      answers = await productsByCode(part);
    } catch (error) {
      if (!wanted()) return { kind: 'stopped' };
      throw error;
    }
    if (!answers) return wanted() ? { kind: 'unsupported' } : { kind: 'stopped' };
    part.forEach((key, n) => matches.set(key, answers[n]!));
  }
  return wanted() ? { kind: 'found', matches } : { kind: 'stopped' };
}

export type LineState =
  /** Its code was not looked up yet. */
  | { kind: 'asking' }
  /** `quantity` is that of the line and of those added to it. */
  | { kind: 'ready'; product: CodeProduct; quantity: number }
  | { kind: 'unknown' }
  | { kind: 'noQuantity' }
  | { kind: 'wrongQuantity'; typed: string }
  /** `left` more can be bought, beside the `held` ones in the cart. */
  | { kind: 'short'; product: CodeProduct; quantity: number; left: number; held: number }
  | { kind: 'soldOut'; product: CodeProduct }
  /** The same product as the line at `into`, which has its quantity and tells the state of both. */
  | { kind: 'merged'; product: CodeProduct; into: number }
  /** Several products have the code; `more` when not all are told. */
  | { kind: 'choice'; products: CodeProduct[]; more: boolean }
  /** Without a VAT rate it cannot be ordered for a company. */
  | { kind: 'noVat'; product: CodeProduct }
  /** Of another source or currency than the cart, or than an earlier ready line; `held` is the currency there. */
  | { kind: 'apart'; product: CodeProduct; by: 'source' | 'currency'; from: 'cart' | 'list'; held?: string }
  /** The cart takes `most` lines; `held` are in it without this list. */
  | { kind: 'noLine'; product: CodeProduct; most: number; held: number }
  /** A line of the cart takes `most` pieces: `left` more, beside the `held` ones. */
  | { kind: 'tooMany'; product: CodeProduct; quantity: number; most: number; left: number; held: number };

export interface CheckedLine extends ListLine {
  state: LineState;
}

/** The product chosen for a code that several have, by `codeOf` the code. */
export type Choices = Readonly<Record<string, string>>;

/** The product as a line of the cart. */
export const itemOf = (product: Omit<CodeProduct, 'code' | 'titles'>): Wanted['item'] => ({
  productId: product.productId,
  familyId: product.familyId,
  name: product.name,
  names: product.names,
  axes: product.axes,
  ...(product.axes.length === 0 && product.title !== product.name && { variant: product.title }),
  price: product.price,
  currency: product.currency,
  source: product.source,
});

const wantedOf = (product: CodeProduct, quantity: number): Wanted => ({ item: itemOf(product), quantity, available: product.available });

/** The state of each line in turn: only a ready one takes room in the cart from those after it. */
export function checkList(lines: ListLine[], matches: Matches, cart: CartLine[], choices: Choices = {}): CheckedLine[] {
  /** By product id: the line that stands for it and all its pieces. */
  const firsts = new Map<string, { at: number; quantity: number }>();
  const read = lines.map((line): { line: ListLine; product: CodeProduct } | CheckedLine => {
    const key = codeOf(line.code);
    const match = matches.get(key);
    if (!match) return { ...line, state: { kind: 'asking' } };
    const { products, more } = match;
    if (products.length === 0) return { ...line, state: { kind: 'unknown' } };
    if (line.quantity === undefined) return { ...line, state: line.typed === '' ? { kind: 'noQuantity' } : { kind: 'wrongQuantity', typed: line.typed } };
    const product = products.length === 1 && !more ? products[0]! : products.find(({ productId }) => productId === choices[key]);
    if (!product) return { ...line, state: { kind: 'choice', products, more } };
    const first = firsts.get(product.productId);
    if (first) {
      first.quantity += line.quantity;
      return { ...line, state: { kind: 'merged', product, into: first.at } };
    }
    firsts.set(product.productId, { at: line.at, quantity: line.quantity });
    return { line, product };
  });

  let filled = cart;
  const stateOf = (product: CodeProduct): LineState => {
    const { quantity } = firsts.get(product.productId)!;
    if (product.available <= 0) return { kind: 'soldOut', product };
    if (product.vatRateBp === undefined) return { kind: 'noVat', product };
    const wanted = wantedOf(product, quantity);
    const fitted = fit(filled, wanted);
    if ('lines' in fitted) {
      filled = fitted.lines;
      return { kind: 'ready', product, quantity };
    }
    const { unfit } = fitted;
    if (unfit.kind === 'stock') return { kind: 'short', product, quantity, left: unfit.left, held: unfit.held };
    if (unfit.kind === 'pieces') return { kind: 'tooMany', product, quantity, most: MAX_QUANTITY, left: unfit.left, held: unfit.held };
    if (unfit.kind === 'lines') return { kind: 'noLine', product, most: MAX_LINES, held: cart.length };
    const alone = fit(cart, wanted);
    const from = 'unfit' in alone && alone.unfit.kind === unfit.kind ? 'cart' : 'list';
    return { kind: 'apart', product, by: unfit.kind, from, ...(unfit.kind === 'currency' && { held: unfit.held }) };
  };
  return read.map((one) => ('state' in one ? one : { ...one.line, state: stateOf(one.product) }));
}

const readyOf = (checked: CheckedLine[]) => checked.flatMap(({ state }) => (state.kind === 'ready' ? [state] : []));

/** The ready lines, for `addMany`; `pictureOf` answers the picture of a product id when there is one. */
export const wantedLines = (checked: CheckedLine[], pictureOf: (productId: string) => string | undefined = () => undefined): Wanted[] =>
  readyOf(checked).map(({ product, quantity }) => {
    const image = pictureOf(product.productId);
    const { item, ...wanted } = wantedOf(product, quantity);
    return { ...wanted, item: { ...item, ...(image !== undefined && { image }) } };
  });

/** The ready lines, for `quoteForCompany`. */
export const quoteLines = (checked: CheckedLine[]): (OrderLine & { price: number })[] => readyOf(checked).map(({ product, quantity }) => ({ product_id: product.productId, quantity, price: product.price }));

/** The text without the lines of the products that went into the cart; empty when only the headings are left. */
export function withoutAdded(text: string, checked: CheckedLine[], added: string[]): string {
  const gone = new Set(checked.flatMap(({ at, state }) => ((state.kind === 'ready' || state.kind === 'merged') && added.includes(state.product.productId) ? [at] : [])));
  const left = rowsOf(text)
    .filter((_, at) => !gone.has(at))
    .join('\n');
  return readList(left).lines.length === 0 ? '' : left;
}

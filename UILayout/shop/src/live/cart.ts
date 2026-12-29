/**
 * The live shop's cart: kept in this browser, shared between its tabs, one currency and one source.
 * A line holds what is needed to draw it before the server answers; its price is what the customer
 * last saw, never what an order will cost. The promo code stays with it until an order with it is paid.
 */
import { create } from 'zustand';
import type { LiveExtra, LiveFamily, LiveLabelledAxis, LiveVariant, LocalText, ProductCheck } from './catalog';
import type { OrderLine } from './orders';

/** The server's limits of one order (`api/store`: MAX_CART_LINES, MAX_LINE_QUANTITY, MAX_LINE_EXTRAS). */
export const MAX_LINES = 50;
export const MAX_QUANTITY = 1000;
export const MAX_EXTRAS = 10;
/** Not the mock demo's key: both builds can be served from one origin. */
export const CART_KEY = 'kovan-live-cart';

/** An extra bought with every piece of a line. Its name and price are what the customer last saw. */
export interface CartExtra {
  key: string;
  /** What the customer wrote for it: it goes into no address and no log. */
  text?: string;
  names: LocalText;
  /** For one piece, in the line's currency. */
  price: number;
  /** The piece then comes back only when it is damaged, wrong or not as described. */
  noReturn?: boolean;
}

export interface CartLine {
  productId: string;
  familyId: string;
  name: string;
  names: LocalText;
  /** The chosen options. */
  axes: LiveLabelledAxis[];
  /** The product's title, where no axis tells it from its siblings. */
  variant?: string;
  image?: string;
  /** Minor units of `currency`. */
  price: number;
  currency: string;
  source: string;
  quantity: number;
  /** Absent when there are none. */
  extras?: CartExtra[];
}

/** What tells the lines of a cart apart: the product with its extras and their texts, whatever their order. That of a line without extras is the product's id. */
export const keyOf = (productId: string, extras: { key: string; text?: string }[] = []) =>
  extras.length === 0 ? productId : JSON.stringify([productId, ...extras.map(({ key, text = '' }) => JSON.stringify([key, text])).sort()]);
export const lineKey = (line: Pick<CartLine, 'productId' | 'extras'>) => keyOf(line.productId, line.extras);

/** A line as the store takes it. */
export const orderLineOf = ({ productId, quantity, extras }: CartLine): OrderLine => ({
  product_id: productId,
  quantity,
  ...(extras && { extras: extras.map(({ key, text }) => ({ key, ...(text !== undefined && { text }) })) }),
});

const object = (value: unknown): Record<string, unknown> => (typeof value === 'object' && value !== null ? (value as Record<string, unknown>) : {});
const filled = (value: unknown): value is string => typeof value === 'string' && value !== '';
const optional = (value: unknown) => value === undefined || typeof value === 'string';
const localText = (value: unknown) => typeof value === 'object' && value !== null && optional(object(value).pl) && optional(object(value).en);
const whole = (value: unknown): value is number => Number.isSafeInteger(value);

function areExtras(value: unknown): value is CartExtra[] {
  return (
    Array.isArray(value) &&
    value.length >= 1 &&
    value.length <= MAX_EXTRAS &&
    value.every((item: unknown) => {
      const e = object(item);
      return filled(e.key) && optional(e.text) && localText(e.names) && whole(e.price) && e.price >= 0 && (e.noReturn === undefined || typeof e.noReturn === 'boolean');
    }) &&
    new Set(value.map((item: CartExtra) => item.key)).size === value.length
  );
}

function isLine(value: unknown): value is CartLine {
  const l = object(value);
  return (
    filled(l.productId) &&
    filled(l.familyId) &&
    typeof l.name === 'string' &&
    localText(l.names) &&
    Array.isArray(l.axes) &&
    l.axes.every((item: unknown) => {
      const a = object(item);
      return filled(a.axis) && filled(a.value) && localText(a.axisLabel) && localText(a.valueLabel);
    }) &&
    optional(l.variant) &&
    optional(l.image) &&
    whole(l.price) &&
    typeof l.currency === 'string' &&
    /^[A-Z]{3}$/.test(l.currency) &&
    filled(l.source) &&
    whole(l.quantity) &&
    l.quantity >= 1 &&
    l.quantity <= MAX_QUANTITY &&
    (l.extras === undefined || areExtras(l.extras))
  );
}

/** Version 1 is a cart of lines without extras. */
const READ_VERSIONS: unknown[] = [1, 2];

/** A stored value that is broken or of another shape is an empty cart. */
export function parseCart(stored: string | null): CartLine[] {
  try {
    const { version, lines } = object(JSON.parse(stored ?? 'null'));
    if (!READ_VERSIONS.includes(version) || !Array.isArray(lines) || lines.length > MAX_LINES || !lines.every(isLine)) return [];
    return new Set(lines.map(lineKey)).size === lines.length ? lines : [];
  } catch {
    return [];
  }
}

/** A code as the store writes it: it compares without case, and only ASCII letters can be in one. */
export const codeOf = (typed: string) => typed.trim().replace(/[a-z]/g, (letter) => letter.toUpperCase());

/** The promo code stored with a cart; undefined when there is none. */
export function parseCode(stored: string | null): string | undefined {
  try {
    const { version, code } = object(JSON.parse(stored ?? 'null'));
    return READ_VERSIONS.includes(version) && typeof code === 'string' && codeOf(code) !== '' ? codeOf(code) : undefined;
  } catch {
    return undefined;
  }
}

interface Cart {
  lines: CartLine[];
  /** The promo code as given, whether or not it applies. */
  code?: string;
}

const parse = (stored: string | null): Cart => ({ lines: parseCart(stored), code: parseCode(stored) });

/** True once storage refused a write: memory is then newer than what it holds. */
let refused = false;

// Storage can be refused (private mode, a full quota); the cart then lives in memory.
function stored(): Cart {
  try {
    return parse(localStorage.getItem(CART_KEY));
  } catch {
    return { lines: [] };
  }
}

function keep({ lines, code }: Cart) {
  try {
    localStorage.setItem(CART_KEY, JSON.stringify({ version: 2, lines, code }));
    refused = false;
  } catch {
    refused = true;
  }
}

export const useCart = create<Cart>()(() => stored());

function save(lines: CartLine[], code = useCart.getState().code) {
  useCart.setState({ lines, code });
  keep({ lines, code });
}

/** Puts a promo code with the cart in place of the one it had. */
export function setCode(code: string) {
  save(useCart.getState().lines, code);
}

/** Takes `code` off the cart; another one given since stays. */
export function dropCode(code: string) {
  const cart = useCart.getState();
  if (cart.code !== code) return;
  useCart.setState({ code: undefined });
  keep({ lines: cart.lines });
}

// Another tab wrote the cart. A null key is a cleared storage.
window.addEventListener('storage', (event) => {
  if (event.key === CART_KEY || event.key === null) useCart.setState(parse(event.newValue));
});

// A page the browser kept in memory heard nothing while it was away: what it holds may be bought or changed.
window.addEventListener('pageshow', (event) => {
  if (event.persisted && !refused) useCart.setState({ code: undefined, ...stored() });
});

export const countOf = (lines: CartLine[]) => lines.reduce((sum, line) => sum + line.quantity, 0);

export function lineOf(family: LiveFamily, variant: LiveVariant): Omit<CartLine, 'quantity'> {
  return {
    productId: variant.id,
    familyId: family.id,
    name: family.name,
    names: family.names,
    axes: variant.axes,
    ...(variant.axes.length === 0 && family.variants.length > 1 && { variant: variant.title }),
    image: variant.media.find((item) => item.kind === 'image')?.path,
    price: variant.price,
    currency: variant.currency,
    source: family.source,
  };
}

/** An offered extra as a line keeps it; `text` is what the customer wrote for one that takes a text. */
export const extraOf = ({ key, names, price, textMax, noReturn }: LiveExtra, text = ''): CartExtra => ({
  key,
  names,
  price,
  ...(textMax !== undefined && { text: text.trim().normalize('NFC') }),
  ...(noReturn && { noReturn }),
});

/** The pieces of a product on all its lines. */
const heldOf = (lines: CartLine[], productId: string) => countOf(lines.filter((line) => line.productId === productId));

export type Added =
  /** `quantity` is what the cart holds of the product now; `capped` when not all that was asked went in. */
  | { kind: 'added'; quantity: number; capped: boolean }
  | { kind: 'full'; quantity: number }
  | { kind: 'lines' }
  | { kind: 'currency'; held: string }
  | { kind: 'source' };

/** What putting `quantity` more of a product, with the item's extras, into `lines` does; `lines` of the answer are the new ones, absent when nothing goes in. */
function place(lines: CartLine[], item: Omit<CartLine, 'quantity'>, quantity: number, available: number): { outcome: Added; lines?: CartLine[] } {
  const key = lineKey(item);
  const known = lines.find((line) => lineKey(line) === key);
  const others = lines.filter((line) => line !== known);
  if (others.some((line) => line.source !== item.source)) return { outcome: { kind: 'source' } };
  const held = others.find((line) => line.currency !== item.currency)?.currency;
  if (held) return { outcome: { kind: 'currency', held } };
  if (!known && lines.length >= MAX_LINES) return { outcome: { kind: 'lines' } };
  const before = known?.quantity ?? 0;
  const elsewhere = heldOf(others, item.productId);
  const next = Math.min(before + quantity, available - elsewhere, MAX_QUANTITY);
  if (next <= before) return { outcome: { kind: 'full', quantity: before + elsewhere } };
  // An item that does not say whether it has a picture keeps the line's.
  const line = { image: known?.image, ...item, quantity: next };
  return {
    outcome: { kind: 'added', quantity: next + elsewhere, capped: next < before + quantity },
    lines: known ? lines.map((l) => (l === known ? line : l)) : [...lines, line],
  };
}

/** Puts `quantity` more of a product in, up to what is in stock. A product that does not fit changes nothing. */
export function addToCart(item: Omit<CartLine, 'quantity'>, quantity: number, available: number): Added {
  const { outcome, lines } = place(useCart.getState().lines, item, quantity, available);
  if (lines) save(lines);
  return outcome;
}

export interface Refused {
  productId: string;
  outcome: Exclude<Added, { kind: 'added' }>;
}

/** Puts one more of every product in, or none: the answer names those that do not fit, and is empty when all went in. */
export function addEach(products: { item: Omit<CartLine, 'quantity'>; available: number }[]): Refused[] {
  let lines = useCart.getState().lines;
  const refused: Refused[] = [];
  for (const { item, available } of products) {
    const placed = place(lines, item, 1, available);
    if (placed.outcome.kind === 'added') lines = placed.lines!;
    else refused.push({ productId: item.productId, outcome: placed.outcome });
  }
  if (refused.length === 0) save(lines);
  return refused;
}

/** Why a quantity does not go in whole. `held` pieces are in already and `left` more would go in: what `stock`, or the most `pieces` of a line, still allows. */
export type Unfit = Extract<Added, { kind: 'lines' | 'currency' | 'source' }> | { kind: 'stock' | 'pieces'; left: number; held: number };

export interface Wanted {
  item: Omit<CartLine, 'quantity'>;
  quantity: number;
  available: number;
}

/** `lines` with all of `quantity` more of a product, or why it does not go in whole. */
export function fit(lines: CartLine[], { item, quantity, available }: Wanted): { lines: CartLine[] } | { unfit: Unfit } {
  const placed = place(lines, item, quantity, available);
  const { outcome } = placed;
  if (outcome.kind === 'added' && !outcome.capped) return { lines: placed.lines! };
  if (outcome.kind !== 'added' && outcome.kind !== 'full') return { unfit: outcome };
  const held = heldOf(lines, item.productId);
  const inStock = available - held;
  const onLine = MAX_QUANTITY - (lines.find((line) => lineKey(line) === lineKey(item))?.quantity ?? 0);
  return { unfit: { kind: inStock > onLine ? 'pieces' : 'stock', left: Math.max(0, Math.min(inStock, onLine)), held } };
}

/** Puts every product that goes in whole into the cart as it is now, and leaves the others out. Both answers are by product id. */
export function addMany(products: Wanted[]): { added: string[]; refused: { productId: string; unfit: Unfit }[] } {
  let lines = useCart.getState().lines;
  const added: string[] = [];
  const refused: { productId: string; unfit: Unfit }[] = [];
  for (const wanted of products) {
    const { productId } = wanted.item;
    const fitted = fit(lines, wanted);
    if ('unfit' in fitted) refused.push({ productId, unfit: fitted.unfit });
    else {
      lines = fitted.lines;
      added.push(productId);
    }
  }
  if (added.length > 0) save(lines);
  return { added, refused };
}

/** `key` is the line's `lineKey`, here and below. */
export function setQuantity(key: string, quantity: number) {
  const next = Math.max(1, Math.min(quantity, MAX_QUANTITY));
  save(useCart.getState().lines.map((line) => (lineKey(line) === key ? { ...line, quantity: next } : line)));
}

export function removeLine(key: string) {
  save(useCart.getState().lines.filter((line) => lineKey(line) !== key));
}

/** Takes one extra off a line, which joins the line it is then the same as. */
export function removeExtra(key: string, extra: string) {
  const { lines } = useCart.getState();
  const line = lines.find((one) => lineKey(one) === key);
  if (!line) return;
  const { extras = [], ...bare } = line;
  const left = extras.filter((one) => one.key !== extra);
  const next: CartLine = left.length > 0 ? { ...bare, extras: left } : bare;
  const twin = lines.find((one) => one !== line && lineKey(one) === lineKey(next));
  save(
    twin
      ? lines.flatMap((one) => (one === line ? [] : one === twin ? [{ ...twin, quantity: Math.min(twin.quantity + line.quantity, MAX_QUANTITY) }] : [one]))
      : lines.map((one) => (one === line ? next : one)),
  );
}

/** Takes what an order bought, and the code it was bought with, out of the cart: what was added since stays. */
export function takeFromCart(bought: OrderLine[], code?: string) {
  if (code !== undefined) dropCode(code);
  save(
    useCart.getState().lines.flatMap((line) => {
      const left = line.quantity - bought.reduce((sum, item) => (keyOf(item.product_id, item.extras) === lineKey(line) ? sum + item.quantity : sum), 0);
      return left > 0 ? [{ ...line, quantity: left }] : [];
    }),
  );
}

/**
 * How many pieces each line can have of what is in stock of its product, by its place in `lines`; undefined where the
 * stock is not known. Every line of a product keeps a piece while there is one.
 */
export function shareStock(lines: CartLine[], stockOf: (productId: string) => number | undefined): (number | undefined)[] {
  const left = new Map<string, number>();
  const first = lines.map(({ productId }) => {
    const stock = left.get(productId) ?? stockOf(productId);
    if (stock === undefined) return undefined;
    const got = stock > 0 ? 1 : 0;
    left.set(productId, stock - got);
    return got;
  });
  return lines.map(({ productId, quantity }, at) => {
    const got = first[at];
    if (!got) return got;
    const more = Math.min(quantity - 1, left.get(productId)!);
    left.set(productId, left.get(productId)! - more);
    return got + more;
  });
}

/**
 * Takes over the server's price and lowers a quantity above the stock. A line that cannot be bought
 * now is left as it is. A line now priced in another currency than the rest keeps its stored price,
 * so the cart stays in one currency. Answers the lowered quantities by line key.
 */
export function applyCheck(checks: ProductCheck[]): Record<string, number> {
  const answers = new Map(checks.map((check) => [check.productId, check]));
  const lowered: Record<string, number> = {};
  let changed = false;
  const current = useCart.getState().lines;
  const stayed = current.some((line) => {
    const check = answers.get(line.productId);
    return check?.onSale && check.available > 0 && check.currency === line.currency;
  });
  const shares = shareStock(current, (productId) => answers.get(productId)?.available);
  const lines = current.map((line, at) => {
    const check = answers.get(line.productId);
    const quantity = shares[at];
    if (!check || !check.onSale || !quantity) return line;
    if (quantity < line.quantity) lowered[lineKey(line)] = quantity;
    const priced = stayed && check.currency !== line.currency ? line : check;
    if (quantity === line.quantity && priced.price === line.price && priced.currency === line.currency) return line;
    changed = true;
    return { ...line, quantity, price: priced.price, currency: priced.currency };
  });
  if (changed) save(lines);
  return lowered;
}

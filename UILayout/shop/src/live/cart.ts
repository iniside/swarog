/**
 * The live shop's cart: kept in this browser, shared between its tabs, one currency and one source.
 * A line holds what is needed to draw it before the server answers; its price is what the customer
 * last saw, never what an order will cost. The promo code stays with it until an order with it is paid.
 */
import { create } from 'zustand';
import type { LiveFamily, LiveLabelledAxis, LiveVariant, LocalText, ProductCheck } from './catalog';

/** The server's limits of one order (`api/store`: MAX_CART_LINES, MAX_LINE_QUANTITY). */
export const MAX_LINES = 50;
export const MAX_QUANTITY = 1000;
/** Not the mock demo's key: both builds can be served from one origin. */
export const CART_KEY = 'kovan-live-cart';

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
}

const object = (value: unknown): Record<string, unknown> => (typeof value === 'object' && value !== null ? (value as Record<string, unknown>) : {});
const filled = (value: unknown): value is string => typeof value === 'string' && value !== '';
const optional = (value: unknown) => value === undefined || typeof value === 'string';
const localText = (value: unknown) => typeof value === 'object' && value !== null && optional(object(value).pl) && optional(object(value).en);
const whole = (value: unknown): value is number => Number.isSafeInteger(value);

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
    l.quantity <= MAX_QUANTITY
  );
}

/** A stored value that is broken or of another shape is an empty cart. */
export function parseCart(stored: string | null): CartLine[] {
  try {
    const { version, lines } = object(JSON.parse(stored ?? 'null'));
    if (version !== 1 || !Array.isArray(lines) || lines.length > MAX_LINES || !lines.every(isLine)) return [];
    return new Set(lines.map((line) => line.productId)).size === lines.length ? lines : [];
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
    return version === 1 && typeof code === 'string' && codeOf(code) !== '' ? codeOf(code) : undefined;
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
    localStorage.setItem(CART_KEY, JSON.stringify({ version: 1, lines, code }));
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

export type Added =
  /** `quantity` is what the line holds now; `capped` when not all that was asked went in. */
  | { kind: 'added'; quantity: number; capped: boolean }
  | { kind: 'full'; quantity: number }
  | { kind: 'lines' }
  | { kind: 'currency'; held: string }
  | { kind: 'source' };

/** What putting `quantity` more of a product into `lines` does; `lines` of the answer are the new ones, absent when nothing goes in. */
function place(lines: CartLine[], item: Omit<CartLine, 'quantity'>, quantity: number, available: number): { outcome: Added; lines?: CartLine[] } {
  const known = lines.find((line) => line.productId === item.productId);
  const others = lines.filter((line) => line !== known);
  if (others.some((line) => line.source !== item.source)) return { outcome: { kind: 'source' } };
  const held = others.find((line) => line.currency !== item.currency)?.currency;
  if (held) return { outcome: { kind: 'currency', held } };
  if (!known && lines.length >= MAX_LINES) return { outcome: { kind: 'lines' } };
  const before = known?.quantity ?? 0;
  const next = Math.min(before + quantity, available, MAX_QUANTITY);
  if (next <= before) return { outcome: { kind: 'full', quantity: before } };
  // An item that does not say whether it has a picture keeps the line's.
  const line = { image: known?.image, ...item, quantity: next };
  return {
    outcome: { kind: 'added', quantity: next, capped: next < before + quantity },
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
  const held = lines.find((line) => line.productId === item.productId)?.quantity ?? 0;
  return { unfit: { kind: available > MAX_QUANTITY ? 'pieces' : 'stock', left: Math.max(0, Math.min(available, MAX_QUANTITY) - held), held } };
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

export function setQuantity(productId: string, quantity: number) {
  const next = Math.max(1, Math.min(quantity, MAX_QUANTITY));
  save(useCart.getState().lines.map((line) => (line.productId === productId ? { ...line, quantity: next } : line)));
}

export function removeLine(productId: string) {
  save(useCart.getState().lines.filter((line) => line.productId !== productId));
}

/** Takes what an order bought, and the code it was bought with, out of the cart: what was added since stays. */
export function takeFromCart(bought: { product_id: string; quantity: number }[], code?: string) {
  if (code !== undefined) dropCode(code);
  save(
    useCart.getState().lines.flatMap((line) => {
      const left = line.quantity - bought.reduce((sum, item) => (item.product_id === line.productId ? sum + item.quantity : sum), 0);
      return left > 0 ? [{ ...line, quantity: left }] : [];
    }),
  );
}

/**
 * Takes over the server's price and lowers a quantity above the stock. A line that cannot be bought
 * now is left as it is. A line now priced in another currency than the rest keeps its stored price,
 * so the cart stays in one currency. Answers the lowered quantities by product id.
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
  const lines = current.map((line) => {
    const check = answers.get(line.productId);
    if (!check || !check.onSale || check.available <= 0) return line;
    const quantity = Math.min(line.quantity, check.available);
    if (quantity < line.quantity) lowered[line.productId] = quantity;
    const priced = stayed && check.currency !== line.currency ? line : check;
    if (quantity === line.quantity && priced.price === line.price && priced.currency === line.currency) return line;
    changed = true;
    return { ...line, quantity, price: priced.price, currency: priced.currency };
  });
  if (changed) save(lines);
  return lowered;
}

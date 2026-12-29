/**
 * The order being placed from this browser, kept in its storage before each send, so a lost answer, a
 * reload or another tab goes on with the same one: the key, whose it is, what was ordered and how far it
 * got. The texts of extras are in it, which can be personal, and go with it once the order is over.
 */
import { create } from 'zustand';
import { keyOf } from '../cart';
import type { LiveOrder, OrderLine } from '../orders';
import { isCartPrice } from '../quote';
import type { CartPrice } from '../quote';

export const ATTEMPT_KEY = 'kovan-live-order';
/** How long the store holds an order's stock from the last send (`modules/store`: CHECKOUT_TTL). */
const HOLD_MS = 35 * 60_000;

export interface Attempt {
  /** The idempotency key of the checkout. */
  key: string;
  userId: string;
  /** Exactly as sent: the store compares them in order. */
  lines: OrderLine[];
  method: string | null;
  /** The promo code it was sent with, and what the customer was shown with it. */
  code?: string;
  price?: CartPrice;
  /** The company it was sent for, whose price is not kept here. */
  companyId?: string;
  /** The request for approval whose contents these are; the cart then holds none of it. */
  requestId?: string;
  /** It was sent with that request's approval. */
  approved?: boolean;
  /** When something was last sent for it. */
  at: number;
  /** Absent while the answer to the checkout is not known. */
  orderId?: string;
  /** The order holds the address and the email. */
  addressed?: boolean;
  /** The payment provider last asked. */
  provider?: string;
  /** The method the open page there takes, as the store last answered; absent without a choice or where this browser cannot tell. */
  payMethod?: string;
  /** The method asked for with no answer since, null for a call without one; absent once answered. */
  askedMethod?: string | null;
  /** Its payment page was opened: until the order ends no other provider takes it. */
  opened?: boolean;
}

const object = (value: unknown): value is Record<string, unknown> => typeof value === 'object' && value !== null;
const optional = (value: unknown, type: 'string' | 'boolean') => value === undefined || typeof value === type;

const areExtras = (value: unknown) => value === undefined || (Array.isArray(value) && value.every((extra: unknown) => object(extra) && typeof extra.key === 'string' && optional(extra.text, 'string')));

/** A stored value that is broken or of another shape is no attempt. */
function parse(stored: string | null): Attempt | undefined {
  try {
    const a = JSON.parse(stored ?? 'null') as unknown;
    const whole =
      object(a) &&
      typeof a.key === 'string' &&
      a.key !== '' &&
      typeof a.userId === 'string' &&
      Array.isArray(a.lines) &&
      a.lines.every((line: unknown) => object(line) && typeof line.product_id === 'string' && typeof line.quantity === 'number' && areExtras(line.extras)) &&
      (a.method === null || typeof a.method === 'string') &&
      optional(a.code, 'string') &&
      optional(a.companyId, 'string') &&
      optional(a.requestId, 'string') &&
      optional(a.approved, 'boolean') &&
      (a.price === undefined || isCartPrice(a.price)) &&
      typeof a.at === 'number' &&
      optional(a.orderId, 'string') &&
      optional(a.addressed, 'boolean') &&
      optional(a.provider, 'string') &&
      optional(a.payMethod, 'string') &&
      (a.askedMethod === null || optional(a.askedMethod, 'string')) &&
      optional(a.opened, 'boolean');
    return whole ? (a as unknown as Attempt) : undefined;
  } catch {
    return undefined;
  }
}

/** True once storage refused a write: the attempt then lives in memory. */
let refused = false;

/** What the browser holds now, also when another tab wrote it a moment ago. */
export function readAttempt(): Attempt | undefined {
  if (!refused) {
    try {
      return parse(localStorage.getItem(ATTEMPT_KEY));
    } catch {
      refused = true;
    }
  }
  return useAttempt.getState().attempt;
}

export const useAttempt = create<{ attempt?: Attempt }>()(() => ({}));
useAttempt.setState({ attempt: readAttempt() });

export function writeAttempt(attempt: Attempt): Attempt {
  useAttempt.setState({ attempt });
  try {
    localStorage.setItem(ATTEMPT_KEY, JSON.stringify(attempt));
    refused = false;
  } catch {
    refused = true;
  }
  return attempt;
}

export function forgetAttempt() {
  useAttempt.setState({ attempt: undefined });
  try {
    localStorage.removeItem(ATTEMPT_KEY);
  } catch {
    // Kept in memory only.
  }
}

window.addEventListener('storage', (event) => {
  if (event.key === ATTEMPT_KEY || event.key === null) useAttempt.setState({ attempt: parse(event.newValue) });
});

// The same for a page the browser kept in memory, which heard nothing while it was away.
window.addEventListener('pageshow', (event) => {
  if (event.persisted) useAttempt.setState({ attempt: readAttempt() });
});

/** What an order is for. */
export interface Ordered {
  lines: OrderLine[];
  method: string | null | undefined;
  code: string | undefined;
  companyId: string | undefined;
  requestId: string | undefined;
  /** Absent where either way is meant. */
  approved?: boolean;
}

/** In any order. */
export const sameLines = (attempt: Attempt, lines: OrderLine[]) =>
  attempt.lines.length === lines.length && lines.every((line) => attempt.lines.some((a) => keyOf(a.product_id, a.extras) === keyOf(line.product_id, line.extras) && a.quantity === line.quantity));

/** The attempt is for exactly this. */
export const sameOrder = (attempt: Attempt, { lines, method, code, companyId, requestId, approved = attempt.approved }: Ordered) =>
  attempt.method === method && attempt.code === code && attempt.companyId === companyId && attempt.requestId === requestId && (attempt.approved ?? false) === (approved ?? false) && sameLines(attempt, lines);

/** Its order, made or not known to be, may still hold stock: what it became is not looked at. */
export const mayHold = (attempt: Attempt) => Date.now() - attempt.at < HOLD_MS;

/** An earlier order the page neither goes on with nor can cancel, and that may still hold stock. */
export const strayAttempt = (attempt: Attempt | undefined, userId: string, ordered: Ordered) =>
  attempt !== undefined && mayHold(attempt) && (attempt.userId !== userId || (!attempt.orderId && !sameOrder(attempt, ordered)));

/** What the lines with extras are of, and how many pieces. */
function piecesWithExtras(lines: { productId?: string; quantity: number; extras?: { key: string; text?: string }[] }[]) {
  const pieces = new Map<string, number>();
  for (const { productId = '', quantity, extras } of lines) {
    if (!extras?.length) continue;
    const key = keyOf(productId, extras);
    pieces.set(key, (pieces.get(key) ?? 0) + quantity);
  }
  return pieces;
}

/** The order has the extras and texts that were asked for, on as many pieces; a set or a code may have parted a line. */
export function hasExtrasOf({ lines }: Attempt, order: LiveOrder): boolean {
  const asked = piecesWithExtras(lines.map((line) => ({ ...line, productId: line.product_id })));
  const made = piecesWithExtras(order.lines);
  return asked.size === made.size && [...asked].every(([key, count]) => made.get(key) === count);
}

/** An older store passes over extras and makes the order without them, which is not to be paid. Once it was sent on, it was checked. */
export const extrasIgnored = (attempt: Attempt, order: LiveOrder) => !attempt.addressed && !hasExtrasOf(attempt, order);

/** An older store or gateway passes over the company and makes a private order, which is not to be paid as the company's. Once it was sent on, it was checked. */
export const companyIgnored = (attempt: Attempt, order: LiveOrder) => attempt.companyId !== undefined && !attempt.addressed && order.company?.id !== attempt.companyId;

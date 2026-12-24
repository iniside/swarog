/**
 * The order being placed from this browser, kept in its storage before each send, so a lost answer, a
 * reload or another tab goes on with the same one. It holds no personal data: the key, whose it is,
 * what was ordered and how far it got.
 */
import { create } from 'zustand';
import type { OrderLine } from '../orders';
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
      a.lines.every((line: unknown) => object(line) && typeof line.product_id === 'string' && typeof line.quantity === 'number') &&
      (a.method === null || typeof a.method === 'string') &&
      optional(a.code, 'string') &&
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

/** The attempt is for exactly these lines, in any order, this method and this promo code. */
export const sameOrder = (attempt: Attempt, lines: OrderLine[], method: string | null | undefined, code: string | undefined) =>
  attempt.method === method && attempt.code === code && attempt.lines.length === lines.length && lines.every((line) => attempt.lines.some((a) => a.product_id === line.product_id && a.quantity === line.quantity));

/** Its order, made or not known to be, may still hold stock: what it became is not looked at. */
export const mayHold = (attempt: Attempt) => Date.now() - attempt.at < HOLD_MS;

/** An earlier order the page neither goes on with nor can cancel, and that may still hold stock. */
export const strayAttempt = (attempt: Attempt | undefined, userId: string, lines: OrderLine[], method: string | null | undefined, code: string | undefined) =>
  attempt !== undefined && mayHold(attempt) && (attempt.userId !== userId || (!attempt.orderId && !sameOrder(attempt, lines, method, code)));

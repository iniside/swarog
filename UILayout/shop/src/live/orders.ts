/** The customer's orders and how they are paid (`api/store`: `Order`, `CheckoutSession`, `PaymentOption`). */
import { ApiError } from '../api/error';
import type { Address } from './account/addresses';
import { Refused, send } from './account/api';
import type { LocalText } from './catalog';
import { connect } from './client';

const STATES = ['pending', 'paid', 'fulfilled', 'refunded', 'chargeback', 'cancelled'] as const;
export type OrderState = (typeof STATES)[number];

export interface LiveOrder {
  id: string;
  /** What people call it; an order made before the numbers has none. */
  number?: string;
  state: OrderState;
  currency: string;
  /** The amount due, in minor units of `currency`. */
  total: number;
  /** It can still be paid. A pending order past its time cannot. */
  payable: boolean;
  /** As the server wrote it; set while the order can still be paid. */
  payableUntil?: string;
  /** How long it could still be paid when the server answered, counted on the server's clock. */
  timeLeft?: number;
  lines: { title: string; quantity: number; unitPrice: number }[];
  /** The sum of the lines. */
  linesTotal: number;
  delivery?: { key: string; names: LocalText; price: number };
  createdAt?: number;
  /** A refund was asked for and is not made yet. */
  refunding: boolean;
  /** Why the shop has to look at it (`api/store`: AttentionReason). */
  attention: string[];
}

export interface OrderLine {
  product_id: string;
  quantity: number;
}

const fields = (value: unknown) => (typeof value === 'object' && value !== null ? value : {}) as Record<string, unknown>;

const list = (value: unknown) => (Array.isArray(value) ? value.map(fields) : []);
const amount = (value: unknown) => (Number.isSafeInteger(value) ? (value as number) : undefined);

/** An answer that is no order leaves open what happened, as no answer does. `now` is the server's time of the answer. */
function toOrder(value: unknown, now = Date.now()): LiveOrder {
  const body = fields(value);
  const { id, number, state, currency, total, payable_until: until } = body;
  const known = STATES.find((name) => name === state);
  if (typeof id !== 'string' || id === '' || !known || typeof currency !== 'string' || !Number.isSafeInteger(total)) throw new Refused(0);
  const lines = list(body.lines).map((line) => ({ title: String(line.title ?? line.product_id ?? ''), quantity: amount(line.quantity) ?? 0, unitPrice: amount(line.unit_price) ?? 0 }));
  const delivery = fields(body.delivery);
  const made = Date.parse(String(body.created_at ?? ''));
  const payable = known === 'pending' && typeof until === 'string';
  const left = payable ? Date.parse(until) - now : NaN;
  return {
    id,
    ...(typeof number === 'string' && { number }),
    state: known,
    currency,
    total: total as number,
    payable,
    ...(payable && { payableUntil: until }),
    ...(Number.isFinite(left) && { timeLeft: left }),
    lines,
    linesTotal: amount(body.lines_total) ?? lines.reduce((sum, line) => sum + line.quantity * line.unitPrice, 0),
    ...(typeof delivery.key === 'string' && { delivery: { key: delivery.key, names: fields(delivery.names) as LocalText, price: amount(delivery.price) ?? 0 } }),
    ...(Number.isFinite(made) && { createdAt: made }),
    refunding: typeof body.refund_requested_at === 'string' && typeof body.refunded_at !== 'string' && known !== 'refunded' && known !== 'chargeback',
    attention: list(body.attention).map((item) => String(item.reason)),
  };
}

const path = (id: string) => `/store/orders/${encodeURIComponent(id)}`;

/** The same `key` with the same lines and method answers the same order, whatever `shownTotal` says. */
export const startCheckout = async (request: { key: string; lines: OrderLine[]; method: string | null }, shownTotal: number, as: string) =>
  toOrder(await send('POST', '/store/checkout', { lines: request.lines, idempotency_key: request.key, delivery_method: request.method, shown_total: shownTotal }, as));

/** Undefined: the user has no such order. */
export async function getOrder(id: string, as?: string): Promise<LiveOrder | undefined> {
  let now: number | undefined;
  try {
    const body = await send('GET', path(id), undefined, as, (response) => {
      now = Date.parse(response.headers.get('date') ?? '') || undefined;
    });
    return toOrder(body, now);
  } catch (error) {
    if (error instanceof Refused && error.status === 404) return undefined;
    throw error;
  }
}

const ORDERS_PER_PAGE = 10;

/** The user's orders, one page, newest first; an empty `next` says there is no other. */
export async function listOrders(cursor: string, as: string): Promise<{ orders: LiveOrder[]; next: string }> {
  const { items, next_cursor: next } = fields(await send('POST', '/store/orders/list', { cursor, limit: ORDERS_PER_PAGE }, as));
  if (!Array.isArray(items) || typeof next !== 'string') throw new Refused(0);
  return { orders: items.map((item) => toOrder(item)), next };
}

export const cancelOrder = (id: string, as: string) => send('POST', `${path(id)}/cancel`, {}, as);

export const setOrderAddress = (id: string, address: Address, email: string, as: string) => send('PUT', `/shipping/orders/${encodeURIComponent(id)}/address`, { address, email }, as);

/**
 * The address to go to for `to`: a path on our own origin (the fake provider's page) or an absolute
 * http(s) URL. Resolved as the browser would, so what reads like a path and leads elsewhere is refused.
 */
function payPage(to: unknown): string | undefined {
  if (typeof to !== 'string') return undefined;
  const absolute = /^https?:\/\//i.test(to);
  if (!absolute && !to.startsWith('/')) return undefined;
  try {
    const url = new URL(to, window.location.origin);
    return absolute || url.origin === window.location.origin ? url.href : undefined;
  } catch {
    return undefined;
  }
}

/** Answers where the customer pays. */
export async function beginPayment(id: string, provider: string, returnUrl: string, as: string): Promise<string> {
  const { redirect_url: to } = fields(await send('POST', `${path(id)}/pay`, { provider, return_url: returnUrl }, as));
  const page = payPage(to);
  if (!page) throw new Refused(0);
  return page;
}

/** The names `beginPayment` takes now; empty when nothing can be paid. */
export async function listPaymentProviders(): Promise<string[]> {
  const { get } = await connect();
  const body = await get('/store/payment-providers');
  const names = Array.isArray(body) ? body.map((item) => fields(item).provider) : [undefined];
  if (!names.every((name) => typeof name === 'string' && name !== '')) throw new ApiError('Unavailable', 'The shop answered with something that is not a list of payment providers.');
  return names as string[];
}

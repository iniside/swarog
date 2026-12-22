/** The customer's orders and how they are paid (`api/store`: `Order`, `CheckoutSession`, `PaymentOption`). */
import { ApiError } from '../api/error';
import type { Address } from './account/addresses';
import { Refused, send } from './account/api';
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
}

export interface OrderLine {
  product_id: string;
  quantity: number;
}

const fields = (value: unknown) => (typeof value === 'object' && value !== null ? value : {}) as Record<string, unknown>;

/** An answer that is no order leaves open what happened, as no answer does. */
function toOrder(value: unknown): LiveOrder {
  const { id, number, state, currency, total, payable_until: until } = fields(value);
  const known = STATES.find((name) => name === state);
  if (typeof id !== 'string' || id === '' || !known || typeof currency !== 'string' || !Number.isSafeInteger(total)) throw new Refused(0);
  return { id, ...(typeof number === 'string' && { number }), state: known, currency, total: total as number, payable: known === 'pending' && typeof until === 'string' };
}

const path = (id: string) => `/store/orders/${encodeURIComponent(id)}`;

/** The same `key` with the same lines and method answers the same order, whatever `shownTotal` says. */
export const startCheckout = async (request: { key: string; lines: OrderLine[]; method: string | null }, shownTotal: number, as: string) =>
  toOrder(await send('POST', '/store/checkout', { lines: request.lines, idempotency_key: request.key, delivery_method: request.method, shown_total: shownTotal }, as));

/** Undefined: the user has no such order. */
export async function getOrder(id: string, as?: string): Promise<LiveOrder | undefined> {
  try {
    return toOrder(await send('GET', path(id), undefined, as));
  } catch (error) {
    if (error instanceof Refused && error.status === 404) return undefined;
    throw error;
  }
}

export const cancelOrder = (id: string, as: string) => send('POST', `${path(id)}/cancel`, {}, as);

export const setOrderAddress = (id: string, address: Address, email: string, as: string) => send('PUT', `/shipping/orders/${encodeURIComponent(id)}/address`, { address, email }, as);

/** Answers where the customer pays. */
export async function beginPayment(id: string, provider: string, returnUrl: string, as: string): Promise<string> {
  const { redirect_url: to } = fields(await send('POST', `${path(id)}/pay`, { provider, return_url: returnUrl }, as));
  if (typeof to !== 'string' || !/^https?:\/\//i.test(to)) throw new Refused(0);
  return to;
}

/** The names `beginPayment` takes now; empty when nothing can be paid. */
export async function listPaymentProviders(): Promise<string[]> {
  const { get } = await connect();
  const body = await get('/store/payment-providers');
  const names = Array.isArray(body) ? body.map((item) => fields(item).provider) : [undefined];
  if (!names.every((name) => typeof name === 'string' && name !== '')) throw new ApiError('Unavailable', 'The shop answered with something that is not a list of payment providers.');
  return names as string[];
}

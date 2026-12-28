/** The orders of a company as its managers and accountants see them (`api/store`: `CompanyOrder`): not where they go nor how they were paid. */
import { Refused, send } from './account/api';
import { amount, orderLines, orderPage, orderState, time } from './orders';
import type { LiveOrder, OrderState } from './orders';
import { fields, refusalWord, vatOf } from './quote';

export interface CompanyOrder {
  id: string;
  number?: string;
  /** Who made it; they may have left the company since. */
  userId: string;
  state: OrderState;
  createdAt?: number;
  currency: string;
  lines: LiveOrder['lines'];
  productsTotal: number;
  /** Absent for an order without a delivery method. */
  delivery?: number;
  deliveryNet?: number;
  total: number;
  net?: number;
  vat?: number;
  /** What was given back so far. */
  refunded?: number;
}

function toCompanyOrder(value: unknown): CompanyOrder {
  const body = fields(value);
  const state = orderState(body.state);
  const total = amount(body.total);
  const productsTotal = amount(body.products_total);
  if (typeof body.id !== 'string' || body.id === '' || typeof body.user_id !== 'string' || !state || typeof body.currency !== 'string' || total === undefined || productsTotal === undefined) throw new Refused(0);
  return {
    id: body.id,
    ...(typeof body.number === 'string' && { number: body.number }),
    userId: body.user_id,
    state,
    createdAt: time(body.created_at),
    currency: body.currency,
    lines: orderLines(body.lines),
    productsTotal,
    delivery: amount(body.delivery),
    deliveryNet: amount(body.delivery_net),
    total,
    ...vatOf(body.vat),
    refunded: amount(body.refunded),
  };
}

const orders = (companyId: string) => `/store/companies/${encodeURIComponent(companyId)}/orders`;

export const listCompanyOrders = (companyId: string, cursor: string, as: string) => orderPage(`${orders(companyId)}/list`, cursor, as, toCompanyOrder);

export const getCompanyOrder = async (companyId: string, id: string, as: string) => toCompanyOrder(await send('GET', `${orders(companyId)}/${encodeURIComponent(id)}`, undefined, as));

/** `shut`: the caller may not see them now. `absent`: there is no such order, or this server or its key does not have the call. */
export type OrdersProblem = 'shut' | 'absent' | 'failed';

export function ordersProblem(error: unknown): OrdersProblem {
  if (!(error instanceof Refused)) return 'failed';
  if (refusalWord(error.reason) === 'company_orders_not_allowed') return 'shut';
  return error.status === 404 || error.status === 403 ? 'absent' : 'failed';
}

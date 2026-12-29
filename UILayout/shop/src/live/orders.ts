/** The customer's orders and how they are paid (`api/store`: `Order`, `CheckoutSession`, `PaymentOption`), and what is chosen on a problem (`api/shipping`: `ProblemChoice`). */
import type { Lang } from '../api/contract/catalog';
import { ApiError } from '../api/error';
import type { CartExtra } from './cart';
import type { Locker } from './lockers';
import type { Address } from './account/addresses';
import { Refused, send } from './account/api';
import type { Ask } from './account/api';
import type { LocalText } from './catalog';
import { connect } from './client';
import { readPresent } from './presents';
import type { Present } from './presents';
import { present, vatOf } from './quote';
import type { SetSaving } from './quote';
import type { Page } from './useOrderPages';

const STATES = ['pending', 'paid', 'fulfilled', 'refunded', 'chargeback', 'cancelled'] as const;
export type OrderState = (typeof STATES)[number];

const STOCK_CHOICES = ['wait', 'refund'] as const;
export type StockChoice = (typeof STOCK_CHOICES)[number];
export type ProblemChoice = StockChoice | 'return_mismatched';

const CARD_STATES = ['adding', 'on', 'removing'] as const;

const MISMATCH_STATES = ['held', 'asked', 'returned'] as const;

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
  /** An order of a subscription whose saved card is being charged: the customer neither pays it nor is late. */
  charging?: boolean;
  /** A delivery of a subscription; `percent` is what each piece is cheaper by. */
  subscription?: { percent: number };
  /** As the server wrote it; set while the order can still be paid. */
  payableUntil?: string;
  /** How long it could still be paid when the server answered, counted on the server's clock. */
  timeLeft?: number;
  /**
   * `index` is the store's name for the line, which a return asks by; absent from an older server.
   * `unitPrice` is what a piece is paid with; `listPrice`, its price without the order's code. `set` is the
   * product set of the pieces and `priceBeforeSet` their price before it. `net` of a piece and `netTotal` of the
   * line are there for a company's order. `extras` are sold with every piece, beside `unitPrice`; absent when there are none.
   */
  lines: { index?: number; productId?: string; title: string; quantity: number; unitPrice: number; extras?: CartExtra[]; listPrice?: number; set?: string; priceBeforeSet?: number; net?: number; netTotal?: number }[];
  /** The product sets it was made with; absent while there is none. */
  sets?: SetSaving[];
  /** The promo code and what it took off `linesTotal`; present only when every line has its `listPrice`. */
  code?: { code: string; percent: number; takenOff: number };
  /**
   * The gift card on it: `amount` is what it pays of `total`, `left` what is paid another way. The order can be paid only
   * while it is `on`. `refunded` is what of `refundedInParts` went back to it; absent from an older store.
   */
  card?: { id: string; number?: string; state: (typeof CARD_STATES)[number] | 'unknown'; amount?: number; left: number; refunded?: number };
  /** What was given back by refunds of a part of the order; absent while there is none. */
  refundedInParts?: number;
  /** The VAT in `total` as the order was made; absent when the store does not tell it. */
  vat?: number;
  /** `total` without that VAT. */
  net?: number;
  /** The company it was made for, as it was then; absent for a private order. */
  company?: { id: string; name: string; taxNumber: string; address: Pick<Address, 'line1' | 'line2' | 'postal_code' | 'city' | 'country'> };
  /** The request for approval it was made with. */
  approvalId?: string;
  /** The sum of the lines, without their extras. */
  linesTotal: number;
  /** What the extras of all lines cost, 0 when they were free; absent when there are none. */
  extrasTotal?: number;
  /** `kind` is absent for a courier, as on a `DeliveryMethod`. */
  delivery?: {
    key: string;
    names: LocalText;
    price: number;
    net?: number;
    kind?: string;
    /** Counted from the payment, as they were when it was ordered; absent for an older order. */
    estimatedDays?: number;
  };
  createdAt?: number;
  /** When each of these happened, as the store keeps it; absent while it did not. */
  paidAt?: number;
  /** The provider whose payment paid the order. */
  paidProvider?: string;
  /** The method it was paid with, where the provider told it and this page knows the word. */
  paidMethod?: PayMethod;
  cancelledAt?: number;
  refundRequestedAt?: number;
  refundedAt?: number;
  chargedBackAt?: number;
  /** A refund was asked for and is not made yet. */
  refunding: boolean;
  /** Why the shop has to look at it (`api/store`: AttentionReason). */
  attention: string[];
  /** What the customer chose while the paid order lacked stock; it stays after the refund. */
  stockChoice?: StockChoice;
  /** The stock choices to offer; empty also from an older server. It does not know of a sent parcel. */
  openStockChoices: StockChoice[];
  /** The payments that came for the order and did not pay it; `unknown` is a state this page does not know. */
  mismatched: { amount: number; currency: string; state: (typeof MISMATCH_STATES)[number] | 'unknown' }[];
}

export interface OrderLine {
  product_id: string;
  quantity: number;
  /** Absent when there are none; `text` is what the customer wrote. */
  extras?: { key: string; text?: string }[];
}

/** The payment methods this page has a name for; a newer store may know more (`api/store`: `PAYMENT_METHOD_*`). */
const PAY_METHODS = ['card', 'blik'] as const;
export type PayMethod = (typeof PAY_METHODS)[number];
export const payMethod = (word: unknown) => PAY_METHODS.find((name) => name === word);

/** A method on offer with the orders it takes: an absent bound is none (`api/store`: `PaymentMethod`). */
export interface PayTerms {
  method: PayMethod;
  currency?: string;
  minTotal?: number;
  maxTotal?: number;
}

export interface PaymentOption {
  provider: string;
  /** Empty when there is no choice there. */
  methods: PayTerms[];
}

const fields = (value: unknown) => (typeof value === 'object' && value !== null ? value : {}) as Record<string, unknown>;

const list = (value: unknown) => (Array.isArray(value) ? value.map(fields) : []);
export const amount = (value: unknown) => (Number.isSafeInteger(value) ? (value as number) : undefined);
export const time = (value: unknown) => {
  const at = typeof value === 'string' ? Date.parse(value) : NaN;
  return Number.isFinite(at) ? at : undefined;
};

export const orderState = (word: unknown) => STATES.find((name) => name === word);

/** One that cannot be read is left out, so the order differs from what was asked. */
function soldExtras(value: unknown): { extras?: CartExtra[] } {
  const extras = list(value).flatMap(({ key, names, unit_price, text, no_return }) => {
    const price = amount(unit_price);
    return typeof key === 'string' && price !== undefined ? [{ key, names: fields(names) as LocalText, price, ...(typeof text === 'string' && { text }), ...(no_return === true && { noReturn: true }) }] : [];
  });
  return extras.length > 0 ? { extras } : {};
}

export const orderLines = (value: unknown): LiveOrder['lines'] =>
  list(value).map((line) => ({ index: amount(line.index), ...(typeof line.product_id === 'string' && line.product_id !== '' && { productId: line.product_id }), title: String(line.title ?? line.product_id ?? ''), quantity: amount(line.quantity) ?? 0, unitPrice: amount(line.unit_price) ?? 0, listPrice: amount(line.list_price), ...(typeof line.set === 'string' && { set: line.set, priceBeforeSet: amount(line.price_before_set) }), net: amount(line.net_price), netTotal: amount(line.net_total), ...soldExtras(line.extras) }));

/** A card that cannot be read hides what is left to pay, so the order is not read either. */
function toOrderCard(value: unknown): LiveOrder['card'] {
  if (!present(value)) return undefined;
  const { card_id: id, number, state, amount: pays, left_to_pay: rest, refunded_in_parts: refunded } = fields(value);
  const left = amount(rest);
  if (typeof id !== 'string' || left === undefined) throw new Refused(0);
  return { id, ...(typeof number === 'string' && { number }), state: CARD_STATES.find((name) => name === state) ?? 'unknown', amount: amount(pays), left, refunded: amount(refunded) };
}

/** An answer that is no order leaves open what happened, as no answer does. `now` is the server's time of the answer. */
function toOrder(value: unknown, now = Date.now()): LiveOrder {
  const body = fields(value);
  const { id, number, state, currency, total, payable_until: until } = body;
  const known = orderState(state);
  if (typeof id !== 'string' || id === '' || !known || typeof currency !== 'string' || !Number.isSafeInteger(total)) throw new Refused(0);
  const lines = orderLines(body.lines);
  const sets = list(body.sets).flatMap((set) => {
    const percent = amount(set.percent);
    const takenOff = amount(set.taken_off);
    return typeof set.id === 'string' && percent !== undefined && takenOff !== undefined ? [{ id: set.id, names: fields(set.name) as LocalText, percent, takenOff }] : [];
  });
  const coded = fields(body.code);
  const percent = amount(coded.percent);
  const takenOff = amount(coded.taken_off);
  const delivery = fields(body.delivery);
  const { vat, net } = vatOf(body.vat);
  const company = fields(body.company);
  const seat = fields(company.address);
  const text = (part: unknown) => (typeof part === 'string' ? part : '');
  const made = time(body.created_at);
  const payable = known === 'pending' && typeof until === 'string';
  const left = payable ? Date.parse(until) - now : NaN;
  return {
    id,
    ...(typeof number === 'string' && { number }),
    state: known,
    currency,
    total: total as number,
    payable,
    // An older server does not tell a charge from an order whose time to be paid is over.
    ...(known === 'pending' && !payable && present(body.recurring) && fields(body.recurring).charging !== false && { charging: true }),
    ...(present(body.recurring) && { subscription: { percent: amount(fields(body.recurring).percent) ?? 0 } }),
    ...(payable && { payableUntil: until }),
    ...(Number.isFinite(left) && { timeLeft: left }),
    lines,
    ...(sets.length > 0 && { sets }),
    ...(typeof coded.code === 'string' && percent !== undefined && takenOff !== undefined && lines.every((line) => line.listPrice !== undefined) && { code: { code: coded.code, percent, takenOff } }),
    ...(present(body.card) && { card: toOrderCard(body.card) }),
    ...((amount(body.refunded_in_parts) ?? 0) > 0 && { refundedInParts: body.refunded_in_parts as number }),
    ...(vat !== undefined && { vat, net }),
    ...(typeof company.id === 'string' && {
      company: { id: company.id, name: text(company.name), taxNumber: text(company.tax_number), address: { line1: text(seat.line1), line2: text(seat.line2), postal_code: text(seat.postal_code), city: text(seat.city), country: text(seat.country) } },
    }),
    ...(typeof body.approval_id === 'string' && { approvalId: body.approval_id }),
    linesTotal: amount(body.lines_total) ?? lines.reduce((sum, line) => sum + line.quantity * line.unitPrice, 0),
    ...(amount(body.extras_total) !== undefined && { extrasTotal: body.extras_total as number }),
    ...(typeof delivery.key === 'string' && { delivery: { key: delivery.key, names: fields(delivery.names) as LocalText, price: amount(delivery.price) ?? 0, net: amount(delivery.net_price), ...(typeof delivery.kind === 'string' && { kind: delivery.kind }), estimatedDays: amount(delivery.estimated_days) } }),
    createdAt: made,
    paidAt: time(body.paid_at),
    ...(typeof body.paid_provider === 'string' && { paidProvider: body.paid_provider }),
    ...(payMethod(body.paid_method) && { paidMethod: payMethod(body.paid_method) }),
    cancelledAt: time(body.cancelled_at),
    refundRequestedAt: time(body.refund_requested_at),
    refundedAt: time(body.refunded_at),
    chargedBackAt: time(body.charged_back_at),
    refunding: typeof body.refund_requested_at === 'string' && typeof body.refunded_at !== 'string' && known !== 'refunded' && known !== 'chargeback',
    attention: list(body.attention).map((item) => String(item.reason)),
    stockChoice: STOCK_CHOICES.find((name) => name === fields(body.stock_choice).decision),
    openStockChoices: STOCK_CHOICES.filter((name) => Array.isArray(body.open_stock_choices) && body.open_stock_choices.includes(name)),
    mismatched: list(body.mismatched_payments).flatMap((payment) => {
      const received = amount(payment.amount);
      if (received === undefined || typeof payment.currency !== 'string' || !/^[A-Z]{3}$/i.test(payment.currency)) return [];
      return [{ amount: received, currency: payment.currency, state: MISMATCH_STATES.find((name) => name === payment.state) ?? 'unknown' }];
    }),
  };
}

/** What a piece of a line costs in the shop, before its set and the code. */
export const shopPrice = (line: LiveOrder['lines'][number]) => line.priceBeforeSet ?? line.listPrice ?? line.unitPrice;

const path = (id: string) => `/store/orders/${encodeURIComponent(id)}`;

/** The same `key` with the same lines, method, code, company and approval answers the same order, whatever `shownTotal` says. */
export const startCheckout = async (request: { key: string; lines: OrderLine[]; method: string | null; code?: string; companyId?: string; requestId?: string; approved?: boolean }, shownTotal: number, as: string) =>
  toOrder(await send('POST', '/store/checkout', { lines: request.lines, idempotency_key: request.key, delivery_method: request.method, shown_total: shownTotal, code: request.code, company_id: request.companyId, approval_id: request.approved ? request.requestId : undefined }, as));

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
export const listOrders = (cursor: string, as: string) => orderPage('/store/orders/list', cursor, as, (item) => toOrder(item));

export async function hasOrders(ask: Ask): Promise<boolean> {
  const { items, next_cursor: next } = fields(await ask('POST', '/store/orders/list', { cursor: '', limit: ORDERS_PER_PAGE }));
  if (!Array.isArray(items) || typeof next !== 'string') throw new Refused(0);
  return items.length > 0 || next !== '';
}

/** `only` are the fields that narrow the list down. */
export async function orderPage<T>(route: string, cursor: string, as: string, read: (item: unknown) => T, only: object = {}): Promise<Page<T>> {
  const { items, next_cursor: next } = fields(await send('POST', route, { ...only, cursor, limit: ORDERS_PER_PAGE }, as));
  if (!Array.isArray(items) || typeof next !== 'string') throw new Refused(0);
  return { orders: items.map(read), next };
}

export const cancelOrder = (id: string, as: string) => send('POST', `${path(id)}/cancel`, {}, as);

const shipping = (id: string) => `/shipping/orders/${encodeURIComponent(id)}`;

/**
 * `language` is that of the order's mails. With a `lockerCode` only the name and the phone of the address
 * are read. Each call replaces these, so it can be repeated; the `gift` stays as it is when it is left out. Answers the
 * present the order has now: none also from an older server, which does not keep it.
 */
export const setOrderAddress = async (id: string, address: Address, email: string, language: Lang, as: string, lockerCode?: string, gift?: Present) =>
  readPresent(fields(await send('PUT', `${shipping(id)}/address`, { address, email, language, locker_code: lockerCode, present: gift }, as)).present);

/** Repeatable: the same choice sent again changes nothing. What became of it is read from the order. */
export const chooseOnProblem = (id: string, choice: ProblemChoice, as: string) => send('POST', `${shipping(id)}/problem-choice`, { choice }, as);

const SHIPMENT_STATES = ['awaiting', 'shipped', 'delivered', 'cancelled'] as const;

export interface LiveShipment {
  status: (typeof SHIPMENT_STATES)[number];
  /** Empty when there is none. */
  tracking: string;
  shippedAt?: number;
  deliveredAt?: number;
  cancelledAt?: number;
  /** The locker's own when there is a `locker`. */
  address: Address;
  /** Absent for a courier, and for an order to a locker that has none yet. */
  locker?: { carrier: string; code: string; name: string };
  /** What the carrier told; absent without a parcel and from an older server. */
  parcel?: LiveParcel;
  /** Absent for an order that is none, and from an older server. */
  present?: Present;
}

const PARCEL_STATES = ['registered', 'accepted', 'in_transit', 'out_for_delivery', 'ready_to_collect', 'delivered', 'attempt_failed', 'returning', 'returned'] as const;
export type ParcelState = (typeof PARCEL_STATES)[number];

/** `status` of the shipment alone says whether the order is delivered: `state` can differ from it for a moment. */
export interface LiveParcel {
  carrier: string;
  /** The last one told, however long ago (`answeredAt`); absent before the first, and for a word this page does not know. */
  state?: ParcelState;
  /** It can be past. */
  estimatedAt?: number;
  answeredAt?: number;
  /** The carrier's own page of it. */
  pageUrl?: string;
  /** The newest first. `place` can be empty. */
  events: { state: ParcelState; place: string; at: number }[];
}

const parcelState = (word: unknown) => PARCEL_STATES.find((name) => name === word);

function toParcel(value: unknown): LiveParcel | undefined {
  const { carrier, state, estimated_at: estimated, answered_at: answered, page_url: page, events } = fields(value);
  if (typeof carrier !== 'string') return undefined;
  return {
    carrier,
    state: parcelState(state),
    estimatedAt: time(estimated),
    answeredAt: time(answered),
    ...(typeof page === 'string' && /^https:\/\//i.test(page) && { pageUrl: page }),
    events: list(events).flatMap((event) => {
      const known = parcelState(event.state);
      const at = time(event.at);
      return known && at !== undefined ? [{ state: known, place: typeof event.place === 'string' ? event.place : '', at }] : [];
    }),
  };
}

/** A locker this page cannot read is no answer, not an order without one. */
function toOrderLocker(value: unknown) {
  const { carrier, code, name } = fields(value);
  if (typeof carrier !== 'string' || typeof code !== 'string' || code === '' || typeof name !== 'string') throw new Refused(0);
  return { carrier, code, name };
}

/** The order's locker as the search writes one; the server puts its code first in the second line. */
export function lockerOf({ address, locker }: LiveShipment): Locker | undefined {
  if (!locker) return undefined;
  const { line1, line2 = '', postal_code, city, country } = address;
  const rest = line2 === locker.code ? '' : line2.startsWith(`${locker.code}, `) ? line2.slice(locker.code.length + 2) : line2;
  return { ...locker, line1, line2: rest, postal_code, city, country };
}

/** Undefined: there is no shipment to show. */
export async function getShipment(id: string, as: string): Promise<LiveShipment | undefined> {
  let body: Record<string, unknown>;
  try {
    body = fields(await send('GET', `${shipping(id)}/shipment`, undefined, as));
  } catch (error) {
    if (error instanceof Refused && error.status === 404) return undefined;
    throw error;
  }
  const status = SHIPMENT_STATES.find((name) => name === body.status);
  if (!status || typeof body.address !== 'object' || body.address === null) throw new Refused(0);
  return {
    status,
    tracking: typeof body.tracking === 'string' ? body.tracking : '',
    shippedAt: time(body.shipped_at),
    deliveredAt: time(body.delivered_at),
    cancelledAt: time(body.cancelled_at),
    address: body.address as Address,
    ...(body.locker !== undefined && body.locker !== null && { locker: toOrderLocker(body.locker) }),
    parcel: toParcel(body.parcel),
    present: readPresent(body.present),
  };
}

/**
 * The address to go to for `to`: a path on our own origin (the fake provider's page) or an absolute
 * http(s) URL. Resolved as the browser would, so what reads like a path and leads elsewhere is refused.
 */
export function payPage(to: unknown): string | undefined {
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

/** Answers where the customer pays, and with which method when that page takes only one. */
export async function beginPayment(id: string, provider: string, method: PayMethod | undefined, returnUrl: string, as: string): Promise<{ url: string; method?: PayMethod }> {
  const answer = fields(await send('POST', `${path(id)}/pay`, { provider, return_url: returnUrl, method }, as));
  const url = payPage(answer.redirect_url);
  if (!url) throw new Refused(0);
  return { url, method: payMethod(answer.method) };
}

/** Puts a gift card of the customer on an unpaid order, takes it off, or pays an order it covers. Each may be repeated. */
export const putCardOnOrder = async (id: string, cardId: string, as: string) => toOrder(await send('POST', `${path(id)}/gift-card`, { card_id: cardId }, as));
export const takeCardOffOrder = async (id: string, as: string) => toOrder(await send('POST', `${path(id)}/gift-card/remove`, {}, as));
export const payOrderWithCard = async (id: string, as: string) => toOrder(await send('POST', `${path(id)}/gift-card/pay`, {}, as));

/** A method this page has no name for is left out. */
const terms = (value: unknown): PayTerms[] =>
  list(value).flatMap((entry) => {
    const method = payMethod(entry.method);
    if (!method) return [];
    return [{ method, ...(typeof entry.currency === 'string' && { currency: entry.currency }), minTotal: amount(entry.min_total), maxTotal: amount(entry.max_total) }];
  });

/** The providers `beginPayment` takes now; empty when nothing can be paid. */
export async function listPaymentProviders(): Promise<PaymentOption[]> {
  const { get } = await connect();
  const body = await get('/store/payment-providers');
  const names = Array.isArray(body) ? body.map((item) => fields(item).provider) : [undefined];
  if (!names.every((name) => typeof name === 'string' && name !== '')) throw new ApiError('Unavailable', 'The shop answered with something that is not a list of payment providers.');
  return (names as string[]).map((provider, at) => ({ provider, methods: terms(fields((body as unknown[])[at]).methods) }));
}

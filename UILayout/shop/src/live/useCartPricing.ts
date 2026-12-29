/**
 * What the cart costs: from the shop's quote, or from the order this browser already placed for the same
 * cart, which keeps its prices and may hold the code's last use. The page adds nothing up by itself unless
 * the server has no quote. Nothing here writes: an earlier order is cancelled only by a press.
 */
import { useEffect, useRef, useState } from 'react';
import { session, useAccount } from './account/session';
import { keyOf, lineKey, orderLineOf, useCart } from './cart';
import type { CartExtra, CartLine } from './cart';
import { useCompany } from './company';
import { APPROVAL_OTHER_DELIVERY, APPROVAL_OTHER_LINES, APPROVAL_USED, COMPANY_OVER_LIMIT, problemOf, quoteForCompany } from './companyPrices';
import type { CompanyProblem } from './companyPrices';
import { companyIgnored, hasExtrasOf, mayHold, sameLines, sameOrder, useAttempt } from './checkout/attempt';
import type { Attempt } from './checkout/attempt';
import { wasPaid } from './checkout/settle';
import { getOrder, shopPrice } from './orders';
import type { LiveOrder } from './orders';
import { addSetPieces, addSoldExtras, CODE_HELD_BY_UNPAID_ORDER, CODE_NOT_VALID, EXTRA_NOT_OFFERED, EXTRAS_NOT_TAKEN, loweredByCode, probeQuote, quoteCart, useQuoting } from './quote';
import type { ApprovalFit, CartPrice, CodeRefusal, CompanyAmounts, LineExtras, Obstacle, SetPieces } from './quote';
import { useRequestOrder } from './requestOrder';
import type { RequestOrder } from './requestOrder';
import { linesOf } from './useCartRows';
import type { CartRow, CartRows } from './useCartRows';

/** An unpaid order of this browser that holds the code and can be cancelled here. */
export interface Holder {
  orderId: string;
  userId: string;
}

/** The least time between a changed cart and its quote, so a row of presses sends one. */
const QUOTE_DELAY_MS = 250;

interface Answer {
  /** What the cart costs; without the code when it does not apply. */
  price?: CartPrice;
  /** `price` is what was asked of an order already sent, which a press goes on with. */
  kept?: boolean;
  /** That order, once it is known. */
  order?: LiveOrder;
  refusal?: CodeRefusal & { holder?: Holder };
  /** What a company cannot order of this cart; the price stands. */
  obstacle?: Obstacle;
  /** Whether the approval of the request being ordered counts; absent for a cart, and while no delivery was asked about. */
  approval?: ApprovalFit;
}

export interface Pricing extends Answer {
  /** The company it is priced for. */
  companyId?: string;
  /** Why a company's price is not known. */
  problem?: CompanyProblem;
  /** The cart's code; absent too when the shop takes no codes. */
  code?: string;
  /** The shop takes codes. */
  offered: boolean;
  /** `none`: the server has no quote, and the page counts by itself; never for a company. */
  status: 'none' | 'asking' | 'failed' | 'ready';
  /** The quote failed, not the check of the cart before it. */
  quoteFailed?: boolean;
  again: () => void;
}

interface Asked {
  /** The method the customer chose, compared with that of the order already sent; undefined while none is. */
  method?: string | null;
  /** The same method once it is known to be offered, for the quote. */
  offered?: string;
  /** The list of methods is being read: nothing is asked before it is known. */
  waiting?: boolean;
  /** Reads that list again when the customer asks to try again. */
  reread?: () => void;
}

/** The code an order of this cart is sent with; a company's has none. */
export function useCartCode(): string | undefined {
  const code = useCart((s) => s.code);
  const { companyId } = useCompany();
  const offered = useQuoting((s) => s.offered);
  return companyId !== undefined || offered === false ? undefined : code;
}

function priceOfOrder(order: LiveOrder, code: string | undefined): CartPrice | undefined {
  if (order.code?.code !== code) return undefined;
  const sets = order.sets ?? [];
  const lines = order.lines.map((line) => ({ ...line, key: keyOf(line.productId ?? '', line.extras) }));
  const inSets: Record<string, SetPieces[]> = {};
  const extras: Record<string, LineExtras> = {};
  for (const line of lines) {
    if (line.extras) addSoldExtras(extras, line.key, line);
    const set = sets.find(({ id }) => id === line.set);
    if (set) addSetPieces(inSets, line.key, { quantity: line.quantity, price: line.listPrice ?? line.unitPrice, percent: set.percent });
  }
  const lowered = sets.length > 0 ? loweredByCode(lines.map((line) => ({ key: line.key, quantity: line.quantity, before: line.listPrice ?? line.unitPrice, price: line.unitPrice }))) : undefined;
  const company: CompanyAmounts | undefined = order.company && { net: order.net, deliveryNet: order.delivery?.net, lines: Object.fromEntries(lines.map((line) => [line.key, { price: line.unitPrice, total: line.unitPrice * line.quantity, net: line.net, netTotal: line.netTotal }])) };
  return {
    currency: order.currency,
    ...(order.code && { code: order.code.code, percent: order.code.percent }),
    listPrices: Object.fromEntries(order.lines.map((line) => [line.productId ?? '', shopPrice(line)])),
    ...(sets.length > 0 && { sets, inSets }),
    ...(lowered && { lowered }),
    ...(Object.keys(extras).length > 0 && { extras }),
    ...(order.extrasTotal && { extrasTotal: order.extrasTotal }),
    listTotal: sets.reduce((sum, set) => sum + set.takenOff, order.linesTotal + (order.code?.takenOff ?? 0)),
    takenOff: order.code?.takenOff ?? 0,
    productsTotal: order.linesTotal,
    delivery: order.delivery?.price ?? 0,
    total: order.total,
    ...(order.vat !== undefined && { vat: order.vat }),
    ...(company && { company }),
  };
}

/** The store's word on the approval, as far as this page asked and knows more of its own order. */
function judged(fit: ApprovalFit, cart: CartRows, mine: Attempt | undefined, same: boolean, order: LiveOrder | undefined, { method, offered }: Asked): ApprovalFit | undefined {
  if (fit.reason === APPROVAL_OTHER_DELIVERY && offered === undefined && method !== null) return undefined;
  if (fit.reason !== APPROVAL_USED || !mine?.approved) return fit;
  // The answer to the checkout was lost, and the same press goes on with the order it made.
  if (same && !mine.orderId) return { fits: true };
  // The page changed what its own unpaid order is for: ordering that cancels the order, as for a cart.
  return !same && order?.payable && order.id === fit.orderId ? { fits: false, reason: sameLines(mine, linesOf(cart)) ? APPROVAL_OTHER_DELIVERY : APPROVAL_OTHER_LINES } : fit;
}

/** The approval of an order already sent: one without it says what differs from what was asked for. */
function sentWith(mine: Attempt, { asked }: RequestOrder): ApprovalFit {
  if (mine.approved) return { fits: true };
  if (!sameLines(mine, asked.lines)) return { fits: false, reason: APPROVAL_OTHER_LINES };
  return { fits: false, ...(mine.method !== asked.method && { reason: APPROVAL_OTHER_DELIVERY }) };
}

/** `mine` is this customer's attempt with the same code, company and request. */
async function answer(cart: CartRows, code: string | undefined, companyId: string | undefined, request: RequestOrder | undefined, userId: string, mine: Attempt | undefined, asked: Asked): Promise<Answer | 'changed'> {
  const { method, offered } = asked;
  const requestId = request?.id;
  const order = mine?.orderId ? await getOrder(mine.orderId, mine.userId) : undefined;
  // The cart page does not ask how to deliver, and a new tab does not know it.
  const same = mine !== undefined && sameOrder(mine, { lines: linesOf(cart), method: method === undefined ? mine.method : method, code, companyId, requestId });
  const withExtras = cart.rows.filter(({ line }) => line.extras !== undefined);
  if (order && same && hasExtrasOf(mine, order) && !companyIgnored(mine, order) && (order.payable || wasPaid(order))) {
    const price = priceOfOrder(order, code);
    if (price) {
      // No quote is asked for this cart, and without a code only one tells that the shop takes codes.
      if (companyId === undefined && code === undefined && useQuoting.getState().offered === undefined) void probeQuote(linesOf(cart));
      return { price, kept: true, order, ...(request && { approval: sentWith(mine, request) }) };
    }
  }
  const lines = cart.counted.map(({ line, price }) => ({ ...orderLineOf(line), price }));
  const quoted = companyId === undefined ? await quoteCart(lines, cart.currency!, code, offered) : await quoteForCompany(companyId, lines, cart.currency!, offered, userId, requestId);
  if (!quoted) return {};
  if (quoted.kind === 'changed') return 'changed';
  const { price, refusal, approval: fit } = quoted;
  const approval = fit && judged(fit, cart, mine, same, order, asked);
  /** The limit counts only once the approval is known not to. */
  const found = fit && !(approval && !approval.fits) && quoted.obstacle?.reason === COMPANY_OVER_LIMIT ? undefined : quoted.obstacle;
  // The quote for a company is asked without the extras, which nothing for a company takes.
  const obstacle = companyId !== undefined && withExtras.length > 0 ? { reason: EXTRAS_NOT_TAKEN, productIds: withExtras.map(({ line }) => line.productId), delivery: false } : found;
  // The answer to its checkout was lost: the order may exist with an extra that cannot be had since, and the same press finds out.
  if (same && !mine.orderId && mine.price && mayHold(mine) && Object.values(price.extras ?? {}).some(({ refused }) => refused.length > 0)) return { price: mine.price, kept: true };
  if (!refusal) return { price, ...(obstacle && { obstacle }), ...(approval && { approval }) };
  if (refusal.reason !== CODE_NOT_VALID || !mine) return { price, refusal };
  if (order?.payable) return { price, refusal: { reason: CODE_HELD_BY_UNPAID_ORDER, holder: { orderId: order.id, userId: mine.userId } } };
  if (mine.orderId || !mayHold(mine)) return { price, refusal };
  // The answer to its checkout was lost: the order may exist and hold the code, and the same press finds out.
  return same && mine.price ? { price: mine.price, kept: true } : { price, refusal: { reason: CODE_HELD_BY_UNPAID_ORDER } };
}

export function useCartPricing(cart: CartRows, asked: Asked = {}): Pricing {
  const cartCode = useCart((s) => s.code);
  const { companyId, unsure: buyerUnsure } = useCompany();
  const request = useRequestOrder();
  const requestId = request?.id;
  const code = companyId === undefined ? cartCode : undefined;
  const quoting = useQuoting((s) => s.offered);
  const { status: who, userId } = useAccount();
  const { attempt } = useAttempt();
  const [tick, setTick] = useState(0);
  const [state, setState] = useState<{ key: string; status: 'asking' | 'failed' | 'ready'; answer: Answer; problem?: CompanyProblem }>();
  /** The cart was checked again because a quote did not agree with it; once, so the two cannot go round. */
  const rechecked = useRef(false);

  const coded = attempt?.code === code && attempt?.companyId === companyId && attempt?.requestId === requestId ? attempt : undefined;
  const mine = who === 'signedIn' && coded?.userId === userId ? coded : undefined;
  /** Whose order it is cannot be told now, so neither can who holds the code nor for whom it is priced. */
  const unsure = buyerUnsure || (who === 'unreachable' && code !== undefined && coded !== undefined);
  /** The cart and code last asked about: a changed one waits a moment, and only the last change in it is sent. */
  const sent = useRef<string>(undefined);
  const { check, counted, currency } = cart;
  const { method, offered, waiting = false } = asked;
  const key = JSON.stringify([code, companyId, requestId, currency, linesOf(cart), counted.map(({ line, price }) => [line.productId, price]), method ?? null, method === undefined, offered, userId, unsure, mine?.key, mine?.orderId]);
  const idle = counted.length === 0;

  useEffect(() => {
    if (idle || waiting || who === 'checking' || check.status !== 'done') return;
    let live = true;
    const settle = (status: 'asking' | 'failed', problem?: CompanyProblem) => setState((before) => ({ key, status, answer: before?.key === key ? before.answer : {}, problem }));
    settle(unsure ? 'failed' : 'asking');
    if (unsure) return;
    const wanted = JSON.stringify([code, linesOf(cart)]);
    const send = () => {
      sent.current = wanted;
      answer(cart, code, companyId, request, userId, mine, asked).then(
        (found) => {
          if (!live) return;
          if (found !== 'changed') {
            rechecked.current = false;
            setState({ key, status: 'ready', answer: found });
          } else if (rechecked.current) settle('failed', companyId === undefined ? undefined : 'failed');
          else {
            rechecked.current = true;
            check.again();
          }
        },
        (error) => live && settle('failed', companyId === undefined ? undefined : problemOf(error)),
      );
    };
    const timer = sent.current !== undefined && sent.current !== wanted ? setTimeout(send, QUOTE_DELAY_MS) : undefined;
    if (timer === undefined) send();
    return () => {
      live = false;
      clearTimeout(timer);
    };
    // The rest of what is read is in `key`; `answers` is new after every check.
  }, [key, idle, waiting, who, check.status, check.answers, tick]);

  const again = () => {
    rechecked.current = false;
    if (who === 'unreachable') void session.retry();
    asked.reread?.();
    check.again();
    setTick((n) => n + 1);
  };
  if (quoting === false && companyId === undefined && !buyerUnsure) return { offered: false, status: 'none', again };
  const found = state?.key === key ? state : undefined;
  const status = idle ? 'ready' : check.status === 'failed' ? 'failed' : waiting || check.status === 'checking' || !found ? 'asking' : found.status;
  // A price that could not be confirmed is not shown: it may not be the one an order would get.
  return { ...(status !== 'failed' && found?.answer), code, companyId, problem: status === 'failed' ? found?.problem : undefined, offered: companyId === undefined && (code !== undefined || quoting === true), status, quoteFailed: found?.status === 'failed', again };
}

/** A piece of a cart's row at the shop's price, as the price beside it was counted. */
export const pieceOf = ({ price }: Pricing, row: CartRow) => {
  const listed = price?.listPrices[row.line.productId];
  return listed === undefined ? { price: row.price, currency: row.currency } : { price: listed, currency: price!.currency };
};

/** What the extras of a line cost, and which of them cannot be had; undefined for a line without any, one that is not counted, for a company and while it is not known. */
export function extrasOf({ price, companyId, status }: Pricing, line: CartLine): LineExtras | undefined {
  if (line.extras === undefined || companyId !== undefined) return undefined;
  // A shop without a quote is older than its extras.
  if (status === 'none') return { had: [], refused: line.extras.map(({ key }) => ({ key, reason: EXTRA_NOT_OFFERED })) };
  return price?.extras?.[lineKey(line)];
}

/** The extras of the cart that cannot be had: nothing is ordered with one of them. */
export const refusedExtras = (pricing: Pricing, { rows }: CartRows): { line: CartLine; extra: CartExtra; reason: string }[] =>
  rows.flatMap(({ line }) => (extrasOf(pricing, line)?.refused ?? []).flatMap(({ key, reason }) => (line.extras ?? []).filter((extra) => extra.key === key).map((extra) => ({ line, extra, reason }))));

/** What delivery costs with the quote. `byPage` is the page's own count of it: null when the shop charges none, undefined while it is not chosen. */
export function deliveryWith({ price, kept }: Pricing, method: string | null | undefined, byPage: number | null | undefined) {
  if (!price) return byPage;
  if (kept) return method === null ? null : method === undefined ? undefined : price.delivery;
  return byPage === undefined || price.delivery === undefined ? undefined : byPage === null ? null : price.delivery;
}

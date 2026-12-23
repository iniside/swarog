/**
 * What the cart costs with its promo code: from the shop's quote, or from the order this browser already
 * placed for the same cart, which may hold the code's last use. Nothing here writes: an earlier order is
 * cancelled only by a press.
 */
import { useEffect, useRef, useState } from 'react';
import { session, useAccount } from './account/session';
import { useCart } from './cart';
import { mayHold, sameOrder, useAttempt } from './checkout/attempt';
import type { Attempt } from './checkout/attempt';
import { wasPaid } from './checkout/settle';
import { getOrder } from './orders';
import type { LiveOrder } from './orders';
import { CODE_HELD_BY_UNPAID_ORDER, CODE_NOT_VALID, probeQuote, quoteCode, useQuoting } from './quote';
import type { CodedPrice, CodeRefusal } from './quote';
import { linesOf } from './useCartRows';
import type { CartRow, CartRows } from './useCartRows';

/** An unpaid order of this browser that holds the code and can be cancelled here. */
export interface Holder {
  orderId: string;
  userId: string;
}

interface Answer {
  /** What the cart costs with the code; absent when the code does not apply. */
  price?: CodedPrice;
  /** `price` is what was asked of an order already sent, which a press goes on with. */
  kept?: boolean;
  /** That order, once it is known. */
  order?: LiveOrder;
  refusal?: CodeRefusal & { holder?: Holder };
}

export interface Pricing extends Answer {
  /** The cart's code; absent too when the shop takes no codes. */
  code?: string;
  /** The shop takes codes. */
  offered: boolean;
  /** `none`: there is no code, and the page counts by itself. */
  status: 'none' | 'asking' | 'failed' | 'ready';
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
  /** Finds out whether the shop takes codes while the cart has none. */
  probe?: boolean;
}

/** The code an order of this cart is sent with. */
export function useCartCode(): string | undefined {
  const code = useCart((s) => s.code);
  return useQuoting((s) => s.offered) === false ? undefined : code;
}

function priceOfOrder(order: LiveOrder, code: string): CodedPrice | undefined {
  if (order.code?.code !== code) return undefined;
  return {
    currency: order.currency,
    code,
    percent: order.code.percent,
    listPrices: Object.fromEntries(order.lines.map((line) => [line.productId ?? '', line.listPrice!])),
    listTotal: order.linesTotal + order.code.takenOff,
    takenOff: order.code.takenOff,
    productsTotal: order.linesTotal,
    delivery: order.delivery?.price ?? 0,
    total: order.total,
  };
}

/** `mine` is this customer's attempt with the same code. */
async function answer(cart: CartRows, code: string, mine: Attempt | undefined, { method, offered }: Asked): Promise<Answer | 'changed'> {
  const order = mine?.orderId ? await getOrder(mine.orderId, mine.userId) : undefined;
  // The cart page does not ask how to deliver, and a new tab does not know it.
  const same = mine !== undefined && sameOrder(mine, linesOf(cart), method === undefined ? mine.method : method, code);
  if (order && same && (order.payable || wasPaid(order))) {
    const price = priceOfOrder(order, code);
    if (price) return { price, kept: true, order };
  }
  const lines = cart.counted.map(({ line, price }) => ({ product_id: line.productId, quantity: line.quantity, price }));
  const quoted = await quoteCode(lines, cart.currency!, code, offered);
  if (!quoted) return {};
  if (quoted.kind === 'changed') return 'changed';
  if (quoted.kind === 'price') return { price: quoted.price };
  const { refusal } = quoted;
  if (refusal.reason !== CODE_NOT_VALID || !mine) return { refusal };
  if (order?.payable) return { refusal: { reason: CODE_HELD_BY_UNPAID_ORDER, holder: { orderId: order.id, userId: mine.userId } } };
  if (mine.orderId || !mayHold(mine)) return { refusal };
  // The answer to its checkout was lost: the order may exist and hold the code, and the same press finds out.
  return same && mine.price ? { price: mine.price, kept: true } : { refusal: { reason: CODE_HELD_BY_UNPAID_ORDER } };
}

export function useCartPricing(cart: CartRows, asked: Asked = {}): Pricing {
  const code = useCart((s) => s.code);
  const quoting = useQuoting((s) => s.offered);
  const { status: who, userId } = useAccount();
  const { attempt } = useAttempt();
  const [tick, setTick] = useState(0);
  const [state, setState] = useState<{ key: string; status: 'asking' | 'failed' | 'ready'; answer: Answer }>();
  /** The cart was checked again because a quote did not agree with it; once, so the two cannot go round. */
  const rechecked = useRef(false);

  const coded = code !== undefined && attempt?.code === code ? attempt : undefined;
  const mine = who === 'signedIn' && coded?.userId === userId ? coded : undefined;
  /** Whose order it is cannot be told now, so neither can who holds the code. */
  const unsure = who === 'unreachable' && coded !== undefined;
  const { check, counted, currency } = cart;
  const { method, offered, waiting = false, probe = false } = asked;
  const key = JSON.stringify([code, currency, linesOf(cart), counted.map(({ line, price }) => [line.productId, price]), method ?? null, method === undefined, offered, userId, unsure, mine?.key, mine?.orderId]);
  const idle = code === undefined || counted.length === 0;

  useEffect(() => {
    if (idle || waiting || who === 'checking' || check.status !== 'done') return;
    let live = true;
    const settle = (status: 'asking' | 'failed') => setState((before) => ({ key, status, answer: before?.key === key ? before.answer : {} }));
    settle(unsure ? 'failed' : 'asking');
    if (unsure) return;
    answer(cart, code, mine, asked).then(
      (found) => {
        if (!live) return;
        if (found !== 'changed') {
          rechecked.current = false;
          setState({ key, status: 'ready', answer: found });
        } else if (rechecked.current) settle('failed');
        else {
          rechecked.current = true;
          check.again();
        }
      },
      () => live && settle('failed'),
    );
    return () => {
      live = false;
    };
    // The rest of what is read is in `key`; `answers` is new after every check.
  }, [key, idle, waiting, who, check.status, check.answers, tick]);

  const probing = probe && code === undefined && !quoting && counted.length > 0;
  useEffect(() => {
    if (probing) void probeQuote(linesOf(cart));
  }, [probing]);

  const again = () => {
    rechecked.current = false;
    if (who === 'unreachable') void session.retry();
    asked.reread?.();
    check.again();
    setTick((n) => n + 1);
  };
  if (code === undefined || quoting === false) return { offered: quoting === true, status: 'none', again };
  const found = state?.key === key ? state : undefined;
  const status = idle ? 'ready' : check.status === 'failed' ? 'failed' : waiting || check.status === 'checking' || !found ? 'asking' : found.status;
  return { ...found?.answer, code, offered: true, status, again };
}

/** A piece of a cart's row without the code, as the price beside it was counted. */
export const pieceOf = ({ price }: Pricing, row: CartRow) => {
  const listed = price?.listPrices[row.line.productId];
  return listed === undefined ? { price: row.price, currency: row.currency } : { price: listed, currency: price!.currency };
};

/** What delivery costs with the code. `byPage` is the page's own count of it: null when the shop charges none, undefined while it is not chosen. */
export function deliveryWith({ price, kept }: Pricing, method: string | null | undefined, byPage: number | null | undefined) {
  if (!price) return byPage;
  if (kept) return method === null ? null : method === undefined ? undefined : price.delivery;
  return byPage === undefined || price.delivery === undefined ? undefined : byPage === null ? null : price.delivery;
}

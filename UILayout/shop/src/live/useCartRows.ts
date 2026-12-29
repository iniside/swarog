import { useRef } from 'react';
import { lineKey, MAX_QUANTITY, orderLineOf, shareStock, useCart } from './cart';
import type { CartLine } from './cart';
import { localized } from './family';
import { useRequestOrder } from './requestOrder';
import { useCartCheck } from './useCartCheck';

export interface CartRow {
  line: CartLine;
  gone: boolean;
  /** None of the product is in stock, or other lines have all of it (`taken`). */
  soldOut: boolean;
  taken: boolean;
  /** What is in stock of a request's line that asks for more; a cart's quantity is lowered instead. */
  short?: number;
  /** As the server answers it, else as the customer last saw it. */
  price: number;
  currency: string;
  /** What this page first drew for the line, once the server has answered. */
  was?: { price: number; currency: string };
  max: number;
}

/** The chosen options of a line, in words. */
export const lineDetail = (line: Pick<CartLine, 'axes' | 'variant'>, lang: 'en' | 'pl') =>
  [...line.axes.map((a) => `${localized(a.axisLabel, lang, a.axis)}: ${localized(a.valueLabel, lang, a.value)}`), line.variant].filter(Boolean).join(' · ');

/** A line as one name, which tells the variants of a product apart. */
export const lineName = (line: Pick<CartLine, 'names' | 'name' | 'axes' | 'variant'>, lang: 'en' | 'pl') => [localized(line.names, lang, line.name), lineDetail(line, lang)].filter(Boolean).join(', ');

export const priceChanged = (row: CartRow) => row.was !== undefined && (row.was.price !== row.price || row.was.currency !== row.currency);

/** The cart, or the request being ordered, as the server sees it now, and what of it one order can take: the cart page and the checkout show the same. */
export function useCartRows() {
  const stored = useCart((s) => s.lines);
  const request = useRequestOrder();
  const lines = request?.lines ?? stored;
  const check = useCartCheck(lines, request === undefined);
  /** The price this page first drew for a line: what a change is measured from. */
  const seen = useRef(new Map<string, { price: number; currency: string }>());

  const shares = shareStock(lines, (productId) => check.answers.get(productId)?.available);
  const rows: CartRow[] = lines.map((line, at) => {
    const key = lineKey(line);
    if (!seen.current.has(key)) seen.current.set(key, { price: line.price, currency: line.currency });
    const answer = check.answers.get(line.productId);
    const gone = check.asked.has(line.productId) && !answer?.onSale;
    const soldOut = !gone && answer !== undefined && !shares[at];
    const others = lines.reduce((sum, { productId }, n) => (n !== at && productId === line.productId ? sum + (shares[n] ?? 0) : sum), 0);
    return {
      line,
      gone,
      soldOut,
      taken: soldOut && answer.available > 0,
      ...(request && answer && !gone && !soldOut && shares[at]! < line.quantity && { short: shares[at] }),
      price: answer?.price ?? line.price,
      currency: answer?.currency ?? line.currency,
      was: answer && !gone && !soldOut ? seen.current.get(key) : undefined,
      max: Math.min(answer && !soldOut && answer.available > 0 ? answer.available - others : MAX_QUANTITY, MAX_QUANTITY),
    };
  });
  // One order takes one currency: the cart's own while a line can be bought in it.
  const buyable = rows.filter((row) => !row.gone && !row.soldOut);
  const held = lines[0]?.currency;
  const currency = buyable.some((row) => row.currency === held) ? held : (buyable[0] ?? rows[0])?.currency;
  const counted = buyable.filter((row) => row.currency === currency);

  return {
    rows,
    currency,
    counted,
    sum: counted.reduce((total, row) => total + row.price * row.line.quantity, 0),
    /** A line the order cannot take. */
    blocked: counted.length < rows.length || rows.some((row) => row.short !== undefined),
    changed: rows.some((row) => row.gone || row.soldOut || row.short !== undefined || priceChanged(row) || check.lowered[lineKey(row.line)] !== undefined),
    check,
    forget: (key: string) => {
      seen.current.delete(key);
      check.forget(key);
    },
  };
}

export type CartRows = ReturnType<typeof useCartRows>;

/** The cart's lines as an order names them. */
export const linesOf = (cart: CartRows) => cart.rows.map(({ line }) => orderLineOf(line));

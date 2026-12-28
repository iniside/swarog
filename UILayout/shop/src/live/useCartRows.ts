import { useRef } from 'react';
import { MAX_QUANTITY, useCart } from './cart';
import type { CartLine } from './cart';
import { localized } from './family';
import { useCartCheck } from './useCartCheck';

export interface CartRow {
  line: CartLine;
  gone: boolean;
  soldOut: boolean;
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

/** The cart as the server sees it now, and what of it one order can take: the cart page and the checkout show the same. */
export function useCartRows() {
  const lines = useCart((s) => s.lines);
  const check = useCartCheck();
  /** The price this page first drew for a line: what a change is measured from. */
  const seen = useRef(new Map<string, { price: number; currency: string }>());

  const rows: CartRow[] = lines.map((line) => {
    if (!seen.current.has(line.productId)) seen.current.set(line.productId, { price: line.price, currency: line.currency });
    const answer = check.answers.get(line.productId);
    const gone = check.asked.has(line.productId) && !answer?.onSale;
    const soldOut = !gone && answer !== undefined && answer.available <= 0;
    return {
      line,
      gone,
      soldOut,
      price: answer?.price ?? line.price,
      currency: answer?.currency ?? line.currency,
      was: answer && !gone && !soldOut ? seen.current.get(line.productId) : undefined,
      max: Math.min(answer && answer.available > 0 ? answer.available : MAX_QUANTITY, MAX_QUANTITY),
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
    blocked: counted.length < rows.length,
    changed: rows.some((row) => row.gone || row.soldOut || priceChanged(row) || check.lowered[row.line.productId] !== undefined),
    check,
    forget: (productId: string) => {
      seen.current.delete(productId);
      check.forget(productId);
    },
  };
}

export type CartRows = ReturnType<typeof useCartRows>;

/** The cart's lines as an order names them. */
export const linesOf = (cart: CartRows) => cart.rows.map(({ line }) => ({ product_id: line.productId, quantity: line.quantity }));

/** What a cart costs with a promo code, as `store` counts it (`api/store`: `CartQuote`), and why a code or a checkout is refused. */
import { create } from 'zustand';
import { ApiError } from '../api/error';
import { connect } from './client';
import type { OrderLine } from './orders';

/** The fixed words of `api/store`; any other is told in general terms. */
export const CODE_NOT_VALID = 'code_not_valid';
export const CODE_ALREADY_USED = 'code_already_used';
export const CODE_HELD_BY_UNPAID_ORDER = 'code_held_by_unpaid_order';
export const CODE_OTHER_CURRENCY = 'code_other_currency';
export const CODE_NO_PRODUCT = 'code_no_product';
export const CODE_SUM_TOO_SMALL = 'code_sum_too_small';
export const CODE_TAKES_NOTHING = 'code_takes_nothing';
export const CODE_TOTAL_TOO_SMALL = 'code_total_too_small';

/** The word a refusal's message starts with; undefined when it has none. */
export const refusalWord = (message: string) => /^([a-z_]+): /.exec(message)?.[1];

/** A cart with its code, every amount in minor units of `currency`. It is kept with a sent order, so it is plain data. */
export interface CodedPrice {
  currency: string;
  code: string;
  percent: number;
  /** A piece without the code, by product id. */
  listPrices: Record<string, number>;
  listTotal: number;
  takenOff: number;
  productsTotal: number;
  /** 0 when it is free or none is offered; absent while a method is still to be chosen. */
  delivery?: number;
  /** `productsTotal` and `delivery`. */
  total: number;
}

export interface CodeRefusal {
  reason: string;
  /** The amount that is not reached. */
  least?: number;
}

export type CodeAnswer =
  | { kind: 'price'; price: CodedPrice }
  | { kind: 'refusal'; refusal: CodeRefusal }
  /** The products are not on sale as they were asked: the cart has to be checked again. */
  | { kind: 'changed' };

/** Whether the shop quotes carts; unknown until it has answered once. */
export const useQuoting = create<{ offered?: boolean }>()(() => ({}));

type Fields = Record<string, unknown>;
const fields = (value: unknown): Fields => (typeof value === 'object' && value !== null ? (value as Fields) : {});
const present = (value: unknown) => value !== undefined && value !== null;
const malformed = () => new ApiError('Unavailable', 'The shop answered with something that is not a quote.');

function amount(value: unknown): number {
  if (!Number.isSafeInteger(value) || (value as number) < 0) throw malformed();
  return value as number;
}

export function isCodedPrice(value: unknown): value is CodedPrice {
  const p = fields(value);
  const whole = (n: unknown) => Number.isSafeInteger(n);
  return (
    typeof p.currency === 'string' &&
    typeof p.code === 'string' &&
    [p.percent, p.listTotal, p.takenOff, p.productsTotal, p.total].every(whole) &&
    (p.delivery === undefined || whole(p.delivery)) &&
    typeof p.listPrices === 'object' &&
    p.listPrices !== null &&
    Object.values(p.listPrices).every(whole)
  );
}

/** Undefined when the shop has no quote: an older server answers 404, a key without the operation 403. */
async function ask(lines: OrderLine[], code?: string, method?: string): Promise<Fields | undefined> {
  const { post } = await connect();
  try {
    const body = fields(await post('/store/cart/quote', { lines, code, delivery_method: method }));
    useQuoting.setState({ offered: true });
    return body;
  } catch (error) {
    const absent = error instanceof ApiError && (error.status === 404 || error.status === 403);
    useQuoting.setState({ offered: !absent });
    if (absent) return undefined;
    throw error;
  }
}

/** Finds out whether the shop quotes carts. */
export const probeQuote = (lines: OrderLine[]) => ask(lines).then(
  () => undefined,
  () => undefined,
);

/** `lines` are the ones that can be bought, in one currency, with the list prices the page shows. */
export async function quoteCode(lines: (OrderLine & { price: number })[], currency: string, code: string, method?: string): Promise<CodeAnswer | undefined> {
  const body = await ask(lines.map(({ product_id, quantity }) => ({ product_id, quantity })), code, method);
  if (!body) return undefined;
  if (!Array.isArray(body.lines) || !Array.isArray(body.left_out) || typeof body.currency !== 'string') throw malformed();
  const quoted = body.lines.map(fields);
  const agrees =
    body.currency === currency &&
    body.left_out.length === 0 &&
    quoted.length === lines.length &&
    lines.every((line, at) => quoted[at]!.product_id === line.product_id && quoted[at]!.quantity === line.quantity && quoted[at]!.list_price === line.price);
  if (!agrees) return { kind: 'changed' };
  if (present(body.refusal)) {
    const { reason, least } = fields(body.refusal);
    if (typeof reason !== 'string') throw malformed();
    return { kind: 'refusal', refusal: { reason, ...(present(least) && { least: amount(least) }) } };
  }
  const applied = fields(body.code);
  if (typeof applied.code !== 'string') throw malformed();
  return {
    kind: 'price',
    price: {
      currency,
      code,
      percent: amount(applied.percent),
      listPrices: Object.fromEntries(lines.map((line) => [line.product_id, line.price])),
      listTotal: amount(body.list_total),
      takenOff: amount(body.taken_off),
      productsTotal: amount(body.products_total),
      ...(present(body.delivery) && { delivery: amount(body.delivery) }),
      total: amount(body.total),
    },
  };
}

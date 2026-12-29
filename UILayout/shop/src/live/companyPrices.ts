/** The prices of a company and what a cart costs it, as `store` counts them (`api/store`: `CompanyPrice`, `CompanyQuote`). */
import { Refused, send } from './account/api';
import { loadCompanies } from './company';
import { keyOf } from './cart';
import type { OrderLine } from './orders';
import { amount, fields, malformed, present, readLimit, refusalWord, vatOf } from './quote';
import type { ApprovalFit, CartAnswer, OrderLimit } from './quote';

/** The fixed words of `api/store`. */
export const COMPANY_NOT_ALLOWED = 'company_not_allowed';
export const COMPANY_NO_ANSWER = 'company_no_answer';
export const COMPANY_OVER_LIMIT = 'company_over_limit';
export const APPROVAL_USED = 'company_approval_used';
export const APPROVAL_OTHER_LINES = 'company_approval_other_lines';
export const APPROVAL_OTHER_DELIVERY = 'company_approval_other_delivery';
/** No word of the store: an older one passes over the approval. */
export const APPROVAL_UNSUPPORTED = 'company_approval_unsupported';

/** The limit a checkout was refused for, from the refusal's message. */
export function limitIn(message: string): OrderLimit | undefined {
  const [, minor, currency] = /^company_over_limit: (\d+) ([A-Z]{3}): /.exec(message) ?? [];
  return currency !== undefined && Number.isSafeInteger(Number(minor)) ? { amount: Number(minor), currency } : undefined;
}

/** Why there are no prices of the company; `unsupported` is a server or a key that does not have the call. */
export type CompanyProblem = 'notAllowed' | 'noAnswer' | 'unsupported' | 'failed';

export function problemOf(error: unknown): CompanyProblem {
  if (!(error instanceof Refused)) return 'failed';
  const word = refusalWord(error.reason);
  if (word === COMPANY_NOT_ALLOWED) return 'notAllowed';
  if (word === COMPANY_NO_ANSWER) return 'noAnswer';
  return error.status === 404 || error.status === 403 ? 'unsupported' : 'failed';
}

async function ask(path: string, body: object, as: string): Promise<unknown> {
  try {
    return await send('POST', path, body, as);
  } catch (error) {
    if (problemOf(error) === 'notAllowed') void loadCompanies();
    throw error;
  }
}

/** What a piece costs when at least `least` pieces are bought; without `net` its VAT rate is not known. */
export interface Break {
  least: number;
  price: number;
  net?: number;
}

/** What a product costs a company; the first break is the price from one piece up. */
export interface CompanyPrice {
  currency: string;
  breaks: Break[];
}

/** How many products one `companyPrices` names (`api/store`). */
export const MAX_PRICED_PRODUCTS = 100;

/** The prices of up to 100 products by product id; one the shop does not know is left out. */
export async function companyPrices(companyId: string, productIds: string[], as: string): Promise<Map<string, CompanyPrice>> {
  const body = await ask('/store/company/prices', { company_id: companyId, product_ids: productIds }, as);
  if (!Array.isArray(body)) throw malformed();
  return new Map(
    body.map(fields).map(({ product_id: productId, currency, breaks }) => {
      if (typeof productId !== 'string' || typeof currency !== 'string' || !Array.isArray(breaks) || breaks.length === 0) throw malformed();
      return [productId, { currency, breaks: breaks.map(fields).map((row) => ({ least: amount(row.least_quantity), price: amount(row.price), ...(present(row.net_price) && { net: amount(row.net_price) }) })) }];
    }),
  );
}

export async function companyPrice(companyId: string, productId: string, as: string): Promise<CompanyPrice> {
  const price = (await companyPrices(companyId, [productId], as)).get(productId);
  if (!price) throw malformed();
  return price;
}

async function askQuote(companyId: string, lines: OrderLine[], method: string | undefined, as: string, approvalId?: string) {
  const body = fields(await ask('/store/company/quote', { company_id: companyId, lines: lines.map(({ product_id, quantity }) => ({ product_id, quantity })), delivery_method: method, approval_id: approvalId }, as));
  if (!Array.isArray(body.lines) || !Array.isArray(body.left_out)) throw malformed();
  const quoted = body.lines.map(fields);
  const whole = body.left_out.length === 0 && quoted.length === lines.length && lines.every((line, at) => quoted[at]!.product_id === line.product_id && quoted[at]!.quantity === line.quantity);
  return { body, quoted, leftOut: body.left_out as unknown[], whole };
}

/** `lines` are as for `quoteCart`. With an `approvalId` the answer tells whether that approval counts for them. */
export async function quoteForCompany(companyId: string, lines: (OrderLine & { price: number })[], currency: string, method: string | undefined, as: string, approvalId?: string): Promise<CartAnswer> {
  const { body, quoted, whole } = await askQuote(companyId, lines, method, as, approvalId);
  if (!whole || body.currency !== currency || !lines.every((line, at) => quoted[at]!.public_price === line.price)) return { kind: 'changed' };
  return { ...toAnswer(body, quoted, lines, currency), ...(approvalId !== undefined && { approval: approvalFit(body.approval) }) };
}

function approvalFit(value: unknown): ApprovalFit {
  if (!present(value)) return { fits: false, reason: APPROVAL_UNSUPPORTED };
  const { reason, order_id: orderId } = fields(value);
  if (!present(reason)) return { fits: true };
  return { fits: false, reason: String(reason), ...(typeof orderId === 'string' && { orderId }) };
}

/** The same for lines whose public prices the page does not know. `gone`: the ids of those the shop does not sell now. */
export async function requoteForCompany(companyId: string, lines: OrderLine[], method: string | undefined, as: string): Promise<PricedAnswer | { kind: 'gone'; productIds: string[] }> {
  const { body, quoted, leftOut, whole } = await askQuote(companyId, lines, method, as);
  if (leftOut.length > 0) return { kind: 'gone', productIds: leftOut.flatMap((at) => lines[at as number]?.product_id ?? []) };
  if (!whole || typeof body.currency !== 'string') throw malformed();
  return toAnswer(body, quoted, lines, body.currency);
}

type PricedAnswer = Extract<CartAnswer, { kind: 'price' }>;

function toAnswer(body: Record<string, unknown>, quoted: Record<string, unknown>[], lines: OrderLine[], currency: string): PricedAnswer {
  const { net, vat } = vatOf(body.vat);
  const productsTotal = amount(body.products_total);
  const obstacle = present(body.obstacle) ? fields(body.obstacle) : undefined;
  return {
    kind: 'price',
    ...(obstacle && {
      obstacle: {
        reason: String(obstacle.reason),
        productIds: (Array.isArray(obstacle.lines) ? obstacle.lines : []).flatMap((at) => lines[at as number]?.product_id ?? []),
        delivery: obstacle.delivery === true,
        limit: readLimit(obstacle.limit),
      },
    }),
    price: {
      currency,
      listPrices: Object.fromEntries(quoted.map((line) => [String(line.product_id), amount(line.unit_price)])),
      listTotal: productsTotal,
      takenOff: 0,
      productsTotal,
      ...(present(body.delivery) && { delivery: amount(body.delivery) }),
      total: amount(body.total),
      ...(vat !== undefined && { vat }),
      company: {
        ...(net !== undefined && { net }),
        ...(present(body.delivery_net) && { deliveryNet: amount(body.delivery_net) }),
        lines: Object.fromEntries(
          quoted.map((line, at) => [
            keyOf(lines[at]!.product_id, lines[at]!.extras),
            { price: amount(line.unit_price), total: amount(line.total), ...(present(line.net_price) && { net: amount(line.net_price) }), ...(present(line.net_total) && { netTotal: amount(line.net_total) }) },
          ]),
        ),
      },
    },
  };
}

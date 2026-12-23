/** Product reviews (`api/opinions`): the public list of a family, and the author's own review of a product. */
import { ApiError } from '../api/error';
import type { Lang } from '../api/contract/catalog';
import { Refused, send } from './account/api';
import { connect } from './client';

export const SORTS = ['newest', 'highest', 'lowest'] as const;
export type ReviewSort = (typeof SORTS)[number];

/** The server's caps: characters of the text, bytes of the signature. */
export const TEXT_CHARS = 2000;
export const SIGNATURE_BYTES = 256;

const PAGE = 10;

export interface ReviewContent {
  stars: number;
  text: string;
  signature: string;
  language: Lang;
}

export interface ReviewVersion extends ReviewContent {
  version: number;
}

export interface PublicReview extends ReviewContent {
  id: string;
  /** The variant it is about; absent when that one is not on sale. */
  productId?: string;
  sentAt?: number;
  verified: boolean;
  reply?: string;
}

export interface ReviewPage {
  count: number;
  /** In hundredths of a star; absent without a review. */
  average?: number;
  /** Of one star first, five stars last. */
  stars: number[];
  items: PublicReview[];
  next: string;
}

export interface MyReview {
  published?: ReviewVersion;
  sent?: { state: 'waiting' | 'rejected'; reason?: string; content: ReviewVersion };
  hidden: boolean;
  hiddenReason?: string;
  verified: boolean;
  reply?: string;
}

const fields = (value: unknown) => (typeof value === 'object' && value !== null ? value : {}) as Record<string, unknown>;

/** An answer that is not what was asked for leaves open what happened, as no answer does. */
function need<T>(value: T | undefined): T {
  if (value === undefined) throw new Refused(0);
  return value;
}

const integer = (value: unknown) => need(Number.isSafeInteger(value) ? (value as number) : undefined);
const text = (value: unknown) => need(typeof value === 'string' ? value : undefined);
const optional = (value: unknown) => (typeof value === 'string' && value !== '' ? value : undefined);

function content(body: Record<string, unknown>): ReviewContent {
  return { stars: integer(body.stars), text: text(body.text), signature: text(body.signature), language: body.language === 'pl' ? 'pl' : 'en' };
}

const version = (value: unknown): ReviewVersion => ({ ...content(fields(value)), version: integer(fields(value).version) });

function toPublic(value: unknown): PublicReview {
  const body = fields(value);
  const at = Date.parse(String(body.sent_at));
  const productId = optional(body.product_id);
  const reply = optional(body.reply);
  return { ...content(body), id: text(body.id), verified: body.verified === true, ...(productId && { productId }), ...(Number.isFinite(at) && { sentAt: at }), ...(reply && { reply }) };
}

/** A server or a key without the operation, and a product it does not know. */
const absent = (status?: number) => status === 404 || status === 403;

/** Undefined: there is no reviews part to show. A rejection means they could not be read, never that there are none. */
export async function listReviews(productId: string, sort: ReviewSort, cursor: string): Promise<ReviewPage | undefined> {
  const { post } = await connect();
  let body: Record<string, unknown>;
  try {
    body = fields(await post(`/opinions/products/${encodeURIComponent(productId)}/list`, { sort, cursor, limit: PAGE }));
  } catch (error) {
    if (error instanceof ApiError && absent(error.status)) return undefined;
    throw error;
  }
  const totals = fields(body.totals);
  return {
    count: integer(totals.count),
    ...(Number.isSafeInteger(totals.average_hundredths) && { average: totals.average_hundredths as number }),
    stars: [1, 2, 3, 4, 5].map((n) => integer(totals[`stars_${n}`])),
    items: need(Array.isArray(body.items) ? body.items.map(toPublic) : undefined),
    next: text(body.next_cursor),
  };
}

const mine = (productId: string) => `/opinions/products/${encodeURIComponent(productId)}/mine`;

/** Null: the user has no review of it. Undefined: there is no such operation here. */
export async function getMyReview(productId: string, as: string): Promise<MyReview | null | undefined> {
  let answer: unknown;
  try {
    answer = await send('GET', mine(productId), undefined, as);
  } catch (error) {
    if (error instanceof Refused && absent(error.status)) return undefined;
    throw error;
  }
  if (answer === null) return null;
  const body = fields(answer);
  const sent = body.sent === undefined ? undefined : fields(body.sent);
  const reason = optional(sent?.reason);
  const hiddenReason = optional(body.hidden_reason);
  const reply = optional(body.reply);
  return {
    ...(body.published !== undefined && { published: version(body.published) }),
    ...(sent && { sent: { state: sent.state === 'rejected' ? 'rejected' : 'waiting', ...(reason && { reason }), content: version(sent.content) } }),
    hidden: need(typeof body.hidden === 'boolean' ? body.hidden : undefined),
    ...(hiddenReason && { hiddenReason }),
    verified: body.verified !== false,
    ...(reply && { reply }),
  };
}

/** Not repeatable: each call that arrives is another version and another change of the day. */
export async function saveReview(productId: string, draft: ReviewContent, as: string) {
  const answer = fields(await send('PUT', mine(productId), { review: draft }, as));
  return { state: 'waiting' as const, content: version(answer.content) };
}

export const deleteReview = async (productId: string, as: string) => void (await send('DELETE', mine(productId), undefined, as));

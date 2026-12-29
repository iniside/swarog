/** The customer's returns of an order (`api/shipping`: `OrderReturns`, `ReturnRequest`). */
import { Refused, send } from './account/api';

export const REASONS = ['changed_mind', 'too_small', 'too_large', 'not_as_described', 'damaged', 'wrong_item', 'other'] as const;
export type ReturnReason = (typeof REASONS)[number];
/** With another reason the server takes no line with an extra that is made for the customer (`api/shipping`: `RETURN_ONLY_FAULTY`). */
export const FAULTY: readonly ReturnReason[] = ['damaged', 'wrong_item', 'not_as_described'];

const STATES = ['requested', 'accepted', 'received', 'refund_asked', 'refunded', 'rejected', 'withdrawn', 'closed', 'stopped'] as const;
/** `unknown` is one a newer server has and this page does not. */
export type ReturnState = (typeof STATES)[number] | 'unknown';

export const isOpen = (state: ReturnState) => state === 'requested' || state === 'accepted' || state === 'received' || state === 'refund_asked';

/** The server's cap on the note, in bytes. */
export const NOTE_BYTES = 1000;

export interface ReturnPieces {
  index: number;
  quantity: number;
}

export interface LiveReturn {
  id: string;
  state: ReturnState;
  reason: ReturnReason;
  lines: ReturnPieces[];
  /** Every state it took, the oldest first; `text` is what was written with it. */
  changes: { state: ReturnState; at?: number; text?: string }[];
  /** Set only while the server says that the refund is made. */
  refunded?: number;
  openedByShop: boolean;
}

export interface LiveReturns {
  /** `YYYY-MM-DD`, in UTC to its end; absent while the order is not delivered. */
  lastDay?: string;
  canAsk: boolean;
  /** The server's time of the answer, when it says it. */
  answeredAt?: number;
  /** The pieces that cannot be returned again. */
  held: ReturnPieces[];
  /** The newest first. */
  returns: LiveReturn[];
}

const fields = (value: unknown) => (typeof value === 'object' && value !== null ? value : {}) as Record<string, unknown>;

/** An answer that is not what was asked for leaves open what happened, as no answer does. */
function need<T>(value: T | undefined): T {
  if (value === undefined) throw new Refused(0);
  return value;
}

const list = (value: unknown) => need(Array.isArray(value) ? value.map(fields) : undefined);
const state = (value: unknown): ReturnState => STATES.find((name) => name === value) ?? (need(typeof value === 'string' ? value : undefined), 'unknown');

const pieces = (value: unknown): ReturnPieces[] =>
  list(value).map(({ index, quantity }) => ({ index: need(Number.isSafeInteger(index) ? (index as number) : undefined), quantity: need(Number.isSafeInteger(quantity) ? (quantity as number) : undefined) }));

function toReturn(value: unknown): LiveReturn {
  const body = fields(value);
  return {
    id: need(typeof body.id === 'string' && body.id !== '' ? body.id : undefined),
    state: state(body.state),
    reason: REASONS.find((name) => name === body.reason) ?? 'other',
    lines: pieces(body.lines),
    changes: list(body.changes).map((change) => {
      const at = typeof change.at === 'string' ? Date.parse(change.at) : NaN;
      return {
        state: state(change.state),
        ...(Number.isFinite(at) && { at }),
        ...(typeof change.text === 'string' && change.text !== '' && { text: change.text }),
      };
    }),
    ...(Number.isSafeInteger(body.refunded) && { refunded: body.refunded as number }),
    openedByShop: body.opened_by_shop === true,
  };
}

const orderReturns = (orderId: string) => `/shipping/orders/${encodeURIComponent(orderId)}/returns`;

/** Undefined: there is nothing to show, as for an order without an address and a server without returns. */
export async function getReturns(orderId: string, as: string): Promise<LiveReturns | undefined> {
  let body: Record<string, unknown>;
  let answeredAt: number | undefined;
  try {
    body = fields(
      await send('GET', orderReturns(orderId), undefined, as, (response) => {
        answeredAt = Date.parse(response.headers.get('date') ?? '') || undefined;
      }),
    );
  } catch (error) {
    if (error instanceof Refused && error.status === 404) return undefined;
    throw error;
  }
  return {
    ...(typeof body.last_day === 'string' && /^\d{4}-\d{2}-\d{2}$/.test(body.last_day) && { lastDay: body.last_day }),
    canAsk: body.can_ask === true,
    ...(answeredAt !== undefined && { answeredAt }),
    held: pieces(body.held),
    returns: list(body.returns).map(toReturn),
  };
}

/** Not repeatable: a second call after one that arrived is refused. */
export const askReturn = async (orderId: string, request: { lines: ReturnPieces[]; reason: ReturnReason; note?: string }, as: string) =>
  toReturn(await send('POST', orderReturns(orderId), { request }, as));

export const withdrawReturn = async (returnId: string, as: string) => toReturn(await send('POST', `/shipping/returns/${encodeURIComponent(returnId)}/withdraw`, {}, as));

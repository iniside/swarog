/** The requests of a buyer that a manager approves an order over their limit (`api/store`: `CompanyApproval`). */
import { useRef } from 'react';
import { Refused, send, statusOf } from './account/api';
import type { LocalText } from './catalog';
import { loadCompanies } from './company';
import { COMPANY_NO_ANSWER, COMPANY_NOT_ALLOWED } from './companyPrices';
import { newKey } from './newKey';
import { orderPage, time } from './orders';
import type { OrderLine } from './orders';
import { amount, fields, malformed, present, readLimit, refusalWord } from './quote';
import type { OrderLimit } from './quote';

/** `MAX_APPROVAL_TEXT_BYTES` of `api/store`. */
export const MAX_NOTE_BYTES = 1000;

const STATES = ['waiting', 'changes_wanted', 'approved', 'ordered', 'rejected', 'withdrawn', 'expired'] as const;
export type ApprovalState = (typeof STATES)[number];

/** Takes a new revision. */
export const revisable = (state: ApprovalState) => state === 'waiting' || state === 'changes_wanted';
/** Can be taken back. */
export const withdrawable = (state: ApprovalState) => revisable(state) || state === 'approved';

export interface ApprovalLine {
  productId: string;
  title: string;
  quantity: number;
  /** Gross; `net` is of a piece and `netTotal` of the line. */
  unitPrice: number;
  net: number;
  netTotal: number;
}

/** Everything but `id`, `state` and `createdAt` is of its last `revision`. Amounts are gross unless named net, and the totals have the delivery. */
export interface Approval {
  id: string;
  /** The buyer; they may have left the company since. */
  userId: string;
  state: ApprovalState;
  revision: number;
  currency: string;
  lines: ApprovalLine[];
  productsTotal: number;
  /** Absent when the shop offered none. */
  delivery?: { key: string; names: LocalText; price: number; net?: number };
  total: number;
  netTotal: number;
  /** The buyer's when they sent it. */
  limit?: OrderLimit;
  note?: string;
  createdAt?: number;
  askedAt?: number;
  /** Until when it waits, or an approval is good. */
  expiresAt?: number;
  /** What a manager said about this revision. */
  decision?: { at?: number; comment?: string; /** Told only to those who oversee the company. */ by?: string };
  /** The order made with it. */
  orderId?: string;
}

const text = (value: unknown) => (typeof value === 'string' && value !== '' ? value : undefined);

function needed(value: unknown): string {
  const found = text(value);
  if (found === undefined) throw malformed();
  return found;
}

export function toApproval(value: unknown): Approval {
  const body = fields(value);
  const state = STATES.find((name) => name === body.state);
  if (!state || !Array.isArray(body.lines)) throw malformed();
  const delivery = fields(body.delivery);
  const decision = fields(body.decision);
  return {
    id: needed(body.id),
    userId: needed(body.user_id),
    state,
    revision: amount(body.revision),
    currency: needed(body.currency),
    lines: body.lines.map(fields).map((line) => ({
      productId: needed(line.product_id),
      title: text(line.title) ?? needed(line.product_id),
      quantity: amount(line.quantity),
      unitPrice: amount(line.unit_price),
      net: amount(line.net_price),
      netTotal: amount(line.net_total),
    })),
    productsTotal: amount(body.products_total),
    ...(present(body.delivery) && { delivery: { key: needed(delivery.key), names: fields(delivery.names) as LocalText, price: amount(delivery.price), ...(present(delivery.net_price) && { net: amount(delivery.net_price) }) } }),
    total: amount(body.total),
    netTotal: amount(body.net_total),
    limit: readLimit(body.limit),
    note: text(body.note),
    createdAt: time(body.created_at),
    askedAt: time(body.asked_at),
    expiresAt: time(body.expires_at),
    ...(present(body.decision) && { decision: { at: time(decision.decided_at), comment: text(decision.comment), by: text(decision.decided_by) } }),
    orderId: text(body.order_id),
  };
}

/** Whoever may not buy for the company any more has the choice of companies read again. */
async function call<T>(run: () => Promise<T>): Promise<T> {
  try {
    return await run();
  } catch (error) {
    if (approvalProblem(error) === 'notAllowed') void loadCompanies();
    throw error;
  }
}

const mine = (companyId: string) => `/store/companies/${encodeURIComponent(companyId)}/my-approvals`;
const one = (companyId: string, id: string) => `${mine(companyId)}/${encodeURIComponent(id)}`;

export const listApprovals = (companyId: string, cursor: string, as: string) => call(() => orderPage(`${mine(companyId)}/list`, cursor, as, toApproval));

export const getApproval = (companyId: string, id: string, as: string) => call(async () => toApproval(await send('GET', one(companyId, id), undefined, as)));

/** What a request is about. `total` is what the buyer saw; the rest names the contents. */
export interface Contents {
  lines: OrderLine[];
  method: string | null;
  note: string;
  total: number;
}

const written = ({ lines, method, note, total }: Contents, key: string) => ({ lines, idempotency_key: key, delivery_method: method, shown_total: total, note: note.trim() || undefined });

export const askApproval = (companyId: string, contents: Contents, key: string, as: string) => call(async () => toApproval(await send('POST', mine(companyId), written(contents, key), as)));

/** `seen` is the request as the buyer changes it. */
const seenAs = ({ state, revision }: Approval) => ({ seen_state: state, seen_revision: revision });

export const reviseApproval = (companyId: string, seen: Approval, contents: Contents, key: string, as: string) =>
  call(async () => toApproval(await send('POST', `${one(companyId, seen.id)}/revise`, { ...seenAs(seen), ...written(contents, key) }, as)));

/** Repeatable: one withdrawn already is answered as it is. */
export const withdrawApproval = (companyId: string, seen: Approval, as: string) => call(async () => toApproval(await send('POST', `${one(companyId, seen.id)}/withdraw`, seenAs(seen), as)));

/** The same contents go under the same key, so a repeat after a lost answer makes no second request. */
export function useSendKey() {
  const last = useRef<{ of: string; key: string }>(undefined);
  return {
    of({ lines, method, note }: Contents, revision = 0) {
      const of = JSON.stringify([lines, method, note.trim(), revision]);
      if (last.current?.of !== of) last.current = { of, key: newKey() };
      return last.current.key;
    },
    /** For a key the shop knows with other contents. */
    drop() {
      last.current = undefined;
    },
  };
}

const WORDS = {
  company_approval_not_needed: 'notNeeded',
  company_approvals_full: 'full',
  company_approval_changed: 'changed',
  total_changed: 'totalChanged',
  key_used: 'keyUsed',
  company_vat_unknown: 'vatUnknown',
  [COMPANY_NOT_ALLOWED]: 'notAllowed',
  [COMPANY_NO_ANSWER]: 'noAnswer',
} as const;

/** `absent`: what was asked about is not there, or this server or its key does not have the call. `lost`: nobody knows whether it was done. */
export type ApprovalProblem = (typeof WORDS)[keyof typeof WORDS] | 'note' | 'absent' | 'limited' | 'refused' | 'lost';

export function approvalProblem(error: unknown): ApprovalProblem {
  const status = statusOf(error);
  const reason = error instanceof Refused ? error.reason : '';
  const word = Object.entries(WORDS).find(([name]) => name === refusalWord(reason))?.[1];
  if (word) return word;
  if (status === 403 || status === 404) return 'absent';
  if (status === 429) return 'limited';
  if (status === 0 || status >= 500) return 'lost';
  return status === 400 && /^note\b/.test(reason) ? 'note' : 'refused';
}

export const requestPage = (companyId: string, id: string) => `/account/company/${encodeURIComponent(companyId)}/requests/${encodeURIComponent(id)}`;
export const REQUESTS_PAGE = '/account/company/requests';

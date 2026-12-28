/** The requests for approval of a company as its managers and accountants see them, and what a manager decides (`api/store`: `companyApprovals`, `decideCompanyApproval`). */
import { Refused, send, statusOf } from './account/api';
import { toApproval } from './approvals';
import type { Approval, ApprovalState } from './approvals';
import { COMPANY_NO_ANSWER } from './companyPrices';
import { orderPage } from './orders';
import { amount, fields, refusalWord } from './quote';

export type Verdict = 'approved' | 'changes_wanted' | 'rejected';

const store = (companyId: string) => `/store/companies/${encodeURIComponent(companyId)}`;
const one = (companyId: string, id: string) => `${store(companyId)}/approvals/${encodeURIComponent(id)}`;

/** Those that stand as `state` says; all without it. */
export const listRequests = (companyId: string, state: ApprovalState | undefined, cursor: string, as: string) => orderPage(`${store(companyId)}/approvals/list`, cursor, as, toApproval, state && { state });

export const getRequest = async (companyId: string, id: string, as: string) => toApproval(await send('GET', one(companyId, id), undefined, as));

/** Undefined when this server or its key does not have the call. */
export async function countWaiting(companyId: string, as: string): Promise<number | undefined> {
  try {
    return amount(fields(await send('GET', `${store(companyId)}/waiting-approvals`, undefined, as)).count);
  } catch (error) {
    if (decisionProblem(error) === 'absent') return undefined;
    throw error;
  }
}

/** `seen` is the request as the manager decides about it. Repeatable: the same decision is answered with the request as it is. */
export const decide = async (companyId: string, seen: Approval, verdict: Verdict, comment: string, as: string) =>
  toApproval(await send('POST', `${one(companyId, seen.id)}/decide`, { seen_revision: seen.revision, verdict, comment: comment.trim() || undefined }, as));

/** `shut`: the caller may not do it now. `absent`: there is no such request, or this server or its key does not have the call. `lost`: nobody knows whether it was done. */
export type DecisionProblem = 'changed' | 'shut' | 'own' | 'noAnswer' | 'absent' | 'limited' | 'comment' | 'refused' | 'lost';

const WORDS: Record<string, DecisionProblem> = {
  company_approval_changed: 'changed',
  company_approvals_not_allowed: 'shut',
  company_approval_own: 'own',
  [COMPANY_NO_ANSWER]: 'noAnswer',
};

export function decisionProblem(error: unknown): DecisionProblem {
  const status = statusOf(error);
  const reason = error instanceof Refused ? error.reason : '';
  const word = WORDS[refusalWord(reason) ?? ''];
  if (word) return word;
  if (status === 403 || status === 404) return 'absent';
  if (status === 429) return 'limited';
  if (status === 0 || status >= 500) return 'lost';
  return status === 400 && /^comment\b/.test(reason) ? 'comment' : 'refused';
}

export const companyRequestsPage = (companyId: string) => `/account/company/${encodeURIComponent(companyId)}/requests`;

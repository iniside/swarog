/**
 * For whom the customer buys: themselves, or a company they may buy for (`api/companies`: `myCompanies`).
 * The browser keeps the two ids only, for the account that chose, until it signs out. Names stay in memory.
 */
import { create } from 'zustand';
import { send, statusOf } from './account/api';
import { session, useAccount } from './account/session';
import type { AccountState } from './account/session';
import { useRequestOrder } from './requestOrder';

export const COMPANY_KEY = 'kovan-live-company';

export interface Company {
  id: string;
  name: string;
  taxNumber: string;
}

interface Buying {
  /** The user it is about; empty while nobody is signed in. */
  owner: string;
  companies: Company[];
  read: 'loading' | 'failed' | 'ready';
  /** The id of the chosen company; absent when the customer buys for themselves. */
  chosen?: string;
  /** What changed the choice without the customer: the company went away, or another tab. */
  notice?: 'gone' | 'elsewhere';
}

const NOBODY: Buying = { owner: '', companies: [], read: 'loading' };
export const useBuying = create<Buying>()(() => NOBODY);

function kept(stored: string | null): { userId: string; companyId: string } | undefined {
  try {
    const { userId, companyId } = (JSON.parse(stored ?? 'null') ?? {}) as Record<string, unknown>;
    return typeof userId === 'string' && userId !== '' && typeof companyId === 'string' && companyId !== '' ? { userId, companyId } : undefined;
  } catch {
    return undefined;
  }
}

function readKept() {
  try {
    return kept(localStorage.getItem(COMPANY_KEY));
  } catch {
    return undefined;
  }
}

// Storage can be refused; the choice then lives in memory.
function keep(userId: string, companyId: string | undefined) {
  try {
    if (companyId === undefined) localStorage.removeItem(COMPANY_KEY);
    else localStorage.setItem(COMPANY_KEY, JSON.stringify({ userId, companyId }));
  } catch {
    // Kept in memory only.
  }
}

/** Undefined is "for me". */
export function chooseCompany(companyId: string | undefined) {
  const { owner } = useBuying.getState();
  if (owner === '') return;
  useBuying.setState({ chosen: companyId, notice: undefined });
  keep(owner, companyId);
}

function listed(value: unknown): Company[] {
  const items = (value as { items?: unknown } | null | undefined)?.items;
  if (!Array.isArray(items)) throw new Error('not a list of companies');
  return items.map((item) => {
    const { id, name, tax_number: taxNumber } = (item ?? {}) as Record<string, unknown>;
    if (typeof id !== 'string' || id === '' || typeof name !== 'string') throw new Error('not a company');
    return { id, name, taxNumber: typeof taxNumber === 'string' ? taxNumber : '' };
  });
}

let turn = 0;

/** Reads whom the customer may buy for. A chosen company that is not there any more gives way to "for me". */
export async function loadCompanies(): Promise<void> {
  const { owner, read } = useBuying.getState();
  if (owner === '') return;
  const mine = ++turn;
  if (read === 'failed') useBuying.setState({ read: 'loading' });
  let companies: Company[] | undefined;
  try {
    companies = listed(await send('GET', '/companies/mine', undefined, owner));
  } catch (error) {
    // An older server does not know the call, and a key can lack it: this shop then sells to no company.
    if (statusOf(error) === 404 || statusOf(error) === 403) companies = [];
  }
  if (mine !== turn || useBuying.getState().owner !== owner) return;
  if (!companies) {
    useBuying.setState({ read: 'failed' });
    return;
  }
  const { chosen } = useBuying.getState();
  const gone = chosen !== undefined && !companies.some(({ id }) => id === chosen);
  useBuying.setState({ companies, read: 'ready', ...(gone && { chosen: undefined, notice: 'gone' }) });
  if (gone) keep(owner, undefined);
}

function follow({ status, userId }: AccountState) {
  const { owner } = useBuying.getState();
  if (status === 'signedIn' && owner !== userId) {
    const stored = readKept();
    const chosen = stored?.userId === userId ? stored.companyId : undefined;
    if (stored && chosen === undefined) keep(userId, undefined);
    useBuying.setState({ ...NOBODY, owner: userId, chosen }, true);
    void loadCompanies();
  } else if (status === 'signedOut' || status === 'off') {
    keep('', undefined);
    if (owner !== '') useBuying.setState(NOBODY, true);
  }
}

session.state.subscribe(follow);
follow(session.state.getState());

/** The choice as another tab left it. */
function adopt(stored: ReturnType<typeof kept>) {
  const { owner, chosen, companies } = useBuying.getState();
  if (owner === '' || (stored && stored.userId !== owner) || stored?.companyId === chosen) return;
  useBuying.setState({ chosen: stored?.companyId, notice: 'elsewhere' });
  if (stored && !companies.some(({ id }) => id === stored.companyId)) void loadCompanies();
}

window.addEventListener('storage', (event) => {
  if (event.key === COMPANY_KEY || event.key === null) adopt(kept(event.newValue));
});

// The same for a page the browser kept in memory, which heard nothing while it was away.
window.addEventListener('pageshow', (event) => {
  if (!event.persisted) return;
  adopt(readKept());
  void loadCompanies();
});

// A failed list is not told to a customer who may have no company, so it is read again quietly.
document.addEventListener('visibilitychange', () => {
  if (document.visibilityState === 'visible' && useBuying.getState().read === 'failed') void loadCompanies();
});

/** A company's name, with the tax number when another of them has the same name. */
export const companyLabel = ({ name, taxNumber }: Company, all: Company[]) => (all.filter((one) => one.name === name).length > 1 ? `${name} (${taxNumber})` : name);

/** Whether the pages that order for a company are offered. */
export const useMayOrder = () => useCompany().companies.length > 0;

/** The checkout of a request is for the company of the request, whatever is chosen. */
export function useCompany() {
  const { status, userId } = useAccount();
  const { owner, companies, read, chosen, notice } = useBuying();
  const request = useRequestOrder();
  if (request) {
    const known = status === 'signedIn' && owner === userId;
    return { companies: known ? companies : [], read, companyId: request.companyId, company: known ? companies.find(({ id }) => id === request.companyId) : undefined, unsure: !known };
  }
  // A choice of an account that cannot be told now: nobody knows whose prices to show.
  if (status !== 'signedIn' || owner !== userId) return { companies: [], read: 'loading' as const, unsure: status === 'unreachable' && readKept() !== undefined };
  return { companies, read, notice, companyId: chosen, company: companies.find(({ id }) => id === chosen), unsure: false };
}

/**
 * The companies the customer is in and as what (`api/companies`: `myMemberships`), and what each role may do on
 * the pages; the server decides. Kept in memory only, for the account that is signed in.
 */
import { useEffect, useState } from 'react';
import { create } from 'zustand';
import { send, statusOf } from './account/api';
import { session, useAccount } from './account/session';
import type { AccountState } from './account/session';
import { loadCompanies, useBuying } from './company';
import { fields, malformed, readLimit } from './quote';
import type { OrderLimit } from './quote';

export const ROLES = ['manager', 'buyer', 'accountant'] as const;
export type CompanyRole = (typeof ROLES)[number];

/** Changes the people of the company. */
export const manages = (role: CompanyRole) => role === 'manager';
/** Sees everybody in the company and all its orders. */
export const oversees = (role: CompanyRole) => role === 'manager' || role === 'accountant';
/** Orders for the company. */
export const buys = (role: CompanyRole) => role !== 'accountant';
/** Has a limit when a manager set one. */
export const canHaveLimit = (role: CompanyRole) => role === 'buyer';

export interface Membership {
  id: string;
  name: string;
  taxNumber: string;
  /** The lines of the seat, the empty ones left out. */
  address: string[];
  role: CompanyRole;
  limit?: OrderLimit;
}

interface State {
  /** The user it is about; empty while nobody is signed in. */
  owner: string;
  items: Membership[];
  /** `absent`: this server or its key does not have the call. */
  read: 'idle' | 'loading' | 'failed' | 'absent' | 'ready';
}

const NOBODY: State = { owner: '', items: [], read: 'idle' };
const useStored = create<State>()(() => NOBODY);

export function readRole(value: unknown): CompanyRole {
  const role = ROLES.find((one) => one === value);
  if (!role) throw malformed();
  return role;
}

const text = (value: unknown) => (typeof value === 'string' ? value : '');

function readMembership(value: unknown): Membership {
  const item = fields(value);
  const company = fields(item.company);
  const seat = fields(company.address);
  if (text(company.id) === '' || typeof company.name !== 'string') throw malformed();
  return {
    id: text(company.id),
    name: company.name,
    taxNumber: text(company.tax_number),
    address: [text(seat.line1), text(seat.line2), `${text(seat.postal_code)} ${text(seat.city)}`.trim(), text(seat.country)].filter(Boolean),
    role: readRole(item.role),
    limit: readLimit(item.order_limit),
  };
}

/** The choice in the header offers what the customer may buy for, so it is read again when their roles say otherwise. */
function agreeWithHeader(items: Membership[]) {
  const { read, companies } = useBuying.getState();
  const ids = (list: { id: string }[]) => list.map(({ id }) => id).sort().join();
  if (read === 'ready' && ids(companies) !== ids(items.filter(({ role }) => buys(role)))) void loadCompanies();
}

let turn = 0;

/** Reads them again; what is known stays until there is an answer, and after a failed read. Answers whether this read told them. */
export async function loadMemberships(): Promise<boolean> {
  const { owner, read } = useStored.getState();
  if (owner === '') return false;
  const mine = ++turn;
  if (read !== 'ready') useStored.setState({ read: 'loading' });
  let next: Partial<State>;
  try {
    const { items } = fields(await send('GET', '/companies/memberships', undefined, owner));
    if (!Array.isArray(items)) throw malformed();
    next = { items: items.map(readMembership), read: 'ready' };
  } catch (error) {
    const status = statusOf(error);
    next = status === 404 || status === 403 ? { items: [], read: 'absent' } : read === 'ready' ? {} : { read: 'failed' };
  }
  if (mine !== turn || useStored.getState().owner !== owner) return false;
  useStored.setState(next);
  if (next.read === 'ready') agreeWithHeader(next.items!);
  return next.read === 'ready';
}

/** For a page that only needs to know whether there are any. */
export function wantMemberships() {
  const { read } = useStored.getState();
  if (read === 'idle' || read === 'failed') void loadMemberships();
}

/** As last answered. */
export const membershipOf = (companyId: string) => useStored.getState().items.find(({ id }) => id === companyId);

export const isIn = (companyId: string) => membershipOf(companyId) !== undefined;

/** The page of one company; without it in the address the page shows the one chosen in the header. */
export const companyPage = (companyId: string) => `/account/company?company=${encodeURIComponent(companyId)}`;

function follow({ status, userId }: AccountState) {
  const { owner } = useStored.getState();
  if (status === 'signedIn' && owner !== userId) useStored.setState({ ...NOBODY, owner: userId }, true);
  else if ((status === 'signedOut' || status === 'off') && owner !== '') useStored.setState(NOBODY, true);
}

session.state.subscribe(follow);
follow(session.state.getState());

export function useMemberships(): Pick<State, 'items' | 'read'> {
  const { status, userId } = useAccount();
  const { owner, items, read } = useStored();
  return status === 'signedIn' && owner === userId ? { items, read } : { items: [], read: 'loading' };
}

/**
 * The company if the customer oversees it. `waiting` only until the first answer, so a page is not taken away while
 * the roles are read again; `unsure`: they were not told, and it may be overseen all the same.
 */
export function useOverseen(companyId: string | undefined): { company?: Membership; read: 'waiting' | 'unsure' | 'known' } {
  const { items, read } = useMemberships();
  const [answered, setAnswered] = useState(false);
  const waits = read === 'idle' || read === 'loading';
  useEffect(() => {
    if (!waits) setAnswered(true);
  }, [waits]);
  return { company: items.find(({ id, role }) => id === companyId && oversees(role)), read: waits && !answered ? 'waiting' : read === 'ready' || read === 'absent' ? 'known' : 'unsure' };
}

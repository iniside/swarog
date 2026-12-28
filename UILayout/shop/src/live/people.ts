/** The people of a company, for its managers and accountants, and what a manager changes (`api/companies`: `Buyer`). */
import { useCallback, useEffect, useRef, useState } from 'react';
import { send, statusOf } from './account/api';
import { loadMemberships, readRole } from './memberships';
import type { CompanyRole } from './memberships';
import { fields, malformed, readLimit, refusalWord } from './quote';
import type { OrderLimit } from './quote';

export interface Person {
  userId: string;
  /** The one a manager gave them in the company. */
  name?: string;
  /** The public one of their account. */
  displayName?: string;
  role: CompanyRole;
  /** Milliseconds since the epoch. */
  since: number;
  limit?: OrderLimit;
}

/** `MAX_PERSON_NAME_BYTES` and `MAX_ORDER_LIMIT` of `api/companies`. */
export const MAX_NAME_BYTES = 200;
export const MAX_LIMIT = 1_000_000_000_000;

const written = (value: unknown) => (typeof value === 'string' && value.trim() !== '' ? value.trim() : undefined);

function readPerson(value: unknown): Person {
  const item = fields(value);
  if (typeof item.user_id !== 'string' || item.user_id === '') throw malformed();
  return {
    userId: item.user_id,
    name: written(item.name),
    displayName: written(item.display_name),
    role: readRole(item.role),
    since: Date.parse(String(item.since)),
    limit: readLimit(item.order_limit),
  };
}

const people = (companyId: string) => `/companies/${encodeURIComponent(companyId)}/people`;

export async function listPeople(companyId: string, as: string): Promise<Person[]> {
  const { items } = fields(await send('GET', people(companyId), undefined, as));
  if (!Array.isArray(items)) throw malformed();
  return items.map(readPerson);
}

/** `as` is the manager who makes the change. Each change may be sent again after a lost answer. */
export function changesOf(companyId: string, userId: string, as: string) {
  const person = `${people(companyId)}/${encodeURIComponent(userId)}`;
  return {
    role: (role: CompanyRole) => send('PUT', `${person}/role`, { role }, as),
    /** An empty one takes the name away. */
    name: (name: string) => send('PUT', `${person}/name`, { name }, as),
    limit: (limit: OrderLimit | undefined) => (limit ? send('PUT', `${person}/limit`, { limit }, as) : send('DELETE', `${person}/limit`, undefined, as)),
    remove: () => send('DELETE', person, undefined, as),
  };
}

/** Why a change cannot be made any more, as the page now is. `noCompany` is also a server or a key without the call. */
export type Outdated = 'notManager' | 'ownPerson' | 'noPerson' | 'notBuyer' | 'noCompany';

/** Undefined for a refusal after which the same change may be tried again. */
export function outdatedBy(status: number, reason: string): Outdated | undefined {
  const words: Record<string, Outdated> = { not_a_manager: 'notManager', own_person: 'ownPerson', no_person: 'noPerson', limit_only_for_buyer: 'notBuyer' };
  return words[refusalWord(reason) ?? ''] ?? (status === 404 || status === 403 ? 'noCompany' : undefined);
}

/** What to call each of them, by user id. Those without a name, and those named alike, are told apart by the end of their id. */
export function labelsOf(list: Person[], unnamed: (mark: string) => string): Map<string, string> {
  const own = ({ name, displayName }: Person) => name ?? displayName;
  const key = (label: string) => label.toLowerCase();
  const times = new Map<string, number>();
  for (const label of list.map(own)) if (label) times.set(key(label), (times.get(key(label)) ?? 0) + 1);
  return new Map(
    list.map((person) => {
      const label = own(person);
      const mark = person.userId.slice(-6);
      return [person.userId, !label ? unnamed(mark) : times.get(key(label))! > 1 ? `${label} (${mark})` : label];
    }),
  );
}

interface State {
  /** `stale`: the last read failed, and `people` are those of an earlier one. `shut`: the server does not show them. */
  read: 'loading' | 'failed' | 'shut' | 'stale' | 'ready';
  people: Person[];
}

export type PeopleRead = State & { reload: () => Promise<void> };

/** Everybody in the company as `as` sees them; `role` is what the page takes `as` for. */
export function usePeople(companyId: string, as: string, role: CompanyRole): PeopleRead {
  const [state, setState] = useState<State>({ read: 'loading', people: [] });
  const newest = useRef(0);
  const read = useCallback(async () => {
    const turn = ++newest.current;
    setState((now) => (now.read === 'failed' || now.read === 'shut' ? { read: 'loading', people: [] } : now));
    try {
      const list = await listPeople(companyId, as);
      if (turn !== newest.current) return;
      setState({ read: 'ready', people: list });
      if (list.some((person) => person.userId === as && person.role !== role)) void loadMemberships();
    } catch (error) {
      if (turn !== newest.current) return;
      const status = statusOf(error);
      if (status === 403 || status === 404) {
        // The caller's own place in the company changed: the names go, and their role is read again.
        setState({ read: 'shut', people: [] });
        void loadMemberships();
      } else setState((now) => (now.people.length > 0 ? { ...now, read: 'stale' } : { read: 'failed', people: [] }));
    }
  }, [companyId, as, role]);
  useEffect(() => {
    void read();
    return () => void newest.current++;
  }, [read]);
  return { ...state, reload: read };
}

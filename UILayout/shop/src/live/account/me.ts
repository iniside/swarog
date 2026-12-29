/** Who the signed-in customer is, their sessions and the two steps of deleting the account. */
import { apiKey } from '../client';
import { send, statusOf } from './api';
import { session } from './session';
import type { Deletion, RegisterForm } from './session';

export interface Me {
  /** The sign-in email, for an account with a password. */
  email?: string;
  /** No credential beyond the session this browser holds. */
  guest: boolean;
}

interface Answer {
  identities?: { provider: string; subject: string }[];
}

function meOf({ identities = [] }: Answer): Me {
  return {
    email: identities.find((identity) => identity.provider === 'password')?.subject,
    guest: identities.every((identity) => identity.provider === 'guest'),
  };
}

export const loadMe = async (as?: string) => meOf((await send('GET', '/accounts/me', undefined, as)) as Answer);

/** Sent past `session.authorized`: the session asks while it holds the lock a refresh would wait for. */
async function askGuest(access: string): Promise<boolean | undefined> {
  try {
    const headers = { 'X-Api-Key': await apiKey(), Authorization: `Bearer ${access}` };
    const response = await fetch('/accounts/me', { headers, credentials: 'omit', signal: AbortSignal.timeout(15_000) });
    const answer = response.ok ? ((await response.json()) as Answer) : undefined;
    return Array.isArray(answer?.identities) ? meOf(answer).guest : undefined;
  } catch {
    return undefined;
  }
}

export const register = (form: RegisterForm, refused?: (reason: string) => void) => session.register(form, askGuest, refused);

export interface SessionEntry {
  id: string;
  client_name: string;
  user_agent: string | null;
  ip: string | null;
  created_at: string;
  last_used_at: string;
}

export const listSessions = async () => (await send('GET', '/accounts/sessions')) as SessionEntry[];
export const revokeSession = (id: string) => send('POST', '/accounts/sessions/revoke', { family_id: id });

/** The first step: the ticket, or how the try ended without one. */
export async function beginDelete(): Promise<{ ticket: string } | { outcome: Deletion }> {
  try {
    return { ticket: ((await send('POST', '/accounts/delete/begin', {})) as { ticket: string }).ticket };
  } catch (error) {
    return { outcome: await session.deleteAccount(statusOf(error)) };
  }
}

/** A config that cannot be read is no answer. */
export const deleteAccount = async (ticket: string) => {
  const key = await apiKey().catch(() => undefined);
  return session.deleteAccount(key === undefined ? 0 : { key, ticket });
};

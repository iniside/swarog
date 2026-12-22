/** Who the signed-in customer is, their sessions and the two steps of deleting the account. */
import { apiKey } from '../client';
import { send, statusOf } from './api';
import { session } from './session';
import type { Deletion } from './session';

export interface Me {
  /** The sign-in email, for an account with a password. */
  email?: string;
  /** No credential beyond the session this browser holds. */
  guest: boolean;
}

export async function loadMe(as?: string): Promise<Me> {
  const { identities = [] } = (await send('GET', '/accounts/me', undefined, as)) as { identities?: { provider: string; subject: string }[] };
  return {
    email: identities.find((identity) => identity.provider === 'password')?.subject,
    guest: identities.every((identity) => identity.provider === 'guest'),
  };
}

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

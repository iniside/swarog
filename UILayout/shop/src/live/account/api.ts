/** Operations on the signed-in customer's own data: the storefront key, and the bearer the session adds. */
import { apiKey } from '../client';
import { refusalIn } from '../refusal';
import { session, SessionError } from './session';

/** A status of 0 is a request nobody answered. `reason` is the server's words, for telling which value it refused. */
export class Refused extends Error {
  constructor(readonly status: number, readonly reason = '') {
    super(`the operation answered ${status}`);
    this.name = 'Refused';
  }
}

export const statusOf = (error: unknown) => (error instanceof Refused ? error.status : 0);

/** One operation of a user, whoever asks. */
export type Ask = (method: 'GET' | 'POST', path: string, body?: object) => Promise<unknown>;

export const askAs = (as: string): Ask => (method, path, body) => send(method, path, body, as);

/** Sent past `session.authorized`, for a caller that holds the lock a refresh would wait for and has just refreshed. */
export const askWith = (access: string): Ask => async (method, path, body) => {
  try {
    const headers = { 'X-Api-Key': await apiKey(), Authorization: `Bearer ${access}`, ...(body && { 'Content-Type': 'application/json' }) };
    const response = await fetch(path, { method, headers, body: body && JSON.stringify(body), credentials: 'omit', signal: AbortSignal.timeout(15_000) });
    if (!response.ok) throw new Refused(response.status, await refusalIn(response));
    return await response.json();
  } catch (error) {
    throw error instanceof Refused ? error : new Refused(0);
  }
};

/** This server does not know the operation, or the key may not call it. For a call that never answers so itself. */
export const isAbsent = (error: unknown) => statusOf(error) === 404 || statusOf(error) === 403;

/** `as` is the user the operation is for: once someone else is signed in it is not sent and answers 401. `answered` sees the response's headers. */
export async function send(method: 'GET' | 'POST' | 'PUT' | 'DELETE', path: string, body?: object, as?: string, answered?: (response: Response) => void): Promise<unknown> {
  try {
    const headers: Record<string, string> = { 'X-Api-Key': await apiKey() };
    if (body) headers['Content-Type'] = 'application/json';
    const response = await session.authorized(path, { method, headers, body: body && JSON.stringify(body) }, as);
    answered?.(response);
    if (!response.ok) throw new Refused(response.status, await refusalIn(response));
    return response.status === 204 ? undefined : await response.json();
  } catch (error) {
    if (error instanceof Refused) throw error;
    throw new Refused(error instanceof SessionError ? error.status : 0);
  }
}

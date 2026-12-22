/** Operations on the signed-in customer's own data: the storefront key, and the bearer the session adds. */
import { apiKey } from '../client';
import { session, SessionError } from './session';

/** A status of 0 is a request nobody answered. `reason` is the server's words, for telling which value it refused. */
export class Refused extends Error {
  constructor(readonly status: number, readonly reason = '') {
    super(`the operation answered ${status}`);
    this.name = 'Refused';
  }
}

export const statusOf = (error: unknown) => (error instanceof Refused ? error.status : 0);

/** `as` is the user the operation is for: once someone else is signed in it is not sent and answers 401. `answered` sees the response's headers. */
export async function send(method: 'GET' | 'POST' | 'PUT' | 'DELETE', path: string, body?: object, as?: string, answered?: (response: Response) => void): Promise<unknown> {
  try {
    const headers: Record<string, string> = { 'X-Api-Key': await apiKey() };
    if (body) headers['Content-Type'] = 'application/json';
    const response = await session.authorized(path, { method, headers, body: body && JSON.stringify(body) }, as);
    answered?.(response);
    if (!response.ok) {
      const refusal = (await response.json().catch(() => undefined)) as { err?: unknown } | undefined;
      throw new Refused(response.status, typeof refusal?.err === 'string' ? refusal.err : '');
    }
    return response.status === 204 ? undefined : await response.json();
  } catch (error) {
    if (error instanceof Refused) throw error;
    throw new Refused(error instanceof SessionError ? error.status : 0);
  }
}

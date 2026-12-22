/** Operations on the signed-in customer's own data: the storefront key, and the bearer the session adds. */
import { apiKey } from '../client';
import { session, SessionError } from './session';

/** A status of 0 is a request nobody answered. */
export class Refused extends Error {
  constructor(readonly status: number) {
    super(`the operation answered ${status}`);
    this.name = 'Refused';
  }
}

export const statusOf = (error: unknown) => (error instanceof Refused ? error.status : 0);

export async function send(method: 'GET' | 'POST' | 'PUT' | 'DELETE', path: string, body?: object): Promise<unknown> {
  try {
    const headers: Record<string, string> = { 'X-Api-Key': await apiKey() };
    if (body) headers['Content-Type'] = 'application/json';
    const response = await session.authorized(path, { method, headers, body: body && JSON.stringify(body) });
    if (!response.ok) throw new Refused(response.status);
    return response.status === 204 ? undefined : await response.json();
  } catch (error) {
    if (error instanceof Refused) throw error;
    throw new Refused(error instanceof SessionError ? error.status : 0);
  }
}

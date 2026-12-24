/** The live build's HTTP client: same origin, the browser key from config.json, no bearer. */
import { ApiError } from '../api/error';

const TIMEOUT_MS = 15_000;

function kindOf(status: number): ApiError['kind'] {
  if (status === 404) return 'NotFound';
  if (status === 400) return 'Invalid';
  if (status === 409) return 'Conflict';
  return 'Unavailable';
}

async function requestJson(url: string, init: RequestInit = {}): Promise<unknown> {
  let response: Response;
  try {
    response = await fetch(url, { ...init, credentials: 'omit', signal: AbortSignal.timeout(TIMEOUT_MS) });
  } catch {
    throw new ApiError('Unavailable', `${url} did not answer`);
  }
  if (!response.ok) {
    const refusal = (await response.json().catch(() => undefined)) as { err?: unknown } | null | undefined;
    throw new ApiError(kindOf(response.status), `${url} answered ${response.status}`, response.status, typeof refusal?.err === 'string' ? refusal.err : '');
  }
  try {
    return await response.json();
  } catch {
    throw new ApiError('Unavailable', `${url} did not answer with JSON`);
  }
}

export async function apiKey(): Promise<string> {
  let config: unknown;
  try {
    // Relative to the page, so the app works under any prefix.
    config = await requestJson('config.json');
  } catch (error) {
    // A missing config is a broken deployment, not a missing product.
    throw new ApiError('Unavailable', error instanceof Error ? error.message : 'config.json failed');
  }
  const key = (config as { api_key?: unknown } | null)?.api_key;
  if (typeof key !== 'string' || key === '') throw new ApiError('Unavailable', 'config.json has no api_key');
  return key;
}

export interface Connection {
  get: (path: string) => Promise<unknown>;
  post: (path: string, body: unknown) => Promise<unknown>;
}

export async function connect(): Promise<Connection> {
  const key = await apiKey();
  return {
    get: (path) => requestJson(path, { headers: { 'X-Api-Key': key } }),
    post: (path, body) => requestJson(path, { method: 'POST', headers: { 'Content-Type': 'application/json', 'X-Api-Key': key }, body: JSON.stringify(body) }),
  };
}

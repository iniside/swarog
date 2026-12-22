/**
 * The signed-in customer of this tab. The access token is a variable here and nowhere else; the
 * refresh token is a cookie no script reads (docs/reference/accounts-oidc.md, shop session routes).
 */
import { useStore } from 'zustand';
import { createStore } from 'zustand/vanilla';
import { browserLock } from './lock';

const TIMEOUT_MS = 15_000;
// Short enough that a repeat still arrives inside the server's 30 s reuse grace.
const REFRESH_TIMEOUT_MS = 8_000;
const CHANNEL = 'kovan-session';

/** `off`: this server has no accounts. `unreachable`: it did not say who the visitor is. */
export type Status = 'checking' | 'signedOut' | 'signedIn' | 'off' | 'unreachable';

export interface AccountState {
  status: Status;
  userId: string;
}

/** An answer of 0 is a request nobody answered. */
export class SessionError extends Error {
  constructor(readonly status: number) {
    super(`the session request answered ${status}`);
    this.name = 'SessionError';
  }
}

type Route = 'login' | 'register' | 'guest' | 'refresh' | 'logout';

async function call(route: Route, body: object, timeout = TIMEOUT_MS): Promise<{ status: number; data: unknown }> {
  try {
    const response = await fetch(`/accounts/session/${route}`, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json', 'X-Swarog-Session': '1' },
      body: JSON.stringify(body),
      credentials: 'same-origin',
      signal: AbortSignal.timeout(timeout),
    });
    // A refusal's body only words the message; the status stands without it.
    const data = response.status === 200 ? await response.json() : await response.json().catch(() => undefined);
    return { status: response.status, data };
  } catch {
    return { status: 0, data: undefined };
  }
}

export function createSession() {
  const state = createStore<AccountState>(() => ({ status: 'checking', userId: '' }));
  let token = '';
  let inFlight: Promise<number> | undefined;
  let started = false;
  const channel = typeof BroadcastChannel === 'undefined' ? undefined : new BroadcastChannel(CHANNEL);

  function drop(status: 'signedOut' | 'off') {
    token = '';
    state.setState({ status, userId: '' });
  }

  /** The status an answer stands for: a 200 without a session is a failed answer. */
  function adopt(answer: { status: number; data: unknown }): number {
    if (answer.status !== 200) return answer.status;
    const { user_id: userId, token: access } = (answer.data ?? {}) as { user_id?: unknown; token?: unknown };
    if (typeof userId !== 'string' || userId === '' || typeof access !== 'string' || access === '') return 502;
    token = access;
    state.setState({ status: 'signedIn', userId });
    return 200;
  }

  const rotate = () =>
    browserLock(async () => {
      const ask = () => call('refresh', {}, REFRESH_TIMEOUT_MS);
      let answer = await ask();
      // A lost answer may have rotated the cookie: within the grace the old one gets the same successor, later it ends the session.
      if (answer.status === 0) answer = await ask();
      const status = adopt(answer);
      if (status === 200) return status;
      const wasSignedIn = state.getState().status === 'signedIn';
      // Only these two answers say the session is gone; anything else keeps it.
      if (status === 401) {
        drop('signedOut');
        if (wasSignedIn) channel?.postMessage('out');
      } else if (status === 404) drop('off');
      else if (!wasSignedIn) state.setState({ status: 'unreachable' });
      return status;
    });

  /** Calls within one tab share one refresh. */
  function refresh(): Promise<number> {
    inFlight ??= rotate().finally(() => (inFlight = undefined));
    return inFlight;
  }

  // Another tab signed in or out. The message carries no token: the cookie says who is signed in now.
  if (channel) {
    channel.onmessage = ({ data }) => {
      if (data !== 'in' && data !== 'out') return;
      if (data === 'out' && state.getState().status === 'signedIn') drop('signedOut');
      void rotate();
    };
  }

  return {
    state,

    /** The one quiet refresh of a visit. */
    start(): void {
      if (started) return;
      started = true;
      void refresh();
    },

    retry: () => refresh(),

    /** Answers the route's status; 200 is signed in. `refused` gets the server's words for any other. */
    signIn(route: 'login' | 'register' | 'guest', body: object, refused?: (reason: string) => void): Promise<number> {
      return browserLock(async () => {
        const answer = await call(route, body);
        const status = adopt(answer);
        if (status !== 200) refused?.(String((answer.data as { err?: unknown } | null | undefined)?.err ?? ''));
        if (status === 200) channel?.postMessage('in');
        // A closed registration is a 404 of its own; on the other routes it means there are no accounts.
        else if (status === 404 && route !== 'register') drop('off');
        return status;
      });
    },

    /** Answers the route's status; 204 is signed out, any other keeps the session. */
    signOut(): Promise<number> {
      return browserLock(async () => {
        const { status } = await call('logout', {});
        if (status === 204) {
          drop('signedOut');
          channel?.postMessage('out');
        } else if (status === 404) drop('off');
        return status;
      });
    },

    /** An operation as the signed-in user: a 401 refreshes once and repeats once. */
    async authorized(url: string, init: RequestInit & { headers?: Record<string, string> } = {}): Promise<Response> {
      if (!token) {
        const status = await refresh();
        if (!token) throw new SessionError(status);
      }
      const owner = state.getState().userId;
      const send = async (access: string) => {
        try {
          return await fetch(url, { ...init, headers: { ...init.headers, Authorization: `Bearer ${access}` }, credentials: 'omit', signal: AbortSignal.timeout(TIMEOUT_MS) });
        } catch {
          throw new SessionError(0);
        }
      };
      const used = token;
      const response = await send(used);
      if (response.status !== 401) return response;
      // Another call may have refreshed since this one was sent.
      const status = token === used ? await refresh() : 200;
      // Never repeat a call of one user as another.
      if (status !== 200 || state.getState().userId !== owner) throw new SessionError(status === 200 ? 401 : status);
      return send(token);
    },

    close: () => channel?.close(),
  };
}

export type Session = ReturnType<typeof createSession>;

export const session = createSession();

export const useAccount = () => useStore(session.state);

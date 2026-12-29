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
// A flag only, nothing about the user: a deletion may have happened and this tab was not told.
const DOUBT = 'kovan-delete-unanswered';

/** No answer, or one that leaves open whether the server carried the request out. 503 is said before anything changes. */
export const answerLost = (status: number) => status === 0 || status === 500 || status === 502 || status === 504;

/** `off`: this server has no accounts. `unreachable`: it did not say who the visitor is. */
export type Status = 'checking' | 'signedOut' | 'signedIn' | 'off' | 'unreachable';

/** Why this tab was signed out, for the page it lands on. */
export type Note = 'deleted' | 'deleteUnanswered' | 'passwordUnanswered' | 'registerUnanswered';

export type Deletion = number | 'kept' | 'unknown';

/**
 * How a try at registering ended; 200 is registered and any other number the status of a refusal. `ended`: the session
 * the customer saw is over and nothing was sent. `already`: this user has an account. `absent`: this server registers no
 * guest. The rest follow a lost answer: `kept` is still a guest, `gone` has no session any more and most likely an
 * account, `unsure` could not find out.
 */
export type Registration = number | 'ended' | 'already' | 'absent' | 'kept' | 'gone' | 'unsure';

/** What a guest would leave behind for good; `unread`: nobody could tell. */
export type Stake = 'some' | 'unread';

/**
 * How a sign-in ended: 200 is signed in, any other number the status of a refusal. Nothing was sent after `changed`,
 * another session is here than the page showed, and after a `Stake`, which the guest has to agree to leave first. The
 * rest follow a lost answer to a guest: `kept` is still the guest, `gone` has no session any more, `unsure` could not
 * find out.
 */
export type Login = number | Stake | 'changed' | 'kept' | 'gone' | 'unsure';

export interface RegisterForm {
  email: string;
  password: string;
  /** The public name; a guest keeps theirs. */
  name: string;
  language: string;
}

/** Who the user of this access token is; undefined when nobody could tell. */
export type AskWho = (access: string) => Promise<{ guest: boolean; email?: string } | undefined>;

/** A guest's account turned out to be made by a try nobody had answered: its email, and its password is the one typed then. */
export interface EarlierTry {
  email: string;
}

export interface AccountState {
  status: Status;
  userId: string;
  /** The session this tab is signed in with, as `listSessions` names it. */
  sid?: string;
  note?: Note;
  /** With `registerUnanswered`: the email it was tried with. */
  asked?: string;
  /** This tab has just registered: the customer is told about the mail. */
  registered?: true | 'guest' | EarlierTry;
  /** Grows when the same user got another session: a guest became an account, or the password changed. What is read by person reads again. */
  renewed?: number;
  /** This server has no route for a guest who registers. */
  guestsCannotRegister?: true;
  /** Grows when an email was verified, here or in another tab: a page showing that reads again. */
  verified?: number;
}

/** An answer of 0 is a request nobody answered. */
export class SessionError extends Error {
  constructor(readonly status: number) {
    super(`the session request answered ${status}`);
    this.name = 'SessionError';
  }
}

type Route = 'login' | 'register' | 'guest' | 'guest/register' | 'refresh' | 'logout' | 'password' | 'password/reset-request' | 'password/reset' | 'email/verification';

/** The access token is a JWT; its `sid` claim names the session. */
function sidOf(access: string): string | undefined {
  try {
    const { sid } = JSON.parse(atob(access.split('.')[1]!.replace(/-/g, '+').replace(/_/g, '/'))) as { sid?: unknown };
    return typeof sid === 'string' ? sid : undefined;
  } catch {
    return undefined;
  }
}

async function call(route: Route, body: object, timeout = TIMEOUT_MS, bearer?: string): Promise<{ status: number; data: unknown }> {
  try {
    const response = await fetch(`/accounts/session/${route}`, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json', 'X-Swarog-Session': '1', ...(bearer && { Authorization: `Bearer ${bearer}` }) },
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

const reasonOf = ({ data }: { data: unknown }) => String((data as { err?: unknown } | null | undefined)?.err ?? '');

/** Every refusal by a session route names its status; a server without the route answers 404 with something else. */
const isRefusal = (data: unknown) => typeof (data as { status?: unknown } | null | undefined)?.status === 'string';

export function createSession() {
  const state = createStore<AccountState>(() => ({ status: 'checking', userId: '' }));
  let token = '';
  let inFlight: Promise<number> | undefined;
  let started = false;
  /** A guest whose registration nobody answered for. Kept while they still look like a guest: the server may carry it out later. */
  let unanswered: { userId: string; email: string } | undefined;
  const channel = typeof BroadcastChannel === 'undefined' ? undefined : new BroadcastChannel(CHANNEL);

  // Kept in the browser's storage, so it outlives a reload and every tab knows of it.
  let doubted = false;
  function doubt(now?: boolean): boolean {
    if (now !== undefined) doubted = now;
    try {
      if (now === true) localStorage.setItem(DOUBT, '1');
      else if (now === false) localStorage.removeItem(DOUBT);
      else return localStorage.getItem(DOUBT) !== null;
    } catch {
      // Memory alone then.
    }
    return doubted;
  }

  function drop(status: 'signedOut' | 'off', note?: Note) {
    // However the session is found gone while a deletion is in doubt, the page it lands on says so.
    if (status === 'signedOut' && state.getState().status !== 'signedOut' && doubt()) {
      note ??= 'deleteUnanswered';
      doubt(false);
    }
    const asked = unanswered && unanswered.userId === state.getState().userId ? unanswered.email : undefined;
    if (status === 'signedOut' && asked !== undefined) note ??= 'registerUnanswered';
    unanswered = undefined;
    token = '';
    state.setState({ status, userId: '', sid: undefined, registered: undefined, ...(note && { note, asked: note === 'registerUnanswered' ? asked : undefined }) });
  }

  /** The status an answer stands for: a 200 without a session is a failed answer. */
  function adopt(answer: { status: number; data: unknown }): number {
    if (answer.status !== 200) return answer.status;
    const { user_id: userId, token: access } = (answer.data ?? {}) as { user_id?: unknown; token?: unknown };
    if (typeof userId !== 'string' || userId === '' || typeof access !== 'string' || access === '') return 502;
    token = access;
    // A live session: the account was not deleted.
    doubt(false);
    if (unanswered?.userId !== userId) unanswered = undefined;
    const before = state.getState();
    const sid = sidOf(access);
    state.setState({
      status: 'signedIn',
      userId,
      sid,
      note: undefined,
      asked: undefined,
      ...(before.userId !== userId ? { registered: undefined } : before.sid !== sid && { renewed: (before.renewed ?? 0) + 1 }),
    });
    return 200;
  }

  /** One refresh, for a caller that holds the lock. `note` is kept when the server says the session is gone. */
  async function renew(note?: Note): Promise<number> {
    const ask = () => call('refresh', {}, REFRESH_TIMEOUT_MS);
    let answer = await ask();
    // A lost answer may have rotated the cookie: within the grace the old one gets the same successor, later it ends the session.
    if (answer.status === 0) answer = await ask();
    const status = adopt(answer);
    if (status === 200) return status;
    const wasSignedIn = state.getState().status === 'signedIn';
    // Only these two answers say the session is gone; anything else keeps it.
    if (status === 401) {
      drop('signedOut', note);
      if (wasSignedIn) channel?.postMessage('out');
    } else if (status === 404) drop('off');
    else if (!wasSignedIn) state.setState({ status: 'unreachable' });
    return status;
  }

  const rotate = () => browserLock(() => renew());

  /** A sign-in that needs no session, for a caller that holds the lock. */
  async function enter(route: 'login' | 'register' | 'guest', body: object, refused?: (reason: string) => void): Promise<number> {
    const answer = await call(route, body);
    const status = adopt(answer);
    if (status !== 200) refused?.(reasonOf(answer));
    if (status === 200) {
      state.setState({ registered: route === 'register' || undefined });
      channel?.postMessage('in');
    }
    // A closed registration is a 404 of its own; on the other routes it means there are no accounts.
    else if (status === 404 && route !== 'register') drop('off');
    return status;
  }

  function guestRegistered(earlier?: string): number {
    unanswered = undefined;
    state.setState({ registered: earlier === undefined ? 'guest' : { email: earlier } });
    channel?.postMessage('in');
    return 200;
  }

  /** The signed-in guest registers, for a caller that holds the lock and has just refreshed. */
  async function registerGuest({ email, password, language }: RegisterForm, askWho: AskWho, refused?: (reason: string) => void): Promise<Registration> {
    const { userId } = state.getState();
    // An earlier try without an answer may have gone through.
    const earlier = unanswered?.email;
    if (earlier !== undefined) {
      const who = await askWho(token);
      if (who && !who.guest) return guestRegistered(who.email ?? earlier);
    }
    const answer = await call('guest/register', { email, password, language }, TIMEOUT_MS, token);
    const status = adopt(answer);
    if (status === 200) return guestRegistered();
    if (answerLost(status)) {
      unanswered = { userId, email };
      const renewed = await renew();
      if (renewed === 401) return 'gone';
      const who = renewed === 200 ? await askWho(token) : undefined;
      if (!who) return 'unsure';
      if (who.guest) return 'kept';
      return guestRegistered(earlier !== undefined && who.email?.toLowerCase() !== email.toLowerCase() ? (who.email ?? earlier) : undefined);
    }
    if (status === 404 && !isRefusal(answer.data)) {
      state.setState({ guestsCannotRegister: true });
      return 'absent';
    }
    const reason = reasonOf(answer);
    refused?.(reason);
    const already = status === 409 && reason.startsWith('not a guest');
    if (status === 401 || (already && earlier !== undefined)) {
      const renewed = await renew();
      if (renewed === 401 && earlier !== undefined) return 'gone';
      if (already) return guestRegistered((await askWho(token))?.email ?? earlier);
    }
    return already ? 'already' : status;
  }

  /**
   * For what ends the cookie's login: alone in the browser, so no late refresh with the old cookie
   * clears the new one, and on a fresh session of the same user. A refresh that fails answers its
   * status, and `task` does not run.
   */
  function alone<T>(task: (owner: string) => Promise<T>): Promise<T | number> {
    const owner = state.getState().userId;
    return browserLock(async () => {
      const renewed = await renew();
      if (renewed !== 200) return renewed;
      return state.getState().userId === owner ? task(owner) : 401;
    });
  }

  /** Calls within one tab share one refresh. */
  function refresh(): Promise<number> {
    inFlight ??= rotate().finally(() => (inFlight = undefined));
    return inFlight;
  }

  // Verified: there is no mail left to wait for, so the registration notice goes too.
  const noteVerified = () => state.setState((now) => ({ verified: (now.verified ?? 0) + 1, registered: undefined }));

  // Another tab signed in or out. The message carries no token: the cookie says who is signed in now.
  if (channel) {
    channel.onmessage = ({ data }) => {
      if (data === 'verified') return noteVerified();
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

    /** For a caller that has just refreshed: it replaces whatever session is there. Answers the route's status; 200 is signed in. `refused` gets the server's words for any other. */
    signIn(route: 'login' | 'guest', body: object, refused?: (reason: string) => void): Promise<number> {
      return browserLock(() => enter(route, body, refused));
    },

    /**
     * Signs whoever a refresh says is there in to an account: a visitor, or a guest, who stays the guest they were unless
     * it goes through. While nobody says who is there nothing is sent. `atStake` tells by the access token what a guest
     * would leave; it is absent once they agreed to leave this session.
     */
    login(body: object, atStake?: (access: string) => Promise<Stake | undefined>): Promise<Login> {
      const { userId, sid } = state.getState();
      return browserLock(async () => {
        const renewed = await renew();
        // Without a session there is nothing to lose.
        if (renewed === 401) return enter('login', body);
        if (renewed !== 200) return renewed;
        const now = state.getState();
        if (now.userId !== userId || now.sid !== sid) return 'changed';
        const stake = await atStake?.(token);
        if (stake) return stake;
        const status = await enter('login', body);
        if (!answerLost(status)) return status;
        const after = await renew();
        if (after === 401) return 'gone';
        if (after !== 200) return 'unsure';
        if (state.getState().userId === userId) return 'kept';
        channel?.postMessage('in');
        return 200;
      });
    },

    /**
     * Registers whoever a refresh says is there: a guest keeps their user, and a new one is made only when the refresh
     * says there is no session and the customer was not shown one. While nobody says who is there nothing is sent.
     */
    register(form: RegisterForm, askWho: AskWho, refused?: (reason: string) => void): Promise<Registration> {
      const owner = state.getState().userId;
      return browserLock(async () => {
        const renewed = await renew();
        if (renewed === 200) return owner !== '' && state.getState().userId !== owner ? 'ended' : registerGuest(form, askWho, refused);
        if (renewed !== 401) return renewed;
        if (owner !== '') return state.getState().note === 'registerUnanswered' ? 'gone' : 'ended';
        const { email, password, name, language } = form;
        return enter('register', { email, password, display_name: name, language }, refused);
      });
    },

    /** Answers the route's status; 204 is signed out, any other keeps the session. */
    signOut(): Promise<number> {
      return browserLock(async () => {
        const { status } = await call('logout', {});
        if (status === 204) {
          doubt(false);
          unanswered = undefined;
          drop('signedOut');
          channel?.postMessage('out');
        } else if (status === 404) drop('off');
        return status;
      });
    },

    /**
     * Answers the route's status; 200 is signed in with the new password. It is sent once: without an
     * answer the old session may be dead and the new password may hold, so the tab signs out and says so.
     */
    changePassword(current: string, next: string, refused?: (reason: string) => void): Promise<number> {
      return alone(async () => {
        const answer = await call('password', { current_password: current, new_password: next }, TIMEOUT_MS, token);
        const status = adopt(answer);
        if (status === 200) channel?.postMessage('in');
        else if (answerLost(status)) {
          await call('logout', {});
          drop('signedOut', 'passwordUnanswered');
          channel?.postMessage('out');
        } else {
          refused?.(reasonOf(answer));
          if (status === 401) await renew();
        }
        return status;
      });
    },

    /**
     * The one place that tells how a try at deleting the account ended. `request` erases it against the
     * ticket; a number is the status of a try that ended before there was anything to send. 200 is signed
     * out in every tab. Otherwise the status, or for a lost answer what the refresh after it told: `kept`,
     * the account is still there. While a deletion is in doubt, every way to fail is `unknown`.
     */
    async deleteAccount(request: { key: string; ticket: string } | number): Promise<Deletion> {
      const send = ({ key, ticket }: { key: string; ticket: string }) => alone<Deletion>(async (owner) => {
        doubt(true);
        let status = 0;
        try {
          const headers = { 'Content-Type': 'application/json', 'X-Api-Key': key, Authorization: `Bearer ${token}` };
          const response = await fetch('/accounts/delete', { method: 'POST', headers, body: JSON.stringify({ ticket }), credentials: 'omit', signal: AbortSignal.timeout(TIMEOUT_MS) });
          status = response.status;
        } catch {
          // No answer: the refresh below finds out.
        }
        if (status === 200) {
          // The server refuses the erased user's cookie and clears it; a cookie of another sign-in since is left alone.
          if ((await renew('deleted')) !== 401 && state.getState().userId === owner) {
            drop('signedOut', 'deleted');
            channel?.postMessage('out');
          }
        } else if (status === 0 || status >= 500) return (await renew()) === 200 ? 'kept' : 'unknown';
        else {
          doubt(false);
          if (status === 401) await renew();
        }
        return status;
      });
      const outcome = typeof request === 'number' ? request : await send(request);
      // An earlier deletion may have happened: the doubt is still kept, or this try has just spent it on signing out.
      return outcome !== 200 && (doubt() || state.getState().note === 'deleteUnanswered') ? 'unknown' : outcome;
    },

    clearNote: () => state.setState({ note: undefined, asked: undefined }),

    dismissRegistered: () => state.setState({ registered: undefined }),

    /** Answers the route's status; 202 is taken, whoever the address belongs to. */
    requestReset: async (email: string) => (await call('password/reset-request', { email })).status,

    /**
     * Answers the route's status; 204 is a new password. It signs nobody in and ends every session of
     * that account, so the browser asks who it is still signed in as, also when the answer was lost.
     */
    resetPassword(link: string, next: string): Promise<number> {
      return browserLock(async () => {
        const { status } = await call('password/reset', { token: link, new_password: next });
        if (status === 204 || answerLost(status)) {
          await renew();
          // The other tabs ask too.
          channel?.postMessage('in');
        }
        return status;
      });
    },

    /** Answers the route's status; 204 is verified. It needs no session. */
    async verifyEmail(link: string): Promise<number> {
      const { status } = await call('email/verification', { token: link });
      if (status === 204) {
        noteVerified();
        channel?.postMessage('verified');
      }
      return status;
    },

    /** Asks for the signed-in customer's verification mail; answers the route's status, 202 is taken. */
    async requestVerification(): Promise<number> {
      try {
        const headers = { 'Content-Type': 'application/json', 'X-Swarog-Session': '1' };
        return (await this.authorized('/accounts/session/email/verification-request', { method: 'POST', headers, body: '{}' })).status;
      } catch (error) {
        if (error instanceof SessionError) return error.status;
        throw error;
      }
    },

    /** An operation as the signed-in user: a 401 refreshes once and repeats once. With `as` it is never sent as anyone else. */
    async authorized(url: string, init: RequestInit & { headers?: Record<string, string> } = {}, as?: string): Promise<Response> {
      if (!token) {
        const status = await refresh();
        if (!token) throw new SessionError(status);
      }
      const owner = state.getState().userId;
      if (as !== undefined && owner !== as) throw new SessionError(401);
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

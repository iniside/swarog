/**
 * The product alerts (`api/wishes`). Every call acts for the user it was asked for, and an answer that
 * arrives once someone else is signed in changes nothing and is told to nobody. Stopping by the link
 * of a mail is the one call without a user.
 */
import { useCallback, useEffect, useRef, useState } from 'react';
import { apiKey } from './client';
import { askAs, isAbsent, Refused, send, statusOf } from './account/api';
import type { Ask } from './account/api';
import { session } from './account/session';

export type AlertKind = 'stock' | 'price';

export interface Alert {
  id: string;
  /** One variant, not its family. */
  productId: string;
  kind: AlertKind;
  /** The most the user wants to pay, in minor units of `currency`. */
  target?: number;
  /** What the store asked when a price alert was made. */
  price?: number;
  currency?: string;
}

/** The server's cap of open alerts. */
export const MAX_ALERTS = 50;
const TIMEOUT_MS = 15_000;

function readAlert(value: unknown): Alert {
  const { id, product_id: productId, kind, target, price, currency } = (value ?? {}) as Record<string, unknown>;
  if (typeof id !== 'string' || typeof productId !== 'string' || (kind !== 'stock' && kind !== 'price')) throw new Refused(0);
  return {
    id,
    productId,
    kind,
    ...(typeof target === 'number' && { target }),
    ...(typeof price === 'number' && { price }),
    ...(typeof currency === 'string' && { currency }),
  };
}

export interface Alerts {
  /** `absent`: this server, or this key, has no alerts. */
  status: 'loading' | 'ready' | 'absent' | 'failed';
  /** The open ones, newest first. */
  items: Alert[];
  /** False in a shop that takes none. */
  canAsk: boolean;
}

/** How an ask went. `gone`: the user who asked has left. */
export type Asked = 'done' | 'bought' | 'full' | 'price' | 'closed' | 'failed' | 'gone';

const same = (productId: string, kind: AlertKind) => (alert: Alert) => alert.kind === kind && alert.productId.toLowerCase() === productId.toLowerCase();

const signedIn = (user: string) => session.state.getState().userId === user;

async function readAlerts(ask: Ask): Promise<Alerts> {
  try {
    const { items, can_ask: canAsk } = ((await ask('GET', '/wishes/alerts')) ?? {}) as { items?: unknown; can_ask?: unknown };
    if (!Array.isArray(items)) throw new Refused(0);
    return { status: 'ready', items: items.map(readAlert), canAsk: canAsk === true };
  } catch (error) {
    if (isAbsent(error)) return { status: 'absent', items: [], canAsk: false };
    throw error;
  }
}

export const hasAlerts = async (ask: Ask) => (await readAlerts(ask)).items.length > 0;

/**
 * The alerts of one user. Mount it under a key of the user id: what it holds is that user's alone.
 */
export function useAlerts(user: string) {
  const [held, setHeld] = useState<Alerts>({ status: 'loading', items: [], canAsk: false });
  /** Grows with every read, so an older one's answer is dropped. */
  const turn = useRef(0);
  /** Grows with every ask and stop that went through: a list read before that may not know of it. */
  const writes = useRef(0);

  const read = useCallback(async (): Promise<Alerts | undefined> => {
    const mine = ++turn.current;
    let next: Alerts | undefined;
    let before: number;
    do {
      before = writes.current;
      next = undefined;
      try {
        next = await readAlerts(askAs(user));
      } catch {
        // Told as a failed read below.
      }
    } while (before !== writes.current && mine === turn.current);
    if (mine !== turn.current) return next;
    // A failed re-read leaves what is shown.
    setHeld((now) => next ?? (now.status === 'ready' ? now : { ...now, status: 'failed' }));
    return next;
  }, [user]);

  useEffect(() => {
    void read();
    return () => {
      turn.current += 1;
    };
  }, [read]);

  const reload = useCallback(() => {
    setHeld((now) => ({ ...now, status: 'loading' }));
    void read();
  }, [read]);

  const ask = useCallback(
    async (productId: string, kind: AlertKind, target?: number): Promise<Asked> => {
      try {
        const alert = readAlert(await send('POST', '/wishes/alerts', { product_id: productId, kind, ...(target !== undefined && { target }) }, user));
        if (!signedIn(user)) return 'gone';
        writes.current += 1;
        const replaced = same(productId, kind);
        setHeld((now) => ({ ...now, items: [alert, ...now.items.filter((other) => other.id !== alert.id && !replaced(other))] }));
        return 'done';
      } catch (error) {
        if (!signedIn(user)) return 'gone';
        const status = statusOf(error);
        if (status === 404 || status === 403) {
          setHeld((now) => ({ ...now, canAsk: false }));
          return 'closed';
        }
        if (status !== 409 && status !== 400) return 'failed';
        // The refusal does not say which of its reasons it has; the list does, or shows the alert open already.
        const now = await read();
        if (!signedIn(user)) return 'gone';
        if (!now) return 'failed';
        if (now.items.some((open) => same(productId, kind)(open) && open.target === target)) return 'done';
        if (!now.canAsk) return 'closed';
        if (status === 400) return 'price';
        if (now.items.length >= MAX_ALERTS) return 'full';
        return kind === 'stock' ? 'bought' : 'failed';
      }
    },
    [user, read],
  );

  /** False: it is still open, or its user has left. */
  const stop = useCallback(
    async (id: string): Promise<boolean | 'gone'> => {
      try {
        await send('DELETE', `/wishes/alerts/${encodeURIComponent(id)}`, undefined, user);
      } catch {
        return signedIn(user) ? false : 'gone';
      }
      if (!signedIn(user)) return 'gone';
      writes.current += 1;
      setHeld((now) => ({ ...now, items: now.items.filter((alert) => alert.id !== id) }));
      return true;
    },
    [user],
  );

  return { ...held, ask, stop, reload };
}

export type MyAlerts = ReturnType<typeof useAlerts>;

/**
 * Stops every alert of whoever got the mail with `token`. It needs no session, and the token is in
 * the body alone. Answers the status, 0 for a request nobody answered.
 */
export async function stopByLink(token: string): Promise<number> {
  try {
    const response = await fetch('/wishes/alerts/stop', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json', 'X-Api-Key': await apiKey() },
      body: JSON.stringify({ token }),
      credentials: 'omit',
      referrerPolicy: 'no-referrer',
      signal: AbortSignal.timeout(TIMEOUT_MS),
    });
    return response.status;
  } catch {
    return 0;
  }
}

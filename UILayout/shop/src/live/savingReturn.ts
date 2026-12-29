/**
 * The saving of a payment method somebody came back from the provider with. Its id leaves the address before
 * anything renders and is kept in the session storage of this tab until the provider has told how it ended, so it
 * outlives a reload and the way through sign-in. It is dropped once the user it was asked for is signed out.
 */
import { useCallback, useEffect, useState } from 'react';
import { create } from 'zustand';
import { Refused } from './account/api';
import { session } from './account/session';
import { loadPaymentMethods, PAYMENT_METHODS_PAGE, readSaving } from './paymentMethods';
import type { PaymentMethod } from './paymentMethods';
import { SUBSCRIBE_PAGE } from './subscribing';
import { POLL_MS } from './useOrder';

const PARAMETER = 'payment_saving';
const KEY = 'kovan-live-saving';
const ID = /^[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$/i;

interface Held {
  id?: string;
  owner?: string;
}

const useHeld = create<Held>()(restore);

function restore(): Held {
  try {
    const { id, owner } = (JSON.parse(sessionStorage.getItem(KEY) ?? 'null') ?? {}) as Record<string, unknown>;
    if (typeof id === 'string' && ID.test(id)) return { id, ...(typeof owner === 'string' && { owner }) };
  } catch {
    // Nothing readable is kept.
  }
  return {};
}

function hold(held: Held) {
  useHeld.setState(held, true);
  // Storage can be refused; the id then lives in memory.
  try {
    if (held.id === undefined) sessionStorage.removeItem(KEY);
    else sessionStorage.setItem(KEY, JSON.stringify(held));
  } catch {
    // Kept in memory only.
  }
}

function follow() {
  const { status, userId } = session.state.getState();
  const { id, owner } = useHeld.getState();
  if (id === undefined) return;
  if (owner !== undefined && (status === 'signedOut' || status === 'off' || (status === 'signedIn' && userId !== owner))) hold({});
  else if (status === 'signedIn' && owner === undefined) hold({ id, owner: userId });
}

session.state.subscribe(follow);
follow();

/** Takes the saving out of the address the provider sent the person back to. Call it before the router is made. */
export function takeSavingReturn(): void {
  const query = new URLSearchParams(window.location.search);
  const id = query.get(PARAMETER);
  if (id === null) return;
  query.delete(PARAMETER);
  const rest = query.toString();
  // A person who was subscribing goes on there; anything else in the address leads to the cards.
  const page = window.location.hash.startsWith(`#${SUBSCRIBE_PAGE}`) ? window.location.hash : `#${PAYMENT_METHODS_PAGE}`;
  window.history.replaceState(window.history.state, '', `${window.location.pathname}${rest && `?${rest}`}${page}`);
  if (!ID.test(id)) return;
  hold({ id });
  follow();
}

export type SavingEnd = { kind: 'saved'; method?: PaymentMethod } | { kind: 'declined' | 'ended' | 'gone' };
/** `waiting`: still open after the last question. `unanswered`: the last question got no answer. */
export type SavingNews = SavingEnd | { kind: 'asking' | 'waiting' | 'unanswered' };

/** Asks how the held saving stands until it has ended or the pauses are over; `again` starts over. */
export function useSavingReturn(userId: string): { news?: SavingNews; again: () => void } {
  const { id } = useHeld();
  const [news, setNews] = useState<SavingNews>();
  const [round, setRound] = useState(0);
  const again = useCallback(() => setRound((n) => n + 1), []);
  useEffect(() => {
    if (id === undefined) return;
    let live = true;
    let timer: ReturnType<typeof setTimeout>;
    let tries = 0;
    const end = (how: SavingEnd) => {
      setNews(how);
      if (useHeld.getState().id === id) hold({});
      // What came with it is on the list, or was removed since.
      if (how.kind === 'saved') void loadPaymentMethods();
    };
    const ask = async () => {
      let open: 'waiting' | 'unanswered' = 'unanswered';
      try {
        const { state, method } = await readSaving(id, userId);
        if (!live) return;
        if (state === 'saved') return end({ kind: state, method });
        if (state !== 'open') return end({ kind: state });
        open = 'waiting';
      } catch (error) {
        if (!live) return;
        // Any other 404 is a server without the call, which tells nothing of the saving.
        if (error instanceof Refused && error.status === 404 && error.reason.startsWith('no such saving')) return end({ kind: 'gone' });
      }
      if (tries < POLL_MS.length) timer = setTimeout(() => void ask(), POLL_MS[tries++]);
      else setNews({ kind: open });
    };
    setNews({ kind: 'asking' });
    void ask();
    return () => {
      live = false;
      clearTimeout(timer);
    };
  }, [id, userId, round]);
  return { news, again };
}

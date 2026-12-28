/**
 * The one-time token of a link in a mail. It leaves the address bar and the history before anything renders,
 * and lives in a variable of this tab: never in router state, a message or a log. That of an invitation is also
 * in the tab's session storage (`invitationLink.ts`); no other is stored.
 */
import { useStore } from 'zustand';
import { createStore } from 'zustand/vanilla';

export type Purpose = 'reset' | 'verify' | 'stop-alerts' | 'invitation';

interface Held {
  token?: string;
  /** Grows with every link opened, so a page starts over for a new one. */
  turn: number;
}

export const mailLinks = createStore<Record<Purpose, Held>>(() => ({ reset: { turn: 0 }, verify: { turn: 0 }, 'stop-alerts': { turn: 0 }, invitation: { turn: 0 } }));

/** Takes the token of a mailed link out of the address, replacing the history entry. */
export function takeMailLink(): void {
  const found = /^#\/(reset|verify|stop-alerts|invitation)\/?\?(.*)$/i.exec(window.location.hash);
  if (!found) return;
  const purpose = found[1]!.toLowerCase() as Purpose;
  const token = new URLSearchParams(found[2]).get('token') ?? undefined;
  window.history.replaceState(window.history.state, '', `${window.location.pathname}${window.location.search}#/${purpose}`);
  mailLinks.setState((now) => ({ [purpose]: { token, turn: now[purpose].turn + 1 } }));
}

/**
 * Takes the link the page was opened with, and any pasted into this tab later. Call it before the router
 * is made: listeners run in the order they were added, so the router reads the address already cleaned.
 */
export function watchMailLinks(): () => void {
  takeMailLink();
  window.addEventListener('popstate', takeMailLink);
  window.addEventListener('hashchange', takeMailLink);
  return () => {
    window.removeEventListener('popstate', takeMailLink);
    window.removeEventListener('hashchange', takeMailLink);
  };
}

/** Forgets the link of `turn`; an answer that arrives late leaves a newer one alone. */
export const forgetMailLink = (purpose: Purpose, turn: number) => mailLinks.setState((now) => (now[purpose].turn === turn ? { [purpose]: { turn } } : {}));

export const useMailLink = (purpose: Purpose) => useStore(mailLinks, (state) => state[purpose]);

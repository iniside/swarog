/**
 * The email a guest typed for their last order, to fill in when they register (`account/Register.tsx`). It stays in
 * the browser's storage, since the way over the payment page may end in another tab, and belongs to one session: a guest
 * who registers gets another one, so it goes then, as after a sign-out and with another user.
 */
import { loadMe } from '../account/me';
import { session } from '../account/session';
import type { AccountState } from '../account/session';

export const ORDER_EMAIL_KEY = 'kovan-live-order-email';

interface Note {
  userId: string;
  sid?: string;
  orderId: string;
  email: string;
}

const isOf = (note: Pick<Note, 'userId' | 'sid'>, { status, userId, sid }: AccountState) => status === 'signedIn' && note.userId === userId && note.sid === sid;

function stored(): Note | undefined {
  try {
    const note = JSON.parse(localStorage.getItem(ORDER_EMAIL_KEY) ?? 'null') as Partial<Note> | null;
    return typeof note?.userId === 'string' && typeof note.orderId === 'string' && typeof note.email === 'string' ? (note as Note) : undefined;
  } catch {
    return undefined;
  }
}

/** The email of this guest's order `orderId`, or of their last one; undefined when this browser does not hold it. */
export function orderEmail(orderId?: string): string | undefined {
  const note = stored();
  return note && isOf(note, session.state.getState()) && (orderId === undefined || note.orderId === orderId) ? note.email : undefined;
}

/** Kept for a guest only. A failed read or refused storage keeps nothing. */
export async function keepOrderEmail(orderId: string, email: string, userId: string): Promise<void> {
  const { sid } = session.state.getState();
  try {
    if (!(await loadMe(userId)).guest || !isOf({ userId, sid }, session.state.getState())) return;
    localStorage.setItem(ORDER_EMAIL_KEY, JSON.stringify({ userId, sid, orderId, email: email.trim() } satisfies Note));
  } catch {
    // The field is then left to the customer.
  }
}

function follow(now: AccountState) {
  if (now.status === 'checking' || now.status === 'unreachable') return;
  const note = stored();
  if (note && isOf(note, now) && now.registered === undefined) return;
  try {
    localStorage.removeItem(ORDER_EMAIL_KEY);
  } catch {
    // Nothing is kept there either.
  }
}

session.state.subscribe(follow);
follow(session.state.getState());

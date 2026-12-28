/**
 * The token of an invitation outlives a reload and the way through sign-in, in the session storage of this tab.
 * With it stands the user it was opened or carried to: once they are not signed in any more it is dropped, unless
 * they left to accept with another account.
 */
import { forgetMailLink, mailLinks } from './mailLink';
import { session } from './session';

const KEY = 'kovan-live-invitation';

let owner: string | undefined;
let changingAccount = false;

function store() {
  const { token } = mailLinks.getState().invitation;
  // Storage can be refused; the token then lives in memory.
  try {
    if (token === undefined) sessionStorage.removeItem(KEY);
    else sessionStorage.setItem(KEY, JSON.stringify({ token, owner }));
  } catch {
    // Kept in memory only.
  }
}

function restore() {
  try {
    const held = (JSON.parse(sessionStorage.getItem(KEY) ?? 'null') ?? {}) as Record<string, unknown>;
    if (typeof held.token !== 'string') return;
    if (typeof held.owner === 'string') owner = held.owner;
    mailLinks.setState({ invitation: { token: held.token, turn: 0 } });
  } catch {
    // Nothing readable is kept.
  }
}

function follow() {
  const { status, userId } = session.state.getState();
  const { token, turn } = mailLinks.getState().invitation;
  if (changingAccount || token === undefined) return;
  const left = owner !== undefined && (status === 'signedOut' || status === 'off' || (status === 'signedIn' && userId !== owner));
  if (left) return forgetMailLink('invitation', turn);
  if (status === 'signedIn') owner = userId;
  store();
}

if (mailLinks.getState().invitation.token === undefined) restore();
mailLinks.subscribe((now, before) => {
  if (now.invitation === before.invitation) return;
  owner = undefined;
  store();
  follow();
});
session.state.subscribe(follow);
follow();

/** Signs out to accept with another account: the one sign-out the invitation outlives. */
export async function signOutForAnotherAccount(): Promise<number> {
  changingAccount = true;
  try {
    const status = await session.signOut();
    if (session.state.getState().status === 'signedOut') owner = undefined;
    return status;
  } finally {
    changingAccount = false;
    follow();
  }
}

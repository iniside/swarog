import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { createHashRouter, RouterProvider } from 'react-router';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { json, refuse } from './live-fixtures';

const TOKEN = 'T'.repeat(43);
const LOOK = '/companies/invitations/look';
const ACCEPT = '/companies/invitations/accept';
const word = (reason: string, status: number) => refuse(status, `${reason}: words: with colons`);

/** `accounts` and `companies` as far as one invitation of acme to fay@example.com needs them. */
class Shop {
  user = '';
  verified = new Set(['fay', 'gil']);
  members: Record<string, string> = {};
  usedBy?: string;
  over = false;
  /** Answered instead, by the look and by the accept. */
  refuseLook?: () => Response;
  refuse?: () => Response;
  /** The next accept is carried out and its answer is lost. */
  lose = false;
  /** Looks are answered when this settles. */
  held?: Promise<void>;
  calls: { url: string; init: RequestInit }[] = [];
  count = (url: string) => this.calls.filter((call) => call.url === url).length;

  private accept(token: unknown): Response {
    if (this.refuse) return this.refuse();
    const role = this.members[this.user];
    if (token !== TOKEN || this.over || (this.usedBy && !(this.usedBy === this.user && role))) return word('no_invitation', 404);
    if (!this.verified.has(this.user)) return word('email_not_verified', 403);
    if (this.user !== 'fay') return word('other_email_invited', 403);
    this.usedBy = this.user;
    this.members[this.user] ??= 'buyer';
    return json({ company_id: 'acme', company_name: 'Acme', role: this.members[this.user], joined: role === undefined });
  }

  fetch = async (url: string, init: RequestInit = {}): Promise<Response> => {
    this.calls.push({ url, init });
    const body = (init.body ? JSON.parse(init.body as string) : {}) as Record<string, unknown>;
    if (url === 'config.json') return json({ api_key: 'browser-key' });
    if (url === '/accounts/session/logout') {
      this.user = '';
      return new Response(null, { status: 204 });
    }
    if (url === '/accounts/session/email/verification-request') return new Response(null, { status: 202 });
    if (url === '/accounts/session/register' || url === '/accounts/session/login') this.user = String(body.email).split('@')[0]!;
    if (url.startsWith('/accounts/session/')) return this.user ? json({ user_id: this.user, token: `${this.user}-bearer` }) : json({}, 401);
    if (url === '/accounts/me') return this.user ? json({ identities: [{ provider: 'password', subject: `${this.user}@example.com` }] }) : refuse(401);
    if (url === '/accounts/customer-profile') return json({ contact_email: `${this.user}@example.com`, contact_email_read_only: true, contact_email_verified_at: this.verified.has(this.user) ? '2026-12-22T10:00:00Z' : null });
    if (url === '/companies/mine') return json({ items: [] });
    const role = this.members[this.user];
    if (url === '/companies/memberships') return json({ items: role ? [{ company: { id: 'acme', name: 'Acme', tax_number: '', address: {} }, role }] : [] });
    if (url === LOOK) {
      await this.held;
      return this.refuseLook?.() ?? (body.token !== TOKEN || this.over || this.usedBy ? word('no_invitation', 404) : json({ company_name: 'Acme', role: 'buyer', expires_at: '2027-01-04T10:00:00Z' }));
    }
    if (url === ACCEPT) {
      const answer = this.accept(body.token);
      if (this.lose) {
        this.lose = false;
        throw new TypeError('network');
      }
      return answer;
    }
    return refuse(404);
  };
}

let shop: Shop;
let leave: (() => void) | undefined;

/** The app as `main.tsx` starts it, on a fresh load of `hash`. */
async function load(hash = `#/invitation?token=${TOKEN}`, lang: 'en' | 'pl' = 'en') {
  cleanup();
  leave?.();
  vi.resetModules();
  window.history.replaceState(null, '', `/${hash}`);
  const { watchMailLinks } = await import('../src/live/account/mailLink');
  const { routes } = await import('../src/live/routes');
  const { session } = await import('../src/live/account/session');
  const { useSettings } = await import('../src/state/settings');
  useSettings.setState({ lang });
  const unwatch = watchMailLinks();
  leave = () => {
    unwatch();
    session.close();
  };
  const router = createHashRouter(routes);
  render(<RouterProvider router={router} />);
  return router;
}
const reload = () => load(window.location.hash);

beforeEach(() => {
  shop = new Shop();
  vi.stubGlobal('fetch', shop.fetch);
});
afterEach(() => {
  cleanup();
  leave?.();
  leave = undefined;
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  window.history.replaceState(null, '', '/');
  localStorage.clear();
  sessionStorage.clear();
});

const settle = () => act(() => new Promise((done) => setTimeout(done, 30)));
const heading = (name: string) => screen.findByRole('heading', { level: 1, name });
const press = async (name: string) => {
  const button = await screen.findByRole('button', { name });
  await act(async () => void fireEvent.click(button));
};
const follow = async (name: string) => {
  const link = await within(await screen.findByRole('main')).findByRole('link', { name });
  await act(async () => void fireEvent.click(link));
};
const fill = (label: string, value: string) => fireEvent.change(screen.getByLabelText(label, { selector: 'input' }), { target: { value } });
const kept = () => JSON.stringify({ ...sessionStorage }).includes(TOKEN);
const elsewhere = () => JSON.stringify([{ ...localStorage }, window.history.state, window.location.href]);
const inCompany = () => waitFor(() => expect(window.location.hash).toBe('#/account/company?company=acme'));

it('shows company, role and expiry to one who is not signed in, the token going nowhere but the body of the look', async () => {
  const said = (['log', 'info', 'warn', 'error', 'debug'] as const).map((level) => vi.spyOn(console, level));
  const entries = window.history.length;
  await load();
  expect(window.location.hash).toBe('#/invitation');
  expect(window.history.length).toBe(entries);
  await heading('You are invited to a company');
  screen.getByText('Acme');
  screen.getByText('Buyer');
  screen.getByText(/4 Jan 2027/);
  expect(screen.queryByRole('button', { name: 'Accept the invitation' })).toBeNull();
  const carrying = shop.calls.filter((call) => JSON.stringify(call).includes(TOKEN));
  expect(carrying.map(({ url, init }) => [url, init.body])).toEqual([[LOOK, JSON.stringify({ token: TOKEN })]]);
  expect(kept()).toBe(true);
  expect(elsewhere()).not.toContain(TOKEN);
  expect(JSON.stringify(said.flatMap((spy) => spy.mock.calls))).not.toContain(TOKEN);
});

it('leads through registration and the verified email back, and opens the company', async () => {
  await load(undefined, 'pl');
  await heading('Masz zaproszenie do firmy');
  shop.verified.delete('fay');
  await follow('Załóż konto');
  fill('E-mail', 'fay@example.com');
  fill('Hasło', 'New-password-2');
  await press('Załóż konto');
  await heading('Masz zaproszenie do firmy');
  await screen.findByText('Zanim przyjmiesz zaproszenie, potwierdź swój adres e-mail.');
  await press('Przyjmij zaproszenie');
  await screen.findByText(/^Twoje konto nie ma jeszcze potwierdzonego adresu/);
  expect(kept()).toBe(true);
  // The link of the other mail was opened in another tab.
  shop.verified.add('fay');
  const other = new BroadcastChannel('kovan-session');
  await act(async () => other.postMessage('verified'));
  other.close();
  await waitFor(() => expect(screen.queryByText(/potwierdź swój adres|nie ma jeszcze potwierdzonego/)).toBeNull());
  await press('Przyjmij zaproszenie');
  await inCompany();
  await screen.findByText('Należysz teraz do firmy Acme');
  await screen.findByRole('heading', { level: 1, name: 'Firma' });
  expect(kept()).toBe(false);
});

it('comes back through sign-in, also after a reload on the way', async () => {
  await load();
  await follow('Sign in');
  await reload();
  await heading('Sign in');
  fill('Email', 'fay@example.com');
  fill('Password', 'Old-password-1');
  await press('Sign in');
  // This reload lost where to go back to; the account leads there.
  await follow('Invitation');
  await press('Accept the invitation');
  await inCompany();
});

it('is there after a reload, and gone from the tab once it is used', async () => {
  shop.user = 'fay';
  await load();
  await screen.findByRole('button', { name: 'Accept the invitation' });
  await reload();
  await press('Accept the invitation');
  await inCompany();
  expect(kept()).toBe(false);
  await load('#/invitation');
  await heading('Open the link again');
});

it('says so to one who is in the company already, whose role stays', async () => {
  shop.user = 'fay';
  shop.members.fay = 'accountant';
  await load();
  await press('Accept the invitation');
  await inCompany();
  await screen.findByText('You are in Acme already');
  screen.getByText('Your role stays: Accountant.');
});

it('another address is refused without naming one, and the invitation goes with the change of the account only', async () => {
  shop.user = 'gil';
  await load();
  await press('Accept the invitation');
  await screen.findByText(/^The invitation is for another email address than the one of this account/);
  expect(document.body.textContent).not.toContain('fay');
  await press('Sign out and use another account');
  await screen.findByText(/^To accept, sign in with an account/);
  expect(kept()).toBe(true);
  await follow('Sign in');
  await heading('Sign in');
  fill('Email', 'fay@example.com');
  fill('Password', 'Old-password-1');
  await press('Sign in');
  await press('Accept the invitation');
  await inCompany();
});

it('is dropped by any other sign-out, from loading over loaded to signed out', async () => {
  shop.user = 'fay';
  let answer = () => {};
  shop.held = new Promise<void>((done) => (answer = done));
  await load();
  await screen.findByLabelText('Loading…');
  await act(async () => answer());
  await screen.findByRole('button', { name: 'Accept the invitation' });
  await press('Sign out');
  await heading('Open the link again');
  expect(kept()).toBe(false);
  expect(document.body.textContent).not.toContain('Acme');
});

it.each(['out', 'in'])('is dropped when another tab signs %s, also where this one was reloaded meanwhile', async (how) => {
  shop.user = 'gil';
  await load();
  await screen.findByRole('button', { name: 'Accept the invitation' });
  shop.user = how === 'in' ? 'fay' : '';
  await reload();
  await heading('Open the link again');
  expect(kept()).toBe(false);
});

it('one that is over is told in one text and forgotten', async () => {
  shop.over = true;
  await load();
  await heading('This invitation does not work');
  expect(kept()).toBe(false);
  expect(screen.queryByRole('link', { name: 'Go to my company' })).toBeNull();
});

it('one that ended between the look and the press is over too', async () => {
  shop.user = 'fay';
  await load();
  await screen.findByRole('button', { name: 'Accept the invitation' });
  shop.over = true;
  await press('Accept the invitation');
  await heading('This invitation does not work');
  screen.getByRole('link', { name: 'Go to my company' });
  expect(kept()).toBe(false);
});

it.each([
  ['too_many_companies', 409, /in as many companies as it may be/],
  ['company_full', 409, /as many people as it may have/],
  ['other', 429, 'Too many attempts. Wait a moment and try again.'],
  ['Unavailable', 503, 'The shop did not answer. Try again.'],
  ['other', 403, 'The shop cannot do this now. Try again later.'],
])('refused with %s (%i) says why and stays open', async (reason, status, words) => {
  shop.user = 'fay';
  await load();
  await screen.findByRole('button', { name: 'Accept the invitation' });
  shop.refuse = () => word(reason, status);
  await press('Accept the invitation');
  const said = await screen.findByText(words);
  screen.getByText('The invitation was not accepted');
  expect(document.activeElement!.contains(said)).toBe(true);
  expect(kept()).toBe(true);
  shop.refuse = undefined;
  await press('Accept the invitation');
  await inCompany();
});

it('without an answer does not claim either, and a second press finds the company', async () => {
  shop.user = 'fay';
  await load();
  shop.lose = true;
  await press('Accept the invitation');
  await screen.findByText('We do not know whether the invitation was accepted');
  await press('Accept the invitation');
  await inCompany();
  await screen.findByText('You are in Acme already');
});

it.each([
  [503, 'The shop did not answer. Try again.'],
  [429, 'Too many attempts. Wait a moment and try again.'],
  [404, 'The shop cannot do this now. Try again later.'],
  [403, 'The shop cannot do this now. Try again later.'],
])('a look answered with %i and no word says so and may be tried again', async (status, words) => {
  shop.refuseLook = () => refuse(status);
  await load();
  await screen.findByText('The invitation did not load');
  screen.getByText(words);
  expect(kept()).toBe(true);
  shop.refuseLook = undefined;
  await press('Try again');
  await screen.findByText('Acme');
});

it('a newer link takes the place of an older one in the same tab', async () => {
  shop.over = true;
  await load(`#/invitation?token=${'O'.repeat(43)}`);
  await heading('This invitation does not work');
  shop.over = false;
  await act(async () => void (window.location.hash = `#/invitation?token=${TOKEN}`));
  await screen.findByText('Acme');
  await settle();
  expect(window.location.hash).toBe('#/invitation');
  expect(shop.count(LOOK)).toBe(2);
});

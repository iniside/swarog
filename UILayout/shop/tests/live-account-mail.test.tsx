import { act, cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { createHashRouter, createMemoryRouter, RouterProvider } from 'react-router';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { returnPath } from '../src/live/account/rules';
import type { Session } from '../src/live/account/session';
import { useSettings } from '../src/state/settings';
import { json, refuse, refuseAt } from './live-fixtures';

const TOKEN = 'T'.repeat(43);
const RESET = '/accounts/session/password/reset';
const RESET_REQUEST = '/accounts/session/password/reset-request';
const VERIFY = '/accounts/session/email/verification';
const VERIFY_REQUEST = '/accounts/session/email/verification-request';
const REFRESH = '/accounts/session/refresh';

/** The server as the mail pages see it: one cookie for every tab, which a reset of its user's password kills. */
function accounts({ signedIn = '' } = {}) {
  const server = {
    cookie: signedIn,
    /** Whose password the reset link sets. */
    linkOf: 'ann',
    ended: new Set<string>(),
    verifiedAt: null as string | null,
    calls: [] as { url: string; body: Record<string, unknown> }[],
    /** A status a url answers instead, or 0 for no answer at all. */
    fail: {} as Record<string, number | undefined>,
    /** Holds the answer of a verification until released. */
    hold: undefined as Promise<void> | undefined,
    count: (url: string) => server.calls.filter((c) => c.url === url).length,
    body: (url: string) => server.calls.find((c) => c.url === url)?.body,
  };
  const session = (user: string) => {
    server.cookie = user;
    return json({ user_id: user, token: `${user}-token`, access_expires_in_secs: 900 });
  };
  vi.stubGlobal('fetch', async (url: string, init: RequestInit = {}) => {
    if (url === 'config.json') return json({ api_key: 'browser-key' });
    const body = (init.body ? JSON.parse(init.body as string) : {}) as Record<string, unknown>;
    server.calls.push({ url, body });
    const fail = server.fail[url];
    if (fail === 0) throw new TypeError('timed out');
    if (fail !== undefined) return refuseAt(url, fail);
    if (url === REFRESH) return server.cookie && !server.ended.has(server.cookie) ? session(server.cookie) : json({}, 401);
    if (url === '/accounts/session/register') return session(String(body.email).split('@')[0]!);
    if (url === RESET_REQUEST || url === VERIFY_REQUEST) return new Response(null, { status: 202 });
    if (url === RESET) {
      server.ended.add(server.linkOf);
      return new Response(null, { status: 204 });
    }
    if (url === VERIFY) {
      await server.hold;
      server.verifiedAt = '2026-12-22T10:00:00Z';
      return new Response(null, { status: 204 });
    }
    if (url === '/accounts/customer-profile') {
      return json({ contact_email: 'ann@example.com', contact_email_read_only: true, contact_email_verified_at: server.verifiedAt, first_name: '', last_name: '', phone: '', language: '' });
    }
    return refuse(404);
  });
  return server;
}

const tabs: Session[] = [];
let unwatch: (() => void) | undefined;

async function tab() {
  vi.resetModules();
  const { createSession, session } = await import('../src/live/account/session');
  const made = createSession();
  session.close();
  tabs.push(made);
  return made;
}

/** The app as `main.tsx` starts it: on a fresh load of `hash`, the mailed token is taken first. */
async function load(hash: string, lang: 'en' | 'pl' = 'en') {
  vi.resetModules();
  window.history.replaceState(null, '', `/${hash}`);
  const { watchMailLinks } = await import('../src/live/account/mailLink');
  const { routes } = await import('../src/live/routes');
  const { session } = await import('../src/live/account/session');
  const { useSettings: settings } = await import('../src/state/settings');
  settings.setState({ lang });
  tabs.push(session);
  unwatch?.();
  unwatch = watchMailLinks();
  const router = createHashRouter(routes);
  render(<RouterProvider router={router} />);
  return { router, session };
}

const heading = (name: string) => screen.findByRole('heading', { level: 1, name });
const fill = (label: string, value: string) => fireEvent.change(screen.getByLabelText(label, { selector: 'input' }), { target: { value } });
const press = (name: string) => act(async () => void fireEvent.click(screen.getByRole('button', { name })));
const status = (s: Session) => s.state.getState().status;
const stored = () => JSON.stringify([{ ...localStorage }, { ...sessionStorage }, window.history.state]);

beforeEach(() => {
  localStorage.clear();
  sessionStorage.clear();
});
afterEach(async () => {
  cleanup();
  unwatch?.();
  unwatch = undefined;
  for (const t of tabs.splice(0)) t.close();
  await new Promise((done) => setTimeout(done, 100));
  vi.unstubAllGlobals();
  window.history.replaceState(null, '', '/');
  useSettings.setState({ lang: 'en' });
});

describe('the token of a mailed link', () => {
  it('leaves the address and the history before anything is asked, and is stored and told nowhere', async () => {
    const server = accounts();
    const heard: unknown[] = [];
    const spy = new BroadcastChannel('kovan-session');
    spy.onmessage = (e) => heard.push(e.data);
    const entries = window.history.length;
    await load(`#/reset?token=${TOKEN}`);
    expect(window.location.hash).toBe('#/reset');
    expect(window.history.length).toBe(entries);
    expect(stored()).not.toContain(TOKEN);
    await heading('Set a new password');
    fill('New password', 'New-password-2');
    await press('Set password');
    await heading('Your password is set');
    expect(server.body(RESET)).toEqual({ token: TOKEN, new_password: 'New-password-2' });
    expect(server.calls.filter((c) => JSON.stringify(c).includes(TOKEN)).map((c) => c.url)).toEqual([RESET]);
    expect(stored()).not.toContain(TOKEN);
    expect(JSON.stringify(heard)).not.toContain(TOKEN);
    spy.close();
  });

  it('is taken from a link pasted into an open tab, which starts the page over', async () => {
    accounts();
    await load('#/reset');
    await heading('Open the link again');
    await act(async () => {
      window.location.hash = `#/reset?token=${TOKEN}`;
      await new Promise((done) => setTimeout(done, 20));
    });
    await heading('Set a new password');
    expect(window.location.hash).toBe('#/reset');
  });

  it('is not the page to return to after signing in', () => {
    for (const from of ['/reset', '/verify', '/forgot']) expect(returnPath({ from })).toBe('/account');
  });
});

describe('a link opened while the last one is still being answered', () => {
  it('keeps the newer token', async () => {
    const server = accounts();
    let release = () => {};
    server.hold = new Promise<void>((done) => (release = done));
    await load(`#/verify?token=${TOKEN}`);
    await heading('Verify your email');
    await press('Verify my email');
    await act(async () => {
      window.location.hash = `#/verify?token=${'N'.repeat(43)}`;
      await new Promise((done) => setTimeout(done, 20));
    });
    await act(async () => release());
    await heading('Verify your email');
    server.hold = undefined;
    server.calls.length = 0;
    await press('Verify my email');
    expect(server.body(VERIFY)).toEqual({ token: 'N'.repeat(43) });
  });
});

describe('setting a new password', () => {
  async function page(server = accounts()) {
    await load(`#/reset?token=${TOKEN}`);
    await heading('Set a new password');
    fill('New password', 'New-password-2');
    return server;
  }

  it('keeps the link for another try when the password is refused', async () => {
    const server = await page();
    server.fail[RESET] = 400;
    await press('Set password');
    expect((await screen.findAllByText(/refused this password/)).length).toBeGreaterThan(0);
    server.fail[RESET] = undefined;
    await press('Set password');
    await heading('Your password is set');
  });

  it.each([429, 503])('keeps the link when the server answers %i', async (answer) => {
    const server = await page();
    server.fail[RESET] = answer;
    await press('Set password');
    await screen.findByRole('alert');
    server.fail[RESET] = undefined;
    await press('Set password');
    await heading('Your password is set');
  });

  it('calls a dead link dead and offers a new one', async () => {
    const server = await page();
    server.fail[RESET] = 404;
    await press('Set password');
    await heading('This link no longer works');
    expect(screen.getByRole('link', { name: 'Ask for a new link' }).getAttribute('href')).toBe('#/forgot');
  });

  it.each([0, 502])('says it may have worked when the answer is lost (%i)', async (answer) => {
    const server = await page();
    server.fail[RESET] = answer;
    await press('Set password');
    await heading('We got no answer');
    expect(document.body.textContent).toContain('may already be changed');
    expect(server.count(RESET)).toBe(1);
  });

  it('signs out this tab and the others whose session the new password ended', async () => {
    const server = accounts({ signedIn: 'ann' });
    const elsewhere = await tab();
    elsewhere.start();
    await waitFor(() => expect(status(elsewhere)).toBe('signedIn'));
    await page(server);
    await screen.findByRole('link', { name: 'My account' });
    await press('Set password');
    await heading('Your password is set');
    expect(screen.queryByRole('link', { name: 'My account' })).toBeNull();
    await waitFor(() => expect(status(elsewhere)).toBe('signedOut'));
  });

  it('leaves the session of another account signed in', async () => {
    const server = accounts({ signedIn: 'bob' });
    await page(server);
    await screen.findByRole('link', { name: 'My account' });
    await press('Set password');
    await heading('Your password is set');
    expect(screen.getByRole('link', { name: 'My account' })).toBeTruthy();
  });
});

describe('asking for a reset', () => {
  async function ask(server = accounts()) {
    await load('#/signin');
    fireEvent.click(await screen.findByRole('link', { name: 'Forgot your password?' }));
    await heading('Reset your password');
    fill('Email', 'ann@example.com');
    await press('Send the link');
    return server;
  }

  it('answers with one text that does not say whether the address has an account', async () => {
    const server = await ask();
    await heading('Check your mail');
    expect(document.body.textContent).toContain('If an account exists for that address');
    expect(server.body(RESET_REQUEST)).toEqual({ email: 'ann@example.com' });
    expect(document.activeElement).toBe(screen.getByRole('heading', { level: 1 }));
  });

  it.each([
    [429, 'Too many attempts'],
    [503, 'busy'],
    [0, 'did not answer'],
  ])('has its own words for %i', async (answer, words) => {
    const server = accounts();
    server.fail[RESET_REQUEST] = answer;
    await ask(server);
    expect((await screen.findByRole('alert')).textContent).toContain(words);
  });
});

describe('verifying the email', () => {
  it('waits for a press, needs no session and then tells the result', async () => {
    const server = accounts();
    await load(`#/verify?token=${TOKEN}`);
    await heading('Verify your email');
    expect(window.location.hash).toBe('#/verify');
    expect(server.count(VERIFY)).toBe(0);
    await press('Verify my email');
    await heading('Your email is verified');
    expect(server.body(VERIFY)).toEqual({ token: TOKEN });
  });

  it('keeps the link after a lost answer, and calls a dead one dead', async () => {
    const server = accounts();
    server.fail[VERIFY] = 0;
    await load(`#/verify?token=${TOKEN}`);
    await heading('Verify your email');
    await press('Verify my email');
    expect(screen.getByRole('alert').textContent).toContain('Press the button again');
    server.fail[VERIFY] = 404;
    await press('Verify my email');
    await heading('This link no longer works');
  });

  it('shows the new state on a profile open in another tab', async () => {
    const server = accounts({ signedIn: 'ann' });
    vi.resetModules();
    const { routes } = await import('../src/live/routes');
    const { session } = await import('../src/live/account/session');
    const { useSettings: settings } = await import('../src/state/settings');
    settings.setState({ lang: 'en' });
    tabs.push(session);
    render(<RouterProvider router={createMemoryRouter(routes, { initialEntries: ['/account/profile'] })} />);
    await screen.findByText('ann@example.com is not verified yet.');
    fill('Last name', 'half typed');
    const other = await tab();
    expect(await other.verifyEmail(TOKEN)).toBe(204);
    await screen.findByText('ann@example.com is verified.');
    expect((screen.getByLabelText('Last name') as HTMLInputElement).value).toBe('half typed');
    expect(server.verifiedAt).not.toBeNull();
  });
});

describe('the verification mail on the profile', () => {
  async function profile() {
    const server = accounts({ signedIn: 'ann' });
    await load('#/account/profile');
    await screen.findByRole('button', { name: 'Send the verification mail' });
    return server;
  }

  it.each([
    [undefined, 'If the mail can be sent'],
    [429, 'Too many requests for now'],
    [400, 'cannot send mail to this address'],
    [503, 'busy'],
  ])('says what happened on %s', async (answer, words) => {
    const server = await profile();
    server.fail[VERIFY_REQUEST] = answer;
    await press('Send the verification mail');
    await screen.findByText(new RegExp(words));
    expect(server.body(VERIFY_REQUEST)).toEqual({});
  });

  it('reads the profile again when the address is verified already', async () => {
    const server = await profile();
    server.fail[VERIFY_REQUEST] = 409;
    server.verifiedAt = '2026-12-22T10:00:00Z';
    await press('Send the verification mail');
    await screen.findByText('ann@example.com is verified.');
    expect(screen.queryByRole('button', { name: /verification mail/ })).toBeNull();
  });
});

describe('registration', () => {
  it.each(['pl', 'en'] as const)('sends the language %s and says a mail was sent', async (lang) => {
    const server = accounts();
    await load('#/register', lang);
    const label = lang === 'pl' ? { email: 'E-mail', password: 'Hasło', create: 'Załóż konto', told: 'Konto założone', close: 'Zamknij' } : { email: 'Email', password: 'Password', create: 'Create account', told: 'Your account is created', close: 'Close' };
    fireEvent.change(await screen.findByLabelText(label.email, { selector: 'input' }), { target: { value: 'ann@example.com' } });
    fill(label.password, 'New-password-2');
    await press(label.create);
    await screen.findByText(label.told);
    expect(server.body('/accounts/session/register')).toMatchObject({ language: lang });
    await press(label.close);
    expect(screen.queryByText(label.told)).toBeNull();
  });

  async function registered() {
    accounts();
    const app = await load('#/register');
    fireEvent.change(await screen.findByLabelText('Email', { selector: 'input' }), { target: { value: 'ann@example.com' } });
    fill('Password', 'New-password-2');
    await press('Create account');
    await screen.findByText('Your account is created');
    await waitFor(() => expect(app.router.state.location.pathname).toBe('/account'));
    return app;
  }

  it('drops the notice when the customer leaves the account pages, not while moving within them', async () => {
    const { router } = await registered();
    await act(() => router.navigate('/account/profile'));
    expect(screen.getByText('Your account is created')).toBeTruthy();
    await act(() => router.navigate('/products'));
    expect(screen.queryByText('Your account is created')).toBeNull();
  });

  it('drops the notice once the email is verified', async () => {
    const { session } = await registered();
    await act(async () => void (await session.verifyEmail(TOKEN)));
    expect(screen.queryByText('Your account is created')).toBeNull();
  });
});

import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { createMemoryRouter, RouterProvider } from 'react-router';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { LEASE_MS } from '../src/live/account/lock';
import { passwordRules, returnPath } from '../src/live/account/rules';
import type { Session } from '../src/live/account/session';
import { useSettings } from '../src/state/settings';
import { card, json, refuse } from './live-fixtures';

/**
 * One browser in front of a server: the cookie is shared by every tab. A refresh or a sign-in sets
 * it when its answer arrives.
 */
function browser() {
  const server = {
    cookie: '' as string,
    calls: [] as { url: string; init: RequestInit }[],
    /** Access tokens the operations accept. */
    valid: new Set<string>(),
    issued: 0,
    /** A status each session route answers instead, or 0 for no answer at all. */
    fail: {} as Record<string, number | undefined>,
    /** How many refreshes are carried out with their answer lost on the way back. */
    lost: 0,
    /** The server's words beside a failed status. */
    words: '',
    /** Holds an answer of a route until released. */
    hold: {} as Record<string, Promise<void> | undefined>,
    count: (route: string) => server.calls.filter((c) => c.url === `/accounts/session/${route}`).length,
    expire: () => server.valid.clear(),
  };
  const session = (user: string) => {
    server.issued += 1;
    const token = `${user}-${server.issued}`;
    server.valid.add(token);
    return { user, answer: json({ user_id: user, token, access_expires_in_secs: 900 }) };
  };
  vi.stubGlobal('fetch', async (url: string, init: RequestInit = {}) => {
    server.calls.push({ url, init });
    if (url === 'config.json') return json({ api_key: 'browser-key' });
    if (url === '/store/families/list') return json({ items: [card('a')], next_cursor: '' });
    if (url === '/accounts/customer-profile') {
      const token = (init.headers as Record<string, string>).Authorization!.slice('Bearer '.length);
      if (!server.valid.has(token)) return refuse(401);
      return json({ contact_email: `${token.split('-')[0]}@example.com`, first_name: '', last_name: '' });
    }
    if (url === '/accounts/me') return json({ identities: [{ provider: 'password', subject: 'ann@example.com' }] });
    const route = url.replace('/accounts/session/', '');
    // The cookie the request carries is the one held when it is sent.
    const sent = server.cookie;
    await server.hold[route];
    const fail = server.fail[route];
    if (fail === 0) throw new TypeError('timed out');
    if (fail !== undefined) return json({ err: server.words }, fail);
    if (route === 'refresh' && server.lost > 0) {
      server.lost -= 1;
      throw new TypeError('timed out');
    }
    if (route === 'logout') {
      server.cookie = '';
      return new Response(null, { status: 204 });
    }
    if (route === 'refresh') {
      if (!sent) return json({}, 401);
      const next = session(sent);
      server.cookie = next.user;
      return next.answer;
    }
    const { email } = JSON.parse(init.body as string) as { email: string };
    const next = session(email.split('@')[0]!);
    server.cookie = next.user;
    return next.answer;
  });
  return server;
}

const tabs: Session[] = [];
/** A tab is its own copy of the module; loading again is a reload. */
async function tab() {
  vi.resetModules();
  const { createSession, session } = await import('../src/live/account/session');
  const made = createSession();
  // The module's own instance is not this tab's: it must not listen.
  session.close();
  tabs.push(made);
  return made;
}
const status = (s: Session) => s.state.getState().status;

beforeEach(() => localStorage.clear());
afterEach(async () => {
  cleanup();
  for (const t of tabs.splice(0)) t.close();
  // A refresh a message asked for may still be waiting for the lock: let it end against this server.
  await new Promise((done) => setTimeout(done, 200));
  vi.unstubAllGlobals();
  useSettings.setState({ lang: 'en' });
});

describe('the session', () => {
  it('sends the fixed header and same-origin credentials, and keeps no token in storage', async () => {
    const server = browser();
    const one = await tab();
    expect(await one.signIn('login', { email: 'ann@example.com', password: 'x' })).toBe(200);
    const login = server.calls.find((c) => c.url === '/accounts/session/login')!;
    expect(login.init).toMatchObject({ method: 'POST', credentials: 'same-origin' });
    expect(login.init.headers).toEqual({ 'Content-Type': 'application/json', 'X-Swarog-Session': '1' });
    expect(JSON.stringify({ ...localStorage, ...sessionStorage })).not.toContain('ann-1');
  });

  it('refreshes once on 401 and repeats the operation once', async () => {
    const server = browser();
    const one = await tab();
    await one.signIn('login', { email: 'ann@example.com', password: 'x' });
    server.expire();
    const [a, b] = await Promise.all([one.authorized('/accounts/customer-profile'), one.authorized('/accounts/customer-profile')]);
    expect([a.status, b.status]).toEqual([200, 200]);
    expect(server.count('refresh')).toBe(1);
    expect(server.calls.filter((c) => c.url === '/accounts/customer-profile')).toHaveLength(4);
  });

  it('signs out only when the refresh itself says 401', async () => {
    const server = browser();
    const one = await tab();
    await one.signIn('login', { email: 'ann@example.com', password: 'x' });
    server.expire();
    server.cookie = '';
    await expect(one.authorized('/accounts/customer-profile')).rejects.toMatchObject({ status: 401 });
    expect(status(one)).toBe('signedOut');
  });

  it.each([429, 503, 0])('keeps the session when refresh answers %i', async (answer) => {
    const server = browser();
    const one = await tab();
    await one.signIn('login', { email: 'ann@example.com', password: 'x' });
    server.expire();
    server.fail.refresh = answer;
    await expect(one.authorized('/accounts/customer-profile')).rejects.toMatchObject({ status: answer });
    expect(status(one)).toBe('signedIn');
    server.fail.refresh = undefined;
    expect((await one.authorized('/accounts/customer-profile')).status).toBe(200);
  });

  it('repeats a refresh whose answer was lost, once, and no other', async () => {
    const server = browser();
    server.cookie = 'ann';
    server.lost = 1;
    const one = await tab();
    one.start();
    await waitFor(() => expect(status(one)).toBe('signedIn'));
    expect(server.count('refresh')).toBe(2);
    server.lost = 5;
    expect(await one.retry()).toBe(0);
    expect(server.count('refresh')).toBe(4);
    server.fail.refresh = 503;
    expect(await one.retry()).toBe(503);
    expect(server.count('refresh')).toBe(5);
  });

  it('never repeats a call of one user as another', async () => {
    const server = browser();
    const one = await tab();
    await one.signIn('login', { email: 'ann@example.com', password: 'x' });
    server.expire();
    server.cookie = 'bob';
    await expect(one.authorized('/accounts/customer-profile')).rejects.toMatchObject({ status: 401 });
    expect(server.calls.filter((c) => c.url === '/accounts/customer-profile')).toHaveLength(1);
  });

  it('is signed in again after a reload, from the cookie alone', async () => {
    const server = browser();
    await (await tab()).signIn('login', { email: 'ann@example.com', password: 'x' });
    const again = await tab();
    again.start();
    again.start();
    await waitFor(() => expect(status(again)).toBe('signedIn'));
    expect(server.count('refresh')).toBe(1);
  });

  it('follows a sign-in and a sign-out of another tab without being told a token', async () => {
    const server = browser();
    const heard: unknown[] = [];
    const spy = new BroadcastChannel('kovan-session');
    spy.onmessage = (e) => heard.push(e.data);
    const one = await tab();
    const two = await tab();
    await one.signIn('login', { email: 'ann@example.com', password: 'x' });
    await waitFor(() => expect(two.state.getState()).toEqual({ status: 'signedIn', userId: 'ann' }));
    await one.signOut();
    await waitFor(() => expect(status(two)).toBe('signedOut'));
    expect(server.cookie).toBe('');
    expect(heard).toEqual(['in', 'out']);
    spy.close();
  });

  const locks: [string, () => void][] = [
    ['without Web Locks', () => {}],
    [
      'with Web Locks',
      () => {
        let chain: Promise<unknown> = Promise.resolve();
        vi.stubGlobal('navigator', {
          locks: {
            request: (_name: string, task: () => Promise<unknown>) => {
              const run = chain.then(task);
              chain = run.catch(() => {});
              return run;
            },
          },
        });
      },
    ],
  ];
  it.each(locks)('keeps a late refresh of one tab from overwriting a sign-in in another, %s', async (_name, install) => {
    install();
    const server = browser();
    server.cookie = 'ann';
    let release = () => {};
    server.hold.refresh = new Promise<void>((done) => (release = done));
    const one = await tab();
    const two = await tab();
    one.start();
    await waitFor(() => expect(server.count('refresh')).toBe(1));
    const signedIn = two.signIn('login', { email: 'bob@example.com', password: 'x' });
    await new Promise((done) => setTimeout(done, 100));
    expect(server.count('login')).toBe(0);
    server.hold.refresh = undefined;
    release();
    expect(await signedIn).toBe(200);
    expect(server.cookie).toBe('bob');
    await waitFor(() => expect(one.state.getState()).toEqual({ status: 'signedIn', userId: 'bob' }));
  });

  it.each([
    ['has no end', { owner: 'x' }],
    ['has an end that is no number', { owner: 'x', until: 'soon' }],
    ['ends further ahead than a lease, as after the clock was set back', { owner: 'x', until: Date.now() + 3_600_000 }],
  ])('does not wait for a lease that %s', async (_name, held) => {
    browser();
    localStorage.setItem('kovan-session-lock', JSON.stringify(held));
    expect(await (await tab()).signIn('login', { email: 'ann@example.com', password: 'x' })).toBe(200);
  });

  it('takes over the lease of a tab that died', async () => {
    browser();
    localStorage.setItem('kovan-session-lock', JSON.stringify({ owner: 'dead', until: Date.now() - LEASE_MS }));
    expect(await (await tab()).signIn('login', { email: 'ann@example.com', password: 'x' })).toBe(200);
    expect(localStorage.getItem('kovan-session-lock')).toBeNull();
  });
});

/** The app as one freshly loaded tab. */
async function open(path: string) {
  vi.resetModules();
  const { routes } = await import('../src/live/routes');
  const { session } = await import('../src/live/account/session');
  const { useSettings: settings } = await import('../src/state/settings');
  settings.setState({ lang: 'en' });
  tabs.push(session);
  const router = createMemoryRouter(routes, { initialEntries: [path] });
  render(<RouterProvider router={router} />);
  return router;
}
const heading = (name: string) => screen.findByRole('heading', { level: 1, name });
const header = () => within(screen.getByRole('banner'));
const fill = (label: string, value: string) => fireEvent.change(screen.getByLabelText(label), { target: { value } });
const submit = () => fireEvent.click(within(screen.getByRole('main')).getByRole('button', { name: /^(Sign in|Create account)$/ }));

describe('the account pages', () => {
  it('asks a signed-out visitor to sign in and returns to the page asked for', async () => {
    const server = browser();
    const router = await open('/account?tab=1');
    await heading('Sign in');
    expect(screen.queryByRole('alert')).toBeNull();
    expect(server.count('refresh')).toBe(1);
    submit();
    expect(document.activeElement).toBe(screen.getByLabelText('Email'));
    expect(screen.getByText('Enter your password.')).toBeTruthy();
    fill('Email', 'ann@example.com');
    fill('Password', 'x');
    expect(screen.getByLabelText('Password').getAttribute('autocomplete')).toBe('current-password');
    submit();
    await heading('Your account');
    expect(await screen.findByText('Signed in as ann@example.com')).toBeTruthy();
    expect(router.state.location.pathname + router.state.location.search).toBe('/account?tab=1');
    expect(header().getByRole('link', { name: 'My account' })).toBeTruthy();
    await act(async () => void fireEvent.click(header().getByRole('button', { name: 'Sign out' })));
    await heading('Sign in');
    expect(server.cookie).toBe('');
  });

  it('answers an unknown email and a wrong password with one text, announced and focused', async () => {
    const server = browser();
    await open('/signin');
    await heading('Sign in');
    server.fail.login = 401;
    fill('Email', 'ann@example.com');
    fill('Password', 'x');
    submit();
    const alert = await screen.findByRole('alert');
    expect(alert.textContent).toContain('The email or password does not match an account.');
    expect(alert.parentElement).toBe(document.activeElement);
  });

  it('says a taken email on registration, and hints the password rule without blocking', async () => {
    const server = browser();
    await open('/register');
    await heading('Create an account');
    server.fail.register = 409;
    fill('Email', 'ann@example.com');
    fill('Password', 'short');
    submit();
    expect((await screen.findByRole('alert')).textContent).toContain('already exists');
    expect(server.count('register')).toBe(1);
    server.fail.register = 404;
    submit();
    await waitFor(() => expect(screen.getByRole('alert').textContent).toContain('Registration is closed'));
    // A closed registration leaves sign-in available.
    expect(header().getByRole('link', { name: 'Sign in' })).toBeTruthy();
  });

  it('signs in an address without a dot, which registration refuses', async () => {
    const server = browser();
    await open('/register');
    await heading('Create an account');
    fill('Email', 'ann@localhost');
    fill('Password', 'Abcdefgh12');
    submit();
    expect(screen.getByText(/Check for a missing @ or dot/)).toBeTruthy();
    expect(server.count('register')).toBe(0);
    fireEvent.click(within(screen.getByRole('main')).getByRole('link', { name: 'Sign in' }));
    await heading('Sign in');
    fill('Email', 'ann@localhost');
    fill('Password', 'x');
    submit();
    await heading('Your account');
  });

  it('tells a public name with no free handle from a taken email', async () => {
    const server = browser();
    await open('/register');
    await heading('Create an account');
    server.fail.register = 409;
    server.words = 'display name has no free handle';
    fill('Email', 'ann@example.com');
    fill('Password', 'Abcdefgh12');
    submit();
    expect((await screen.findByRole('alert')).textContent).toContain('That public name is not available');
    server.words = 'email already registered';
    submit();
    await waitFor(() => expect(screen.getByRole('alert').textContent).toContain('already exists'));
  });

  it.each([429, 503, 0])('offers a retry, not a sign-out, when the first refresh answers %i; the catalogue works', async (answer) => {
    const server = browser();
    server.cookie = 'ann';
    server.fail.refresh = answer;
    await open('/products');
    expect(await screen.findByRole('article')).toBeTruthy();
    const retry = await header().findByRole('button', { name: 'Try again' });
    expect(header().queryByRole('link', { name: 'Sign in' })).toBeNull();
    server.fail.refresh = undefined;
    fireEvent.click(retry);
    expect(await header().findByRole('link', { name: 'My account' })).toBeTruthy();
  });

  it('hides the sign-in link where accounts are switched off', async () => {
    const server = browser();
    server.fail.refresh = 404;
    await open('/products');
    expect(await screen.findByRole('article')).toBeTruthy();
    await waitFor(() => expect(server.count('refresh')).toBe(1));
    await act(async () => {});
    expect(header().queryByRole('link', { name: 'Sign in' })).toBeNull();
    expect(header().queryByRole('button', { name: 'Try again' })).toBeNull();
    // Catalogue calls stay as they were: the key, no cookie.
    expect(server.calls.find((c) => c.url === '/store/families/list')!.init.credentials).toBe('omit');
  });
});

describe('the rules', () => {
  it('returns only to a page of the app', () => {
    expect(returnPath({ from: '/product/a?x=1' })).toBe('/product/a?x=1');
    for (const from of [undefined, 'https://evil.example', '//evil.example', '/\\evil.example', '/signin', '/register?a', 5]) expect(returnPath({ from })).toBe('/account');
  });

  it('hints the server password rule', () => {
    expect(passwordRules('Abcdefgh12', 'a@b.pl')).toEqual({ length: true, cases: true, digit: true, notEmail: true });
    expect(passwordRules('Ann@Example.com', 'ann@example.com').notEmail).toBe(false);
    expect(passwordRules('Ąćęłóśźżabc', 'a@b.pl')).toEqual({ length: true, cases: true, digit: false, notEmail: true });
  });
});

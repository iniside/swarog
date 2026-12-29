import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { createMemoryRouter, RouterProvider } from 'react-router';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { json, refuse, refuseAt } from './live-fixtures';

const REGISTER = '/accounts/session/register';
const GUEST_REGISTER = '/accounts/session/guest/register';
const REFRESH = '/accounts/session/refresh';
const PASSWORD = 'Abcdefgh12';

/** `before`: the request never arrived. `after`: it was carried out and only its body was lost. `cookieToo`: the new cookie as well. */
type Loss = 'before' | 'after' | 'cookieToo';

/** accounts as the shop's pages see it, with one signed-in guest. */
function accounts() {
  let minted = 0;
  const server = {
    guest: true,
    email: 'visit@example.com',
    cookie: '',
    /** The user of each live session. */
    sessions: new Map<string, string>(),
    calls: [] as { url: string; init: RequestInit }[],
    /** How a url answers instead; a status of 0 is no answer. */
    fail: {} as Record<string, (() => Response) | 0 | undefined>,
    lose: undefined as Loss | undefined,
    orderState: 'paid',
    count: (url: string) => server.calls.filter((call) => call.url === url).length,
    open(user = 'guest-1') {
      const sid = `sid-${(minted += 1)}`;
      server.sessions.set(sid, user);
      return (server.cookie = sid);
    },
    /** What registering does to the guest. */
    promote(email: string) {
      server.guest = false;
      server.email = email;
      server.sessions.clear();
      server.open();
    },
  };
  const signedIn = () => json({ user_id: server.sessions.get(server.cookie), token: `h.${btoa(JSON.stringify({ sid: server.cookie }))}.s`, access_expires_in_secs: 900 });
  server.open();
  vi.stubGlobal('fetch', async (url: string, init: RequestInit = {}) => {
    server.calls.push({ url, init });
    // Answers take a moment, as real ones do: a form taken off while one is read has to show.
    await new Promise((done) => setTimeout(done, 5));
    if (url === 'config.json') return json({ api_key: 'browser-key' });
    const fail = server.fail[url];
    if (fail === 0) throw new TypeError('timed out');
    if (fail) return fail();
    const body = init.body ? (JSON.parse(init.body as string) as Record<string, string>) : {};
    if (url === REFRESH) return server.sessions.has(server.cookie) ? signedIn() : refuseAt(url, 401, 'not signed in');
    if (url === '/accounts/session/logout') {
      server.sessions.delete(server.cookie);
      return new Response(null, { status: 204 });
    }
    if (url === REGISTER || url === '/accounts/session/login') {
      server.open('ann');
      return signedIn();
    }
    const token = (init.headers as Record<string, string>).Authorization?.split('.')[1];
    const user = token && server.sessions.get((JSON.parse(atob(token)) as { sid: string }).sid);
    if (!user) return refuseAt(url, 401, 'not signed in');
    const guest = user === 'guest-1' && server.guest;
    if (url === GUEST_REGISTER) {
      const { lose } = server;
      server.lose = undefined;
      if (lose === 'before') throw new TypeError('timed out');
      if (!guest) return refuseAt(url, 409, 'not a guest any more');
      server.promote(body.email!);
      if (lose === 'cookieToo') server.cookie = 'an old one';
      if (lose) throw new TypeError('timed out');
      return signedIn();
    }
    if (url === '/accounts/session/password') {
      server.sessions.clear();
      server.open(user);
      return signedIn();
    }
    if (url === '/accounts/me') return json({ identities: [guest ? { provider: 'guest', subject: 's' } : { provider: 'password', subject: server.email }] });
    if (url === '/accounts/customer-profile') return json({ contact_email: server.email, contact_email_read_only: !guest, contact_email_verified_at: null, first_name: 'Ann', last_name: '', phone: '', language: guest ? '' : 'en' });
    if (url === '/shipping/addresses') return json([]);
    if (url === '/store/orders/o1') {
      return json({ id: 'o1', number: 'N-1', state: server.orderState, total: 1000, currency: 'EUR', lines: [{ product_id: 'a', title: 'Knife', quantity: 1, unit_price: 1000 }], lines_total: 1000, created_at: '2026-12-01T10:00:00Z', paid_at: '2026-12-01T10:01:00Z' });
    }
    if (url === '/loyalty/orders/o1') return json({ points: { points: 10, taken_back: 0, usable: true, days_after_delivery: 0 } });
    if (url === '/loyalty/mine') return json({ standing: { balance: 10, waiting: [], days_after_delivery: 0, levels: [{ name: { pl: 'Start', en: 'Start' }, from_points: 0, points_per_100_zl: 100 }], level: 0, year_points: 10 } });
    if (url === '/loyalty/mine/history') return json({ items: [], next_cursor: '' });
    return refuse(404, 'unknown operation');
  });
  return server;
}

let app: Awaited<ReturnType<typeof modules>>;
async function modules() {
  return { ...(await import('../src/live/routes')), ...(await import('../src/live/account/session')), ...(await import('../src/live/account/me')), ...(await import('../src/live/account/text')), ...(await import('../src/state/settings')) };
}

async function open(path: string, lang: 'en' | 'pl' = 'en') {
  app.useSettings.setState({ lang });
  const router = createMemoryRouter(app.routes, { initialEntries: [path] });
  render(<RouterProvider router={router} />);
  return router;
}
const now = () => app.session.state.getState();
const main = () => within(screen.getByRole('main'));
const field = (label: string) => screen.getByLabelText(label, { selector: 'input' }) as HTMLInputElement;
const fill = (label: string, value: string) => fireEvent.change(field(label), { target: { value } });
const press = (name: string) => act(async () => void fireEvent.click(main().getByRole('button', { name })));
const text = (lang: 'en' | 'pl' = 'en') => app.accountText[lang];

/** The page for a guest, filled in and sent. */
async function registerAsGuest(lang: 'en' | 'pl' = 'en') {
  const x = text(lang);
  const router = await open('/register', lang);
  await screen.findByText(x.registerGuestLead);
  fill(x.email, 'ann@example.com');
  fill(x.password, PASSWORD);
  await press(x.create);
  return router;
}
const alertSays = (words: string) => waitFor(() => expect(main().getByRole('alert').textContent).toContain(words));
/** Long enough for every read on its way. */
const quiet = () => waitFor(() => new Promise<void>((done) => setTimeout(done, 150)));
const nowhereStored = () => expect(JSON.stringify([{ ...localStorage }, { ...sessionStorage }])).not.toContain(PASSWORD);
/** Another tab did something to this browser's session and says so. */
async function elsewhere(change: () => void) {
  change();
  const other = new BroadcastChannel('kovan-session');
  const before = now().renewed;
  other.postMessage('in');
  await waitFor(() => expect(now().renewed).not.toBe(before));
  other.close();
}

beforeEach(async () => {
  vi.resetModules();
  app = await modules();
});
afterEach(async () => {
  cleanup();
  app.session.close();
  await new Promise((done) => setTimeout(done, 50));
  vi.unstubAllGlobals();
  localStorage.clear();
  sessionStorage.clear();
});

describe('a guest who registers', () => {
  it.each(['en', 'pl'] as const)('stays the same user and comes back to the page asked for, in %s', async (lang) => {
    const server = accounts();
    const router = await registerAsGuest(lang);
    await waitFor(() => expect(router.state.location.pathname).toBe('/account'));
    const sent = server.calls.find((call) => call.url === GUEST_REGISTER)!;
    expect(sent.init).toMatchObject({ method: 'POST', credentials: 'same-origin' });
    expect(sent.init.headers).toEqual({ 'Content-Type': 'application/json', 'X-Swarog-Session': '1', Authorization: `Bearer h.${btoa('{"sid":"sid-1"}')}.s` });
    expect(JSON.parse(sent.init.body as string)).toEqual({ email: 'ann@example.com', password: PASSWORD, language: lang });
    expect(now()).toMatchObject({ status: 'signedIn', userId: 'guest-1', sid: 'sid-2', renewed: 1 });
    expect(await screen.findByText(lang === 'en' ? /You are the same customer as before/ : /Jesteś tym samym klientem/)).toBeTruthy();
    expect(server.count(REGISTER)).toBe(0);
    nowhereStored();
  });

  it.each(['en', 'pl'] as const)('stays a guest when the email is taken, in %s', async (lang) => {
    const server = accounts();
    server.fail[GUEST_REGISTER] = () => refuseAt(GUEST_REGISTER, 409, 'email already registered');
    await registerAsGuest(lang);
    await alertSays(text(lang).takenGuestBody);
    expect(field(text(lang).email).value).toBe('ann@example.com');
    expect(screen.queryByLabelText(text(lang).publicName)).toBeNull();
    expect(now()).toMatchObject({ status: 'signedIn', userId: 'guest-1', sid: 'sid-1' });
    expect(server.count(REGISTER)).toBe(0);
  });

  it.each([
    [400, 'password too short', 'rejectedGuestBody'],
    [404, 'registration is not enabled', 'closedBody'],
    [429, 'too many requests', 'limitedBody'],
    [503, 'try again', 'unavailableBody'],
  ] as const)('is told of a %i and keeps the form', async (status, words, body) => {
    const server = accounts();
    server.fail[GUEST_REGISTER] = () => refuseAt(GUEST_REGISTER, status, words);
    await registerAsGuest();
    await alertSays(text()[body]);
    expect(field('Email').value).toBe('ann@example.com');
    expect(now().status).toBe('signedIn');
    expect(server.count(GUEST_REGISTER)).toBe(1);
  });

  it('is told that the account is suspended', async () => {
    const server = accounts();
    server.fail[GUEST_REGISTER] = () => {
      server.sessions.clear();
      return refuseAt(GUEST_REGISTER, 401, 'accounts: account suspended');
    };
    await registerAsGuest();
    await alertSays(text().suspended);
    expect(server.count(REGISTER)).toBe(0);
  });

  it('sees the page of the signed in once it turns out to have an account', async () => {
    const server = accounts();
    server.fail[GUEST_REGISTER] = () => {
      server.guest = false;
      return refuseAt(GUEST_REGISTER, 409, 'not a guest any more');
    };
    await registerAsGuest();
    expect(await screen.findByText(text().already)).toBeTruthy();
  });

  it.each([
    ['an empty body', () => new Response(null, { status: 404 })],
    ['plain text', () => refuse(404, 'not found')],
  ])('sees the page of today on an older server, which answers 404 with %s', async (_name, answer) => {
    const server = accounts();
    server.fail[GUEST_REGISTER] = answer;
    await registerAsGuest();
    expect(await screen.findByText(text().already)).toBeTruthy();
    expect(now()).toMatchObject({ status: 'signedIn', userId: 'guest-1' });
    expect(server.count(REGISTER)).toBe(0);
  });

  it('is asked to try again while nobody can tell whether they are a guest', async () => {
    const server = accounts();
    server.fail['/accounts/me'] = () => refuse(503);
    await open('/register');
    await alertSays(text().downBody);
    server.fail['/accounts/me'] = undefined;
    await press(text().retry);
    expect(await screen.findByText(text().registerGuestLead)).toBeTruthy();
  });
});

describe('a lost answer', () => {
  it('leaves a guest who can try again when the request never arrived', async () => {
    const server = accounts();
    server.lose = 'before';
    const router = await registerAsGuest();
    await alertSays(text().registerKeptBody);
    expect(now()).toMatchObject({ status: 'signedIn', userId: 'guest-1' });
    expect(field('Email').value).toBe('ann@example.com');
    await press(text().create);
    await waitFor(() => expect(router.state.location.pathname).toBe('/account'));
    expect(server.count(GUEST_REGISTER)).toBe(2);
  });

  it('is a success when the session is not a guest any more', async () => {
    const server = accounts();
    server.lose = 'after';
    const router = await registerAsGuest();
    await waitFor(() => expect(router.state.location.pathname).toBe('/account'));
    expect(now()).toMatchObject({ userId: 'guest-1', sid: 'sid-2', registered: 'guest', renewed: 1 });
    expect(server.count(GUEST_REGISTER)).toBe(1);
  });

  it.each(['en', 'pl'] as const)('offers signing in with that email when the session is dead, in %s', async (lang) => {
    const server = accounts();
    server.lose = 'cookieToo';
    const router = await registerAsGuest(lang);
    await alertSays(text(lang).maybeRegisteredBody);
    expect(now()).toMatchObject({ status: 'signedOut', note: 'registerUnanswered' });
    expect(main().queryByLabelText(text(lang).email)).toBeNull();
    await act(async () => void fireEvent.click(main().getByRole('link', { name: text(lang).signIn })));
    await waitFor(() => expect(router.state.location.pathname).toBe('/signin'));
    expect(field(text(lang).email).value).toBe('ann@example.com');
    expect(server.count(REGISTER)).toBe(0);
    nowhereStored();
  });

  it('that stays open keeps the session, and the next try first finds out that it went through', async () => {
    const server = accounts();
    server.lose = 'after';
    const router = await open('/register');
    await screen.findByText(text().registerGuestLead);
    server.fail['/accounts/me'] = () => refuse(503);
    fill('Email', 'ann@example.com');
    fill('Password', PASSWORD);
    await press(text().create);
    // Neither can the page tell now whether this is still a guest.
    await alertSays(text().downBody);
    expect(now()).toMatchObject({ status: 'signedIn', renewed: 1 });
    server.fail['/accounts/me'] = undefined;
    let answer: unknown;
    await act(async () => void (answer = await app.register({ email: 'ann@example.com', password: PASSWORD, name: '', language: 'en' })));
    expect(answer).toBe(200);
    expect(server.count(GUEST_REGISTER)).toBe(1);
    expect(router.state.location.pathname).toBe('/register');
  });

  it('that stays open leads to signing in, not to a second user, once the session is found dead', async () => {
    const server = accounts();
    await open('/register');
    await screen.findByText(text().registerGuestLead);
    fill('Email', 'ann@example.com');
    fill('Password', PASSWORD);
    server.fail[GUEST_REGISTER] = () => {
      server.promote('ann@example.com');
      server.cookie = 'an old one';
      server.fail[REFRESH] = 0;
      throw new TypeError('timed out');
    };
    await press(text().create);
    await alertSays(text().registerUnsureBody);
    expect(now()).toMatchObject({ status: 'signedIn', userId: 'guest-1' });
    expect(field('Email').value).toBe('ann@example.com');
    nowhereStored();
    server.fail = {};
    await press(text().create);
    await alertSays(text().maybeRegisteredBody);
    expect(now()).toMatchObject({ status: 'signedOut', asked: 'ann@example.com' });
    expect(server.count(REGISTER)).toBe(0);
    // Who knows better may still start anew.
    await press(text().registerAnew);
    await press(text().create);
    await waitFor(() => expect(now().userId).toBe('ann'));
    expect(server.count(REGISTER)).toBe(1);
  });

  it.each([
    ['en', 'other@example.com', PASSWORD],
    ['pl', 'other@example.com', PASSWORD],
    ['en', 'ann@example.com', 'Another-one-1'],
  ] as const)('that stays open: a second try, in %s with %s %s, is told which email and password the account has', async (lang, email, password) => {
    const server = accounts();
    server.fail[GUEST_REGISTER] = () => {
      server.promote('ann@example.com');
      server.fail[REFRESH] = 0;
      throw new TypeError('timed out');
    };
    const router = await registerAsGuest(lang);
    await alertSays(text(lang).registerUnsureBody);
    server.fail = {};
    fill(text(lang).email, email);
    fill(text(lang).password, password);
    await press(text(lang).create);
    await waitFor(() => expect(router.state.location.pathname).toBe('/account'));
    expect(await screen.findByText(lang === 'en' ? /has the email ann@example.com and the password you typed in that try/ : /ma adres ann@example.com i hasło wpisane w tamtej próbie/)).toBeTruthy();
    expect(screen.queryByText(/^(Your account is created|Konto założone)$/)).toBeNull();
    expect(server.count(GUEST_REGISTER)).toBe(1);
    nowhereStored();
  });

  it('that the server carries out after the page asked is told of when the second try finds an account', async () => {
    const server = accounts();
    server.lose = 'before';
    const router = await registerAsGuest();
    await alertSays(text().registerKeptBody);
    server.fail[GUEST_REGISTER] = () => {
      server.promote('ann@example.com');
      return refuseAt(GUEST_REGISTER, 409, 'not a guest any more');
    };
    fill('Email', 'other@example.com');
    await press(text().create);
    await waitFor(() => expect(router.state.location.pathname).toBe('/account'));
    expect(await screen.findByText(/has the email ann@example.com/)).toBeTruthy();
    expect(now()).toMatchObject({ userId: 'guest-1', sid: 'sid-2' });
  });

  it('after which the second try goes through is told as any other', async () => {
    const server = accounts();
    server.lose = 'before';
    await registerAsGuest();
    await alertSays(text().registerKeptBody);
    fill('Email', 'other@example.com');
    await press(text().create);
    expect(await screen.findByText(/You are the same customer as before/)).toBeTruthy();
    expect(now().registered).toBe('guest');
  });

  it.each(['before the next try', 'under the next try'])('that looked like nothing happened leads to signing in once the session is found dead %s', async (when) => {
    const server = accounts();
    server.lose = 'before';
    await registerAsGuest();
    await alertSays(text().registerKeptBody);
    // Only now does the server carry the first try out, and its cookie never came.
    const late = () => {
      server.promote('ann@example.com');
      server.cookie = 'an old one';
    };
    if (when === 'before the next try') late();
    else {
      server.fail[GUEST_REGISTER] = () => {
        late();
        return refuseAt(GUEST_REGISTER, 401, 'not signed in');
      };
    }
    fill('Email', 'other@example.com');
    await press(text().create);
    await alertSays(text().maybeRegisteredBody);
    expect(now()).toMatchObject({ status: 'signedOut', asked: 'ann@example.com' });
    expect(server.count(REGISTER)).toBe(0);
  });

  it('is forgotten when the guest signs out', async () => {
    const server = accounts();
    app.session.start();
    await waitFor(() => expect(now().status).toBe('signedIn'));
    server.lose = 'before';
    server.fail['/accounts/me'] = () => refuse(503);
    expect(await app.register({ email: 'ann@example.com', password: PASSWORD, name: '', language: 'en' })).toBe('unsure');
    await app.session.signOut();
    expect(now().note).toBeUndefined();
  });
});

describe('the choice of the route', () => {
  const form = { email: 'ann@example.com', password: PASSWORD, name: 'Ann', language: 'en' };

  it.each([0, 429, 500, 503])('sends neither while the refresh answers %i', async (status) => {
    const server = accounts();
    server.fail[REFRESH] = status === 0 ? 0 : () => refuseAt(REFRESH, status);
    app.session.start();
    await waitFor(() => expect(now().status).toBe('unreachable'));
    expect(await app.register(form)).toBe(status);
    server.fail = {};
    await app.session.retry();
    server.fail[REFRESH] = status === 0 ? 0 : () => refuseAt(REFRESH, status);
    expect(await app.register(form)).toBe(status);
    expect(now()).toMatchObject({ status: 'signedIn', userId: 'guest-1' });
    expect(server.count(REGISTER) + server.count(GUEST_REGISTER)).toBe(0);
  });

  it('makes a new user only for a visitor without a session', async () => {
    const server = accounts();
    server.sessions.clear();
    app.session.start();
    await waitFor(() => expect(now().status).toBe('signedOut'));
    expect(await app.register(form)).toBe(200);
    expect(JSON.parse(server.calls.find((call) => call.url === REGISTER)!.init.body as string)).toEqual({ email: 'ann@example.com', password: PASSWORD, display_name: 'Ann', language: 'en' });
    expect(server.count(GUEST_REGISTER)).toBe(0);
    expect(now()).toMatchObject({ userId: 'ann', registered: true });
  });

  it('finds the guest whom the page did not know of', async () => {
    const server = accounts();
    server.fail[REFRESH] = 0;
    app.session.start();
    await waitFor(() => expect(now().status).toBe('unreachable'));
    server.fail = {};
    expect(await app.register(form)).toBe(200);
    expect(now().userId).toBe('guest-1');
    expect(server.count(REGISTER)).toBe(0);
  });

  it('sends nothing for a guest whose session is over, and says so', async () => {
    const server = accounts();
    await open('/register');
    await screen.findByText(text().registerGuestLead);
    fill('Email', 'ann@example.com');
    fill('Password', PASSWORD);
    server.sessions.clear();
    await press(text().create);
    await alertSays(text().sessionEndedBody);
    expect(server.count(REGISTER) + server.count(GUEST_REGISTER)).toBe(0);
    await press(text().create);
    await waitFor(() => expect(now().userId).toBe('ann'));
  });

  it('sends nothing as somebody else who signed in meanwhile', async () => {
    const server = accounts();
    app.session.start();
    await waitFor(() => expect(now().userId).toBe('guest-1'));
    server.open('guest-2');
    expect(await app.register(form)).toBe('ended');
    expect(server.count(GUEST_REGISTER)).toBe(0);
  });
});

describe('another tab', () => {
  it('takes the new session from a guest who registered, and is told so', async () => {
    const server = accounts();
    const other = app.createSession();
    other.start();
    await waitFor(() => expect(other.state.getState().status).toBe('signedIn'));
    app.session.start();
    await waitFor(() => expect(now().status).toBe('signedIn'));
    expect(await app.register({ email: 'ann@example.com', password: PASSWORD, name: '', language: 'en' })).toBe(200);
    await waitFor(() => expect(other.state.getState()).toMatchObject({ userId: 'guest-1', sid: 'sid-2', renewed: 1 }));
    expect((await other.authorized('/accounts/me')).status).toBe(200);
    expect(server.sessions.size).toBe(1);
    other.close();
  });

  it('reads the order and its points again, and drops the words for a guest', async () => {
    const server = accounts();
    await open('/orders/o1');
    const keep = await screen.findByText(/this browser/);
    await waitFor(() => expect(server.count('/loyalty/orders/o1')).toBe(1));
    await quiet();
    const reads = server.count('/store/orders/o1');
    const points = server.count('/loyalty/orders/o1');
    await elsewhere(() => server.promote('ann@example.com'));
    await waitFor(() => expect(keep.isConnected).toBe(false));
    await waitFor(() => expect(server.count('/store/orders/o1')).toBeGreaterThan(reads));
    await waitFor(() => expect(server.count('/loyalty/orders/o1')).toBeGreaterThan(points));
  });

  it('reads the points and their history again', async () => {
    const server = accounts();
    await open('/account/loyalty');
    await waitFor(() => expect(server.count('/loyalty/mine/history')).toBe(1));
    // The page and the menu may each ask at first.
    await quiet();
    const reads = server.count('/loyalty/mine');
    const pages = server.count('/loyalty/mine/history');
    await elsewhere(() => server.promote('ann@example.com'));
    await waitFor(() => expect(server.count('/loyalty/mine')).toBeGreaterThan(reads));
    await waitFor(() => expect(server.count('/loyalty/mine/history')).toBeGreaterThan(pages));
  });

  it('gives the password page its form', async () => {
    const server = accounts();
    await open('/account/password');
    await screen.findByText(/this account has no password/);
    await elsewhere(() => server.promote('ann@example.com'));
    expect(await screen.findByLabelText('Current password')).toBeTruthy();
  });

  it('keeps what was typed in the profile, and shows the sign-in email as one', async () => {
    const server = accounts();
    await open('/account/profile');
    await screen.findByLabelText('First name');
    expect(field('Contact email').readOnly).toBe(false);
    fill('Last name', 'Smith');
    fill('Contact email', 'typed@example.com');
    await elsewhere(() => server.promote('ann@example.com'));
    await waitFor(() => expect(field('Contact email').readOnly).toBe(true));
    expect(field('Contact email').value).toBe('ann@example.com');
    expect(field('Last name').value).toBe('Smith');
    expect((screen.getByLabelText('Preferred language', { selector: 'select' }) as HTMLSelectElement).value).toBe('en');
  });

  it('gives the profile the new answer also while its first read is on its way', async () => {
    const server = accounts();
    let answer = () => {};
    const held = new Promise<void>((done) => (answer = done));
    const { fetch } = globalThis;
    let first = true;
    vi.stubGlobal('fetch', async (url: string, init?: RequestInit) => {
      const response = await fetch(url, init);
      if (url === '/accounts/customer-profile' && first) {
        first = false;
        await held;
      }
      return response;
    });
    await open('/account/profile');
    await waitFor(() => expect(first).toBe(false));
    await quiet();
    await elsewhere(() => server.promote('ann@example.com'));
    await act(async () => answer());
    await waitFor(() => expect(field('Contact email').readOnly).toBe(true));
    expect(field('Contact email').value).toBe('ann@example.com');
  });

  it.each([
    ['/account/profile', 'Last name', undefined],
    ['/account/addresses', 'City', 'Add address'],
    ['/account/password', 'Current password', undefined],
  ])('changing the password loses nothing typed at %s', async (path, label, opener) => {
    const server = accounts();
    server.guest = false;
    await open(path);
    if (opener) fireEvent.click((await screen.findAllByRole('button', { name: opener }))[0]!);
    fireEvent.change(await screen.findByLabelText(label), { target: { value: 'typed' } });
    await elsewhere(() => {
      server.sessions.clear();
      server.open();
    });
    await quiet();
    expect(field(label).value).toBe('typed');
  });
});

it('changing the password in this tab leaves its page as it is', async () => {
  accounts().guest = false;
  await open('/account/password');
  await screen.findByLabelText('Current password');
  fill('Current password', 'Old-password-1');
  fill('New password', 'New-password-2');
  await press('Change password');
  await waitFor(() => expect(now().renewed).toBe(1));
  expect(await screen.findByText(/password (is|has been) changed/i)).toBeTruthy();
});

import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { createMemoryRouter, RouterProvider } from 'react-router';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { card, json, refuse, refuseAt } from './live-fixtures';

const LOGIN = '/accounts/session/login';
const REFRESH = '/accounts/session/refresh';
const GUEST_REGISTER = '/accounts/session/guest/register';
const ME = '/accounts/me';
const ORDERS = '/store/orders/list';
const ALERTS = '/wishes/alerts';
const PASSWORD = 'Abcdefgh12';
const LINE = { productId: 'a', familyId: 'fa', name: 'Knife', names: {}, axes: [], price: 1000, currency: 'EUR', source: 'fake', quantity: 2 };

/** One browser with a signed-in guest, and Ann, who has an account. */
function browser() {
  let minted = 0;
  const server = {
    guests: new Set(['guest1']),
    cookie: '',
    sessions: new Map<string, string>(),
    orders: 1,
    alerts: 0,
    points: false,
    /** The email a guest registers with. */
    taken: true,
    /** `before`: the login never arrived. `after`: only its body was lost. `cookieToo`: the new cookie as well. */
    lose: undefined as 'before' | 'after' | 'cookieToo' | undefined,
    fail: {} as Record<string, number | undefined>,
    wishes: {} as Record<string, string[]>,
    calls: [] as string[],
    count: (url: string) => server.calls.filter((call) => call === url).length,
    open(user: string) {
      const sid = `sid-${(minted += 1)}`;
      server.sessions.set(sid, user);
      return (server.cookie = sid);
    },
  };
  server.open('guest1');
  const signedIn = () => json({ user_id: server.sessions.get(server.cookie), token: `h.${btoa(JSON.stringify({ sid: server.cookie }))}.s` });
  vi.stubGlobal('fetch', async (url: string, init: RequestInit = {}) => {
    server.calls.push(url);
    if (url === 'config.json') return json({ api_key: 'browser-key' });
    const fail = server.fail[url];
    if (fail !== undefined) return refuseAt(url, fail);
    const body = init.body ? (JSON.parse(init.body as string) as Record<string, string>) : {};
    if (url === REFRESH) return server.sessions.has(server.cookie) ? signedIn() : refuseAt(url, 401, 'not signed in');
    if (url === LOGIN) {
      const { lose } = server;
      server.lose = undefined;
      if (lose === 'before') throw new TypeError('timed out');
      if (body.password !== PASSWORD) return refuseAt(url, 401, 'invalid credentials');
      const old = server.cookie;
      server.sessions.delete(old);
      server.open('ann');
      if (lose === 'cookieToo') server.cookie = old;
      if (lose) throw new TypeError('timed out');
      return signedIn();
    }
    if (url === GUEST_REGISTER) {
      if (server.taken) return refuseAt(url, 409, 'email already registered');
      server.guests.clear();
      server.sessions.clear();
      server.open('guest1');
      return signedIn();
    }
    const token = (init.headers as Record<string, string>).Authorization?.split('.')[1];
    const user = token && server.sessions.get((JSON.parse(atob(token)) as { sid: string }).sid);
    if (url === '/store/families/cards') return json([{ product_ids: ['a'], card: card('fa', [{ id: 'a' }]) }]);
    if (!user) return refuse(401);
    if (url === ME) return json({ identities: [server.guests.has(user) ? { provider: 'guest', subject: 's' } : { provider: 'password', subject: 'ann@example.com' }] });
    const order = (id: string) => ({ id, number: `N-${id}`, state: 'paid', total: 1000, currency: 'EUR', lines: [{ product_id: 'a', title: 'Knife', quantity: 1, unit_price: 1000 }], lines_total: 1000, created_at: '2026-12-01T10:00:00Z', paid_at: '2026-12-01T10:01:00Z' });
    if (url === ORDERS) {
      const made = user === 'guest1' ? server.orders : 0;
      return json({ items: Array.from({ length: made }, (_, n) => order(`o${n}`)), next_cursor: '' });
    }
    // The guest made o0, Ann made a1.
    if (url === (user === 'ann' ? '/store/orders/a1' : '/store/orders/o0')) return json(order(url.slice(-2)));
    if (url === ALERTS) return json({ items: Array.from({ length: server.alerts }, (_, n) => ({ id: `l${n}`, product_id: 'a', kind: 'stock' })), can_ask: true });
    if (url === '/loyalty/mine') return json({ standing: server.points ? { balance: 10, waiting: [], days_after_delivery: 0, levels: [{ name: { pl: 'Start', en: 'Start' }, from_points: 0, points_per_100_zl: 100 }], level: 0, year_points: 10 } : null });
    if (url === '/wishes/mine') return json({ items: (server.wishes[user] ?? []).map((id) => ({ product_id: id })) });
    if (url === '/wishes/mine/import') {
      server.wishes[user] = body.product_ids as unknown as string[];
      return json({ did_not_fit: [], unknown: [] });
    }
    return refuse(404, 'unknown operation');
  });
  return server;
}

async function load() {
  return {
    ...(await import('../src/live/routes')),
    ...(await import('../src/live/account/session')),
    ...(await import('../src/live/account/text')),
    ...(await import('../src/live/cart')),
    ...(await import('../src/live/orderText')),
    ...(await import('../src/live/wishes')),
    ...(await import('../src/state/settings')),
  };
}
let app: Awaited<ReturnType<typeof load>>;

beforeEach(async () => {
  localStorage.setItem('kovan-live-cart', JSON.stringify({ version: 1, lines: [LINE], code: 'SPRING' }));
  localStorage.setItem('kovan-live-wishes', JSON.stringify({ version: 1, ids: ['a'] }));
  vi.resetModules();
  app = await load();
});
afterEach(async () => {
  cleanup();
  app.session.close();
  await new Promise((done) => setTimeout(done, 50));
  vi.unstubAllGlobals();
  localStorage.clear();
  sessionStorage.clear();
});

type Lang = 'en' | 'pl';
function open(path: string, state?: object, lang: Lang = 'en') {
  app.useSettings.setState({ lang });
  const router = createMemoryRouter(app.routes, { initialEntries: [{ pathname: path, state }] });
  render(<RouterProvider router={router} />);
  return router;
}
const x = (lang: Lang = 'en') => app.accountText[lang];
const now = () => app.session.state.getState();
const main = () => within(screen.getByRole('main'));
const click = (element: HTMLElement) => act(async () => void fireEvent.click(element));
const press = (name: string) => click(main().getByRole('button', { name }));
const field = (label: string) => main().getByLabelText<HTMLInputElement>(label, { selector: 'input' });
const agree = async (lang: Lang = 'en') => click(await main().findByRole('button', { name: x(lang).switchYes }));
async function send(password = PASSWORD, lang: Lang = 'en') {
  fireEvent.change(field(x(lang).email), { target: { value: 'ann@example.com' } });
  fireEvent.change(field(x(lang).password), { target: { value: password } });
  await press(x(lang).signIn);
}
const alertSays = (words: string) => waitFor(() => expect(main().getByRole('alert').textContent).toContain(words));
const stillTheGuest = () => expect(now()).toMatchObject({ status: 'signedIn', userId: 'guest1', sid: 'sid-1' });

describe('a guest who signs in to an account they have', () => {
  it.each([
    ['en', false, 'switchLoses'],
    ['en', true, 'switchLosesPoints'],
    ['pl', false, 'switchLoses'],
    ['pl', true, 'switchLosesPoints'],
  ] as const)('is told first what stays behind, in %s, with points switched on: %s', async (lang, points, loses) => {
    const server = browser();
    server.points = points;
    open('/signin', undefined, lang);
    await main().findByRole('heading', { level: 1, name: x(lang).switchTitle });
    for (const words of [x(lang)[loses], x(lang).switchMails, x(lang).switchTakes]) expect(main().getByText(words)).toBeTruthy();
    expect(main().queryByText(x(lang).switchUnread)).toBeNull();
    expect(main().queryByLabelText(x(lang).password)).toBeNull();
    await agree(lang);
    expect(document.activeElement).toBe(field(x(lang).email));
    expect(server.count(LOGIN)).toBe(0);
  });

  it('takes the cart and the wish list along, and lands on the orders of the account instead of the one left behind', async () => {
    const server = browser();
    const router = open('/signin', { from: '/orders/o0', order: 'o0' });
    await agree();
    await send();
    await waitFor(() => expect(router.state.location.pathname).toBe('/account/orders'));
    expect(now()).toMatchObject({ status: 'signedIn', userId: 'ann', sid: 'sid-2' });
    expect(app.useCart.getState()).toMatchObject({ lines: [LINE], code: 'SPRING' });
    expect(JSON.parse(localStorage.getItem('kovan-live-cart')!)).toEqual({ version: 1, lines: [LINE], code: 'SPRING' });
    await waitFor(() => expect(server.wishes).toEqual({ ann: ['a'] }));
    await waitFor(() => expect(app.visible(app.useWishes.getState().copy, 'guest1')).toEqual([]));
  });

  it('comes back to any other page asked for', async () => {
    browser();
    const router = open('/signin', { from: '/products' });
    await agree();
    await send();
    await waitFor(() => expect(router.state.location.pathname).toBe('/products'));
  });

  it('may go back instead', async () => {
    const server = browser();
    const router = open('/signin', { from: '/products' });
    await click(await main().findByRole('link', { name: x().switchStay }));
    expect(router.state.location.pathname).toBe('/products');
    expect(server.count(LOGIN)).toBe(0);
    stillTheGuest();
  });

  it.each([
    ['without anything', undefined],
    ['on a server without alerts', 404],
  ])('is not asked %s', async (_name, fail) => {
    const server = browser();
    server.orders = 0;
    server.fail[ALERTS] = fail;
    open('/signin');
    expect(await main().findByLabelText(x().password, { selector: 'input' })).toBeTruthy();
    expect(main().queryByText(x().switchTitle)).toBeNull();
  });

  it('is asked for product alerts alone', async () => {
    const server = browser();
    server.orders = 0;
    server.alerts = 1;
    open('/signin');
    expect(await main().findByText(x().switchTitle)).toBeTruthy();
  });

  it.each([
    ['orders', ORDERS],
    ['alerts', ALERTS],
  ])('is asked when the %s cannot be read', async (_name, url) => {
    const server = browser();
    server.orders = 0;
    server.fail[url] = 503;
    open('/signin');
    expect(await main().findByText(x().switchUnread)).toBeTruthy();
    await agree();
    expect(field(x().password)).toBeTruthy();
  });

  it('gets no form while nobody can tell whether they are a guest', async () => {
    const server = browser();
    server.fail[ME] = 503;
    open('/signin');
    await alertSays(x().downBody);
    server.fail[ME] = undefined;
    await press(x().retry);
    expect(await main().findByText(x().switchTitle)).toBeTruthy();
  });

  it.each(['en', 'pl'] as const)('stays the guest after a wrong password, in %s', async (lang) => {
    const server = browser();
    open('/signin', undefined, lang);
    await agree(lang);
    await send('wrong', lang);
    await alertSays(x(lang).wrongGuestBody);
    stillTheGuest();
    expect(field(x(lang).email).value).toBe('ann@example.com');
    await send(PASSWORD, lang);
    await waitFor(() => expect(now().userId).toBe('ann'));
    expect(server.count(LOGIN)).toBe(2);
  });
});

describe('the page of an order', () => {
  it.each(['en', 'pl'] as const)('that the guest did not make leads to signing in and back to it, in %s', async (lang) => {
    browser();
    const router = open('/orders/a1', undefined, lang);
    const words = app.orderText[lang];
    expect(await main().findByText(`${words.noneBody} ${words.noneGuest}`)).toBeTruthy();
    await click(main().getByRole('link', { name: x(lang).signIn }));
    await agree(lang);
    await send(PASSWORD, lang);
    await waitFor(() => expect(router.state.location.pathname).toBe('/orders/a1'));
    expect(await main().findByRole('heading', { level: 1, name: words.title('N-a1') })).toBeTruthy();
    expect(now().userId).toBe('ann');
  });

  it('that the guest did not make is not come back to after registering instead', async () => {
    const server = browser();
    const router = open('/orders/a1');
    await click(await main().findByRole('link', { name: x().signIn }));
    await click(await main().findByRole('link', { name: x().register }));
    await main().findByText(x().registerGuestLead);
    server.taken = false;
    fireEvent.change(field(x().email), { target: { value: 'new@example.com' } });
    fireEvent.change(field(x().password), { target: { value: PASSWORD } });
    await press(x().create);
    await waitFor(() => expect(router.state.location.pathname).toBe('/account/orders'));
    expect(now().userId).toBe('guest1');
  });

  it('of the guest leads to the orders of the account, through the offer to register', async () => {
    browser();
    const router = open('/orders/o0');
    await click(await main().findByRole('link', { name: x().register }));
    await main().findByText(x().registerGuestLead);
    await click(main().getByRole('link', { name: x().signIn }));
    await agree();
    await send();
    await waitFor(() => expect(router.state.location.pathname).toBe('/account/orders'));
  });

  it('that an account did not make offers no other sign-in', async () => {
    const server = browser();
    server.sessions.clear();
    server.open('ann');
    open('/orders/o0');
    expect(await main().findByText(app.orderText.en.noneBody)).toBeTruthy();
    await waitFor(() => expect(server.count(ME)).toBeGreaterThan(1));
    expect(main().queryByRole('link', { name: x().signIn })).toBeNull();
  });
});

describe('the way from registering', () => {
  it('is a link, which keeps the page asked for', async () => {
    browser();
    const router = open('/register', { from: '/products', order: 'o0' });
    await main().findByText(x().registerGuestLead);
    await click(main().getByRole('link', { name: x().signIn }));
    expect(router.state.location).toMatchObject({ pathname: '/signin', state: { from: '/products', order: 'o0' } });
    expect(await main().findByText(x().switchTitle)).toBeTruthy();
  });

  it.each(['en', 'pl'] as const)('is offered with the email when it is taken, in %s', async (lang) => {
    browser();
    const router = open('/register', { from: '/products' }, lang);
    await main().findByText(x(lang).registerGuestLead);
    fireEvent.change(field(x(lang).email), { target: { value: 'ann@example.com' } });
    fireEvent.change(field(x(lang).password), { target: { value: PASSWORD } });
    await press(x(lang).create);
    await alertSays(x(lang).takenGuestBody);
    await click(main().getByRole('link', { name: x(lang).signInThere }));
    expect(router.state.location.state).toEqual({ from: '/products', email: 'ann@example.com' });
    await agree(lang);
    expect(field(x(lang).email).value).toBe('ann@example.com');
    stillTheGuest();
  });
});

describe('a sign-in of a guest without an answer', () => {
  it('leaves the guest, who can try again, when it never arrived', async () => {
    const server = browser();
    server.lose = 'before';
    open('/signin');
    await agree();
    await send();
    await alertSays(x().switchKeptBody);
    stillTheGuest();
    await send();
    await waitFor(() => expect(now().userId).toBe('ann'));
  });

  it('is a success when the session is the account now', async () => {
    const server = browser();
    server.lose = 'after';
    const router = open('/signin', { from: '/products' });
    await agree();
    await send();
    await waitFor(() => expect(router.state.location.pathname).toBe('/products'));
    expect(now()).toMatchObject({ status: 'signedIn', userId: 'ann' });
    expect(server.count(LOGIN)).toBe(1);
  });

  it('asks to sign in again when no session is left', async () => {
    const server = browser();
    server.lose = 'cookieToo';
    const router = open('/signin', { from: '/orders/o0' });
    await agree();
    await send();
    await alertSays(x().switchGoneBody);
    expect(now().status).toBe('signedOut');
    await send();
    await waitFor(() => expect(router.state.location.pathname).toBe('/account/orders'));
  });

  it('keeps the session while nobody can tell', async () => {
    const server = browser();
    server.lose = 'before';
    open('/signin');
    await agree();
    const answer = globalThis.fetch;
    vi.stubGlobal('fetch', async (url: string, init?: RequestInit) => {
      if (url === LOGIN) server.fail[REFRESH] = 503;
      return answer(url, init);
    });
    await send();
    await alertSays(x().switchUnsureBody);
    stillTheGuest();
  });
});

describe('before a guest is signed in elsewhere', () => {
  /** The form as a page without a session shows it. */
  const plainForm = () => main().findByLabelText(x().password, { selector: 'input' });

  it('the question comes when the session could not be reached at opening and can be at sending', async () => {
    const server = browser();
    server.fail[REFRESH] = 503;
    const router = open('/signin', { from: '/products' });
    await plainForm();
    await waitFor(() => expect(now().status).toBe('unreachable'));
    server.fail[REFRESH] = undefined;
    await send();
    expect(await main().findByText(x().switchTitle)).toBeTruthy();
    expect(server.count(LOGIN)).toBe(0);
    stillTheGuest();
    await agree();
    expect(main().queryByRole('alert')).toBeNull();
    await press(x().signIn);
    await waitFor(() => expect(router.state.location.pathname).toBe('/products'));
    expect(now().userId).toBe('ann');
  });

  it('nothing is sent while the session stays unreachable', async () => {
    const server = browser();
    server.fail[REFRESH] = 503;
    open('/signin');
    await plainForm();
    await send();
    await alertSays(x().unavailableBody);
    expect(server.count(LOGIN)).toBe(0);
    expect(server.sessions.has('sid-1')).toBe(true);
  });

  it('the question comes when another tab became a guest while this one showed nobody', async () => {
    const server = browser();
    server.sessions.clear();
    open('/signin');
    await plainForm();
    await waitFor(() => expect(now().status).toBe('signedOut'));
    server.open('guest1');
    await send();
    expect(await main().findByText(x().switchTitle)).toBeTruthy();
    expect(server.count(LOGIN)).toBe(0);
    expect(now()).toMatchObject({ status: 'signedIn', userId: 'guest1' });
  });

  it.each([
    ['an order made', (server: ReturnType<typeof browser>) => void (server.orders = 1), false],
    ['an alert asked for', (server: ReturnType<typeof browser>) => void (server.alerts = 1), false],
    ['orders that cannot be read', (server: ReturnType<typeof browser>) => void (server.fail[ORDERS] = 503), true],
  ])('the question comes for %s after the page opened without one', async (_name, change, unread) => {
    const server = browser();
    server.orders = 0;
    open('/signin');
    await plainForm();
    change(server);
    await send();
    expect(await main().findByText(x().switchTitle)).toBeTruthy();
    expect(main().queryByText(x().switchUnread) !== null).toBe(unread);
    expect(server.count(LOGIN)).toBe(0);
    stillTheGuest();
    await agree();
    expect(main().queryByRole('alert')).toBeNull();
    await press(x().signIn);
    await waitFor(() => expect(now().userId).toBe('ann'));
    expect(server.count(LOGIN)).toBe(1);
  });

  it.each([0, 200])('a visitor signs in as ever, with a refresh that answers 401 after %i ms', async (ms) => {
    const server = browser();
    server.sessions.clear();
    const router = open('/signin', { from: '/orders/a1' });
    await plainForm();
    await waitFor(() => expect(now().status).toBe('signedOut'));
    const answer = globalThis.fetch;
    vi.stubGlobal('fetch', async (url: string, init?: RequestInit) => {
      if (url === REFRESH) await new Promise((done) => setTimeout(done, ms));
      return answer(url, init);
    });
    await send('wrong');
    await alertSays(x().wrongBody);
    expect(main().getByRole('alert').textContent).not.toContain(x().wrongGuestBody);
    await send();
    await waitFor(() => expect(router.state.location.pathname).toBe('/orders/a1'));
    expect(now().userId).toBe('ann');
    expect(server.count(LOGIN)).toBe(2);
    expect(server.count(ORDERS) + server.count(ALERTS)).toBe(0);
  });

  it('nothing is sent while the session cannot be reached', async () => {
    const server = browser();
    open('/signin');
    await agree();
    server.fail[REFRESH] = 503;
    await send();
    await alertSays(x().unavailableBody);
    stillTheGuest();
    expect(server.count(LOGIN)).toBe(0);
  });

  it('nothing is sent once another tab made the guest an account', async () => {
    const server = browser();
    open('/signin');
    await agree();
    server.guests.clear();
    server.open('guest1');
    await send();
    expect(await main().findByText(x().already)).toBeTruthy();
    expect(server.count(LOGIN)).toBe(0);
  });
});

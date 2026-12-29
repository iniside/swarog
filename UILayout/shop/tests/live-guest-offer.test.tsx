import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { createMemoryRouter, RouterProvider } from 'react-router';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { json, refuse, refuseAt } from './live-fixtures';

const left = vi.hoisted(() => vi.fn());
vi.mock('../src/live/checkout/leave', () => ({ leave: left }));

const ME = '/accounts/me';
const ORDERS = '/store/orders/list';
const LOGOUT = '/accounts/session/logout';
const home = { recipient: 'Ann Smith', line1: 'Prosta 1', line2: '', postal_code: '00-001', city: 'Warsaw', country: 'PL', phone: '' };
const shown = { lines: [{ product_id: 'a', quantity: 1 }], method: 'courier', total: 2500, currency: 'EUR', way: { provider: 'stripe' } };

/** The accounts, the store and the points of one browser. */
function browser(user = 'guest1') {
  const server = {
    user,
    sid: 1,
    guests: new Set(['guest1', 'guest2']),
    /** Who made each order. */
    orders: { o1: user } as Record<string, string>,
    points: false,
    fail: {} as Record<string, number | undefined>,
    calls: [] as string[],
    count: (url: string) => server.calls.filter((call) => call === url).length,
    promote() {
      server.guests.delete(server.user);
      server.sid += 1;
    },
  };
  const order = (id: string) => ({ id, number: `N-${id}`, state: 'paid', total: 2500, currency: 'EUR', lines: [{ product_id: 'a', title: 'Knife', quantity: 1, unit_price: 1000 }], lines_total: 1000, created_at: '2026-12-01T10:00:00Z', paid_at: '2026-12-01T10:01:00Z' });
  vi.stubGlobal('fetch', async (url: string) => {
    server.calls.push(url);
    if (url === 'config.json') return json({ api_key: 'browser-key' });
    const fail = server.fail[url];
    if (fail !== undefined) return refuseAt(url, fail);
    if (url === LOGOUT) {
      server.user = '';
      return new Response(null, { status: 204 });
    }
    if (url === '/accounts/session/guest/register') server.promote();
    if (url === '/accounts/session/guest') server.user = 'guest1';
    if (url.startsWith('/accounts/session/')) return server.user ? json({ user_id: server.user, token: `h.${btoa(JSON.stringify({ sid: `s${server.sid}` }))}.s` }) : refuseAt(url, 401);
    if (!server.user) return refuse(401);
    if (url === ME) return json({ identities: [server.guests.has(server.user) ? { provider: 'guest', subject: 's' } : { provider: 'password', subject: 'ann@example.com' }] });
    if (url === ORDERS) return json({ items: Object.keys(server.orders).filter((id) => server.orders[id] === server.user).map(order), next_cursor: '' });
    if (url === '/loyalty/mine') return json({ standing: server.points ? { balance: 10, waiting: [], days_after_delivery: 0, levels: [{ name: { pl: 'Start', en: 'Start' }, from_points: 0, points_per_100_zl: 100 }], level: 0, year_points: 10 } : null });
    if (url === '/loyalty/mine/history') return json({ items: [], next_cursor: '' });
    if (url.startsWith('/loyalty/orders/')) return json({ points: null });
    if (url === '/store/payment-providers') return json([{ provider: 'stripe' }]);
    if (url === '/store/checkout') {
      server.orders.o2 = server.user;
      return json({ ...order('o2'), state: 'pending', paid_at: undefined, payable_until: new Date(Date.now() + 1_800_000).toISOString() }, 201);
    }
    if (url.endsWith('/address')) return json({});
    if (url.endsWith('/pay')) return json({ redirect_url: '/store/pay/fake/o2' });
    const [, id = ''] = /^\/store\/orders\/(\w+)$/.exec(url) ?? [];
    return server.orders[id] === server.user ? json(order(id)) : refuse(404);
  });
  return server;
}

async function load() {
  vi.resetModules();
  const modules = {
    ...(await import('../src/live/routes')),
    ...(await import('../src/live/account/session')),
    ...(await import('../src/live/account/text')),
    ...(await import('../src/live/checkout/attempt')),
    ...(await import('../src/live/checkout/draft')),
    ...(await import('../src/live/checkout/orderEmail')),
    ...(await import('../src/live/checkout/placeOrder')),
    ...(await import('../src/state/settings')),
  };
  loaded.push(modules);
  return modules;
}
const loaded: { session: { close: () => void } }[] = [];
let app: Awaited<ReturnType<typeof load>>;

beforeEach(async () => {
  app = await load();
});
afterEach(async () => {
  cleanup();
  for (const { session } of loaded.splice(0)) session.close();
  await new Promise((done) => setTimeout(done, 50));
  vi.unstubAllGlobals();
  localStorage.clear();
  sessionStorage.clear();
  left.mockReset();
});

function open(path: string, lang: 'en' | 'pl' = 'en') {
  app.useSettings.setState({ lang });
  const router = createMemoryRouter(app.routes, { initialEntries: [path] });
  render(<RouterProvider router={router} />);
  return router;
}
/** The page opened anew in the same browser: nothing in memory survives. */
async function reload(path: string) {
  cleanup();
  app.session.close();
  app = await load();
  return open(path);
}
const main = () => within(screen.getByRole('main'));
const header = () => within(screen.getAllByRole('banner')[0]!);
const email = async (label = 'Email') => (await main().findByLabelText<HTMLInputElement>(label)).value;
const note = () => localStorage.getItem(app.ORDER_EMAIL_KEY);
const click = (element: HTMLElement) => act(async () => void fireEvent.click(element));

/** An order made in this browser with an email typed for it. */
async function ordered() {
  await app.session.retry();
  app.setDraft({ email: 'ann@example.com', address: home, method: 'courier' });
  expect(await app.placeOrder(shown)).toMatchObject({ kind: 'leave' });
}

describe('the email typed for an order', () => {
  it('stays with the order of a guest when the address goes, fills the registration in, and goes with it', async () => {
    const server = browser();
    await ordered();
    expect(app.useDraft.getState()).toEqual({ owner: 'guest1', method: 'courier' });
    expect(app.readAttempt()).toMatchObject({ userId: 'guest1', orderId: 'o2', addressed: true, provider: 'stripe', opened: true });
    expect(JSON.parse(note()!)).toEqual({ userId: 'guest1', sid: 's1', orderId: 'o2', email: 'ann@example.com' });
    expect(JSON.stringify([{ ...localStorage, [app.ORDER_EMAIL_KEY]: '' }, { ...sessionStorage }])).not.toMatch(/Prosta|ann@example/);
    const router = await reload('/orders/o2');
    await click(await main().findByRole('link', { name: 'Create an account' }));
    expect(await email()).toBe('ann@example.com');
    expect(JSON.stringify(router.state.location.state)).not.toContain('ann@');
    fireEvent.change(main().getByLabelText('Password'), { target: { value: 'Abcdefgh12' } });
    await click(main().getByRole('button', { name: 'Create account' }));
    await waitFor(() => expect(router.state.location.pathname).toBe('/orders/o2'));
    await screen.findByText(/You are the same customer as before/);
    await waitFor(() => expect(main().queryByText('Keep this order in an account')).toBeNull());
    expect(note()).toBeNull();
    expect(server.user).toBe('guest1');
  });

  it('is filled in at /register too, and may be replaced', async () => {
    browser();
    await ordered();
    await reload('/register');
    expect(await email()).toBe('ann@example.com');
    fireEvent.change(main().getByLabelText('Email'), { target: { value: '' } });
    expect(await email()).toBe('');
  });

  it('is not filled in for another order', async () => {
    browser();
    await ordered();
    await reload('/orders/o1');
    await click(await main().findByRole('link', { name: 'Create an account' }));
    expect(await email()).toBe('');
  });

  it.each([
    ['an account', 'ann', undefined],
    ['somebody the server could not tell about', 'guest1', 503],
  ])('is not kept for %s', async (_name, user, fail) => {
    const server = browser(user);
    server.fail[ME] = fail;
    await ordered();
    expect(note()).toBeNull();
  });

  it('goes when the guest signs out', async () => {
    browser();
    await ordered();
    await act(() => app.session.signOut());
    expect(note()).toBeNull();
  });

  it.each([
    ['another guest', (server: ReturnType<typeof browser>) => void (server.user = 'guest2')],
    ['nobody', (server: ReturnType<typeof browser>) => void (server.user = '')],
    ['the same user, whose registration this page never heard of', (server: ReturnType<typeof browser>) => server.promote()],
  ])('goes when the page is opened by %s', async (_name, change) => {
    const server = browser();
    await ordered();
    expect(note()).not.toBeNull();
    change(server);
    await reload('/register');
    await waitFor(() => expect(app.session.state.getState().status).not.toBe('checking'));
    expect(note()).toBeNull();
    expect(app.orderEmail()).toBeUndefined();
  });

  it('stays while the session cannot be reached', async () => {
    const server = browser();
    await ordered();
    server.fail['/accounts/session/refresh'] = 503;
    await reload('/register');
    await waitFor(() => expect(app.session.state.getState().status).toBe('unreachable'));
    expect(note()).not.toBeNull();
  });
});

describe('the offer at the order', () => {
  it.each([
    ['en', true, 'Create an account now and your orders, their returns and your points stay with you.'],
    ['en', false, 'Create an account now and your orders and their returns stay with you.'],
    ['pl', true, 'Załóż teraz konto, a twoje zamówienia, ich zwroty i punkty zostaną z tobą.'],
    ['pl', false, 'Załóż teraz konto, a twoje zamówienia i ich zwroty zostaną z tobą.'],
  ] as const)('says in %s what stays, with points switched on: %s', async (lang, points, words) => {
    const server = browser();
    server.points = points;
    open('/orders/o1', lang);
    expect(await main().findByText(words)).toBeTruthy();
    await waitFor(() => expect(server.count('/loyalty/mine')).toBe(1));
    if (!points) expect(main().queryByText(/points|punkty/)).toBeNull();
  });

  it('is not made to an account', async () => {
    const server = browser('ann');
    open('/orders/o1');
    await main().findByText('Order summary');
    await waitFor(() => expect(server.count(ME)).toBeGreaterThan(0));
    expect(main().queryByText('Keep this order in an account')).toBeNull();
  });

  it('is taken back where the server registers no guests; the number is still to be kept', async () => {
    browser();
    open('/orders/o1');
    await main().findByText('Keep this order in an account');
    act(() => app.session.state.setState({ guestsCannotRegister: true }));
    expect(main().queryByRole('link', { name: 'Create an account' })).toBeNull();
    expect(main().getByText(/Keep the order number N-o1/)).toBeTruthy();
  });

  it.each([
    ['en', 'Create an account and they stay yours.'],
    ['pl', 'Załóż konto, a zostaną z tobą.'],
  ] as const)('is made at the points too, in %s', async (lang, words) => {
    browser().points = true;
    const router = open('/account/loyalty', lang);
    await click(await main().findByRole('link', { name: words }));
    expect(router.state.location).toMatchObject({ pathname: '/register', state: { from: '/account/loyalty' } });
  });
});

describe('signing out', () => {
  const press = async (lang: 'en' | 'pl' = 'en') => click(await header().findByRole('button', { name: app.accountText[lang].signOut }));

  it.each(['en', 'pl'] as const)('asks a guest with orders first, in %s', async (lang) => {
    const server = browser();
    open('/orders/o1', lang);
    const x = app.accountText[lang];
    await press(lang);
    const dialog = within(await screen.findByRole('dialog', { name: x.leaveTitle }));
    expect(dialog.getByText(`${x.leaveOrders} ${x.leaveKeep}`)).toBeTruthy();
    await click(dialog.getAllByRole('button', { name: x.leaveStay }).at(-1)!);
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
    expect(server.count(LOGOUT)).toBe(0);
    await press(lang);
    await click(within(await screen.findByRole('dialog')).getByRole('button', { name: x.leaveAnyway }));
    await waitFor(() => expect(app.session.state.getState().status).toBe('signedOut'));
    expect(server.count(LOGOUT)).toBe(1);
  });

  it('leads to registering instead', async () => {
    const server = browser();
    const router = open('/orders/o1');
    await press();
    await click(within(await screen.findByRole('dialog')).getByRole('link', { name: 'Create an account' }));
    expect(router.state.location.pathname).toBe('/register');
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
    expect(server.count(LOGOUT)).toBe(0);
  });

  it.each(['/register', '/signin'])('leads from %s to registering with what that page was given', async (path) => {
    browser();
    const given = { from: '/checkout', order: 'o1' };
    app.useSettings.setState({ lang: 'en' });
    const router = createMemoryRouter(app.routes, { initialEntries: [{ pathname: path, state: given }] });
    render(<RouterProvider router={router} />);
    await press();
    await click(within(await screen.findByRole('dialog')).getByRole('link', { name: 'Create an account' }));
    expect(router.state.location).toMatchObject({ pathname: '/register', state: given });
  });

  it.each([
    ['the orders', ORDERS],
    ['who this is', ME],
  ])('asks when the server does not tell %s', async (_name, url) => {
    const server = browser();
    server.fail[url] = 503;
    open('/products');
    await press();
    expect((await screen.findByRole('dialog')).textContent).toContain(app.accountText.en.leaveUnread);
    expect(server.count(LOGOUT)).toBe(0);
  });

  it.each([
    ['a guest without orders', 'guest1', 1],
    ['an account, whose orders are not looked at', 'ann', 0],
  ])('does not ask %s', async (_name, user, lists) => {
    const server = browser(user);
    if (user === 'guest1') server.orders = {};
    open('/products');
    await press();
    await waitFor(() => expect(app.session.state.getState().status).toBe('signedOut'));
    expect(server.count(ORDERS)).toBe(lists);
    expect(screen.queryByRole('dialog')).toBeNull();
  });

  it('takes the question back once another tab made the guest an account', async () => {
    const server = browser();
    open('/products');
    await press();
    await screen.findByRole('dialog');
    server.promote();
    await act(async () => void (await app.session.retry()));
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
    expect(server.count(LOGOUT)).toBe(0);
  });
});

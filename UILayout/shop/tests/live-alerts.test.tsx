import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { createHashRouter, createMemoryRouter, RouterProvider } from 'react-router';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { card, family, json, refuse } from './live-fixtures';

const TOKEN = 'T'.repeat(43);
const STOP = '/wishes/alerts/stop';

interface Alert {
  id: string;
  product_id: string;
  kind: 'stock' | 'price';
  target?: number;
  price?: number;
  currency?: string;
  asked_at: string;
}

interface Server {
  /** Who the refresh cookie signs in; empty is nobody. */
  user: string;
  guests: Set<string>;
  alerts: Record<string, Alert[]>;
  canAsk: boolean;
  /** What every call of the alerts answers instead. */
  absent?: number;
  /** What asking answers instead. */
  askFails?: number;
  /** What the stop link answers. */
  stopAnswers: number;
  available: number;
  profile: Record<string, { email: string; verified: boolean }>;
  /** A read or an ask sent while this is pending is answered when it settles. */
  held?: Promise<void>;
  /** A list sent while this is pending is answered when it settles, as it was when sent. */
  heldList?: Promise<void>;
  calls: { url: string; method: string; body?: Record<string, unknown>; headers: Record<string, string> }[];
}

let app: Awaited<ReturnType<typeof modules>>;
let unwatch: (() => void) | undefined;

async function modules() {
  return {
    ...(await import('../src/live/routes')),
    ...(await import('../src/live/account/session')),
    ...(await import('../src/live/account/mailLink')),
    ...(await import('../src/state/settings')),
  };
}

beforeEach(async () => {
  vi.resetModules();
  app = await modules();
  app.useSettings.setState({ lang: 'en' });
});

afterEach(() => {
  cleanup();
  unwatch?.();
  unwatch = undefined;
  app.session.close();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  localStorage.clear();
  sessionStorage.clear();
  window.history.replaceState(null, '', '/');
});

function serve(extra: Partial<Server> = {}) {
  const server: Server = { user: 'ann', guests: new Set(), alerts: {}, canAsk: true, stopAnswers: 204, available: 0, profile: {}, calls: [], ...extra };
  vi.stubGlobal('fetch', async (url: string, init: RequestInit = {}) => {
    const method = init.method ?? 'GET';
    const body = typeof init.body === 'string' ? JSON.parse(init.body) : undefined;
    server.calls.push({ url, method, body, headers: (init.headers ?? {}) as Record<string, string> });
    if (url === 'config.json') return json({ api_key: 'browser-key' });
    if (url === '/accounts/session/login') server.user = body.email;
    if (url === '/accounts/session/logout') {
      server.user = '';
      return new Response(null, { status: 204 });
    }
    if (url.startsWith('/accounts/session/')) return server.user ? json({ user_id: server.user, token: 'access' }) : json({}, 401);
    const user = server.user;
    if (url === '/accounts/me') return json({ identities: [{ provider: server.guests.has(user) ? 'guest' : 'password', subject: 's' }] });
    if (url === '/accounts/customer-profile') {
      const held = server.profile[user];
      return json({ contact_email: held?.email ?? '', ...(held?.verified && { contact_email_verified_at: '2026-12-01T00:00:00Z' }) });
    }
    const variants = [{ id: 'a', price: 20_000, currency: 'PLN', available: server.available }];
    if (url.startsWith('/store/families/cards')) return json([{ product_ids: body.product_ids, card: card('fa', variants) }]);
    if (url.startsWith('/store/families/')) return json(family('fa', variants));
    if (url === STOP) return server.stopAnswers === 204 ? new Response(null, { status: 204 }) : refuse(server.stopAnswers);
    if (url.startsWith('/wishes/mine')) return json({ items: [] });
    if (!url.startsWith('/wishes/alerts')) return refuse(404);
    if (server.absent) return refuse(server.absent);
    await server.held;
    const mine = (server.alerts[user] ??= []);
    if (method === 'GET') {
      const answer = json({ items: mine, can_ask: server.canAsk });
      await server.heldList;
      return answer;
    }
    if (method === 'DELETE') {
      server.alerts[user] = mine.filter((alert) => url !== `/wishes/alerts/${alert.id}`);
      return new Response(null, { status: 204 });
    }
    if (server.askFails) return refuse(server.askFails);
    const alert: Alert = { id: `${user}-${body.kind}`, product_id: body.product_id, kind: body.kind, ...(body.kind === 'price' && { target: body.target, price: 20_000, currency: 'PLN' }), asked_at: '2026-12-23T00:00:00Z' };
    server.alerts[user] = [alert, ...mine.filter((other) => other.kind !== body.kind)];
    return json(alert);
  });
  return server;
}

function open(path: string) {
  const router = createMemoryRouter(app.routes, { initialEntries: [path] });
  render(<RouterProvider router={router} />);
  return router;
}
const main = () => within(screen.getByRole('main'));
const button = (name: string | RegExp) => main().findByRole('button', { name });
const press = (element: HTMLElement) => act(async () => void fireEvent.click(element));
const signIn = (user: string) => act(async () => void (await app.session.signIn('login', { email: user })));
const signOut = () => act(async () => void (await app.session.signOut()));
const wishes = (server: Server) => server.calls.filter((call) => call.url.startsWith('/wishes/alerts'));
const asked = (server: Server) => wishes(server).filter((call) => call.method === 'POST');
const gate = () => {
  let release!: () => void;
  const held = new Promise<void>((resolve) => (release = resolve));
  return { held, release };
};
const settle = () => act(() => new Promise((done) => setTimeout(done, 30)));
const priceSwitch = () => main().findByRole('switch', { name: /price/i });

describe('a visitor', () => {
  it('is led to sign in, with no guest account, and comes back to the product', async () => {
    const server = serve({ user: '' });
    const router = open('/product/a');
    await press(await main().findByRole('link', { name: 'Sign in to get an email when it is back' }));
    expect(router.state.location.pathname).toBe('/signin');
    expect(router.state.location.state).toEqual({ from: '/product/a' });
    expect(server.calls.filter((call) => call.url === '/accounts/session/guest')).toEqual([]);
    expect(wishes(server)).toEqual([]);
  });
});

describe('the alerts of a product', () => {
  it('asks for stock and stops, and tells an unverified user that no mail comes before', async () => {
    const server = serve({ profile: { ann: { email: 'ann@example.com', verified: false } } });
    open('/product/a');
    await press(await button('Email me when it is back'));
    expect(asked(server)[0]!.body).toEqual({ product_id: 'a', kind: 'stock' });
    expect(await button('We will email you when it is back')).toBeTruthy();
    expect(await main().findByText('No email comes until your contact address is verified.')).toBeTruthy();
    expect(main().getByRole('button', { name: 'Send the verification mail' })).toBeTruthy();
    await press(main().getByRole('button', { name: 'Stop the back-in-stock email' }));
    expect(server.alerts.ann).toEqual([]);
    expect(await button('Email me when it is back')).toBeTruthy();
  });

  it('leads a guest without an address to the profile, and says nothing to a verified user', async () => {
    const open_ = { id: '1', product_id: 'a', kind: 'stock' as const, asked_at: '' };
    serve({ user: 'guest-1', guests: new Set(['guest-1']), alerts: { 'guest-1': [open_] } });
    open('/product/a');
    expect(await main().findByRole('link', { name: 'Add your email address in your profile' })).toBeTruthy();
    cleanup();
    serve({ user: 'guest-1', alerts: { 'guest-1': [open_] }, profile: { 'guest-1': { email: 'g@example.com', verified: true } } });
    open('/product/a');
    await button('We will email you when it is back');
    await settle();
    expect(main().queryByText(/No email comes/)).toBeNull();
  });

  it('asks for stock only while the variant cannot be bought', async () => {
    serve({ available: 3 });
    open('/product/a');
    await priceSwitch();
    expect(main().queryByRole('button', { name: 'Email me when it is back' })).toBeNull();
  });

  it('takes a target as each language writes it, below the price, in minor units', async () => {
    const server = serve();
    app.useSettings.setState({ lang: 'pl' });
    open('/product/a');
    const toggle = await main().findByRole('switch', { name: /cena spadnie/ });
    const field = main().getByLabelText(/Dopiero przy tej cenie lub niższej \(PLN\)/);
    for (const [typed, word] of [['abc', 'Wpisz kwotę'], ['0', 'Wpisz kwotę'], ['200', 'niższą od obecnej']] as const) {
      fireEvent.change(field, { target: { value: typed } });
      await press(toggle);
      expect(main().getByText(new RegExp(word))).toBeTruthy();
    }
    expect(asked(server)).toEqual([]);
    fireEvent.change(field, { target: { value: '149,50' } });
    await press(toggle);
    expect(asked(server)[0]!.body).toEqual({ product_id: 'a', kind: 'price', target: 14_950 });
    expect(await main().findByText(/149,50\szł lub mniej/)).toBeTruthy();
    expect((field as HTMLInputElement).value).toBe('149,50');
  });

  it.each([409, 400])('reads the list again after %i, and shows the alert that is open', async (status) => {
    const server = serve({ askFails: status });
    open('/product/a');
    const ask = await button('Email me when it is back');
    // Asked in another tab meanwhile.
    server.alerts.ann = [{ id: '1', product_id: 'a', kind: 'stock', asked_at: '' }];
    const reads = () => wishes(server).filter((call) => call.method === 'GET').length;
    const before = reads();
    await press(ask);
    await button('We will email you when it is back');
    expect(reads()).toBe(before + 1);
    expect(screen.queryByText(/not saved|can be bought again/)).toBeNull();
  });

  it('keeps an alert taken while the list was being read again', async () => {
    const server = serve({ askFails: 409 });
    open('/product/a');
    const ask = await button('Email me when it is back');
    const slow = gate();
    server.heldList = slow.held;
    await press(ask);
    await waitFor(() => expect(wishes(server).filter((call) => call.method === 'GET')).toHaveLength(2));
    server.askFails = undefined;
    server.heldList = undefined;
    const toggle = await priceSwitch();
    await press(toggle);
    await waitFor(() => expect((toggle as HTMLInputElement).checked).toBe(true));
    await act(async () => slow.release());
    await settle();
    expect((toggle as HTMLInputElement).checked).toBe(true);
  });

  it('says of a price alert on a sold-out variant that the mail waits for it too', async () => {
    serve();
    open('/product/a');
    await priceSwitch();
    expect(main().getByText(/the price email also waits/)).toBeTruthy();
  });

  it('hides the asking when the shop takes none any more, or has none, and breaks nothing else', async () => {
    const server = serve({ askFails: 409 });
    open('/product/a');
    const ask = await button('Email me when it is back');
    server.canAsk = false;
    await press(ask);
    await waitFor(() => expect(main().queryByRole('button', { name: 'Email me when it is back' })).toBeNull());
    expect(main().queryByRole('switch')).toBeNull();
    for (const absent of [404, 403]) {
      cleanup();
      const none = serve({ absent });
      open('/product/a');
      await button(/Save to wishlist/);
      await settle();
      expect(wishes(none).length).toBeGreaterThan(0);
      expect(main().queryByRole('switch')).toBeNull();
      expect(main().queryByRole('button', { name: 'Email me when it is back' })).toBeNull();
    }
  });
});

describe('an answer that arrives after another user signed in', () => {
  const open_ = { id: '1', product_id: 'a', kind: 'stock' as const, asked_at: '' };

  it.each(['after a sign-out', 'taking over at once'])('is not drawn for them, %s: a read', async (how) => {
    const first = gate();
    const server = serve({ alerts: { ann: [open_], bob: [] }, held: first.held });
    open('/product/a');
    await waitFor(() => expect(wishes(server)).toHaveLength(1));
    if (how === 'after a sign-out') await signOut();
    server.held = undefined;
    await signIn('bob');
    await button('Email me when it is back');
    // Ann's answer arrives now, with her alert.
    await act(async () => first.release());
    await settle();
    expect(main().queryByRole('button', { name: 'We will email you when it is back' })).toBeNull();
  });

  it('is not drawn or told to them: an ask', async () => {
    const server = serve({ alerts: { ann: [], bob: [] } });
    open('/product/a');
    const ask = await button('Email me when it is back');
    const slow = gate();
    server.held = slow.held;
    await press(ask);
    await waitFor(() => expect(asked(server)).toHaveLength(1));
    await signOut();
    server.held = undefined;
    await signIn('bob');
    await button('Email me when it is back');
    await act(async () => slow.release());
    await settle();
    expect(screen.queryByText('Alert saved')).toBeNull();
    expect(main().getByRole('button', { name: 'Email me when it is back' })).toBeTruthy();
    expect(asked(server)).toHaveLength(1);
  });
});

describe('the page of alerts', () => {
  it('names each alert with its price and removes one', async () => {
    const server = serve({ alerts: { ann: [{ id: '7', product_id: 'a', kind: 'price', price: 25_000, currency: 'PLN', asked_at: '' }] } });
    open('/account/alerts');
    expect(await main().findByRole('link', { name: 'Name fa' })).toBeTruthy();
    expect(main().getByText(/costs less than PLN\s250\.00/)).toBeTruthy();
    expect(await main().findByText(/No email comes/)).toBeTruthy();
    await press(main().getByRole('button', { name: 'Remove alert for Name fa' }));
    expect(server.alerts.ann).toEqual([]);
    expect(await main().findByText('Nothing on watch yet')).toBeTruthy();
  });
});

describe('the stop link', () => {
  /** As `main.tsx` starts the app. */
  async function load(server: Server) {
    window.history.replaceState(null, '', `/#/stop-alerts?token=${TOKEN}`);
    const entries = window.history.length;
    unwatch = app.watchMailLinks();
    render(<RouterProvider router={createHashRouter(app.routes)} />);
    expect(window.location.hash).toBe('#/stop-alerts');
    expect(window.history.length).toBe(entries);
    await button('Stop these alerts');
    await settle();
    return server;
  }
  const stored = () => JSON.stringify([{ ...localStorage }, { ...sessionStorage }, window.history.state]);

  it('stops nothing on the visit; the button sends the token in the body alone, without a user', async () => {
    const said = (['log', 'info', 'warn', 'error', 'debug'] as const).map((level) => vi.spyOn(console, level));
    const server = await load(serve({ user: '' }));
    expect(wishes(server)).toEqual([]);
    expect(stored()).not.toContain(TOKEN);
    await press(main().getByRole('button', { name: 'Stop these alerts' }));
    expect(await main().findByRole('heading', { name: 'These alerts are stopped' })).toBeTruthy();
    const carrying = server.calls.filter((call) => JSON.stringify(call).includes(TOKEN));
    expect(carrying.map((call) => [call.url, call.body])).toEqual([[STOP, { token: TOKEN }]]);
    expect(carrying[0]!.headers).not.toHaveProperty('Authorization');
    expect(stored()).not.toContain(TOKEN);
    expect(JSON.stringify(said.flatMap((spy) => spy.mock.calls))).not.toContain(TOKEN);
  });

  it('says of a dead token only that the link no longer works', async () => {
    await load(serve({ stopAnswers: 404 }));
    await press(main().getByRole('button', { name: 'Stop these alerts' }));
    expect(await main().findByRole('heading', { name: 'This link no longer works' })).toBeTruthy();
  });

  it('keeps the token for another try when nobody answered', async () => {
    const server = await load(serve({ stopAnswers: 503 }));
    await press(main().getByRole('button', { name: 'Stop these alerts' }));
    expect(await main().findByText('Your alerts were not stopped')).toBeTruthy();
    server.stopAnswers = 204;
    await press(main().getByRole('button', { name: 'Stop these alerts' }));
    expect(await main().findByRole('heading', { name: 'These alerts are stopped' })).toBeTruthy();
  });
});

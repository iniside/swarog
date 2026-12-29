import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { createHashRouter, RouterProvider } from 'react-router';
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import { card, family, json, refuse, refuseAt } from './live-fixtures';

const { left } = vi.hoisted(() => ({ left: vi.fn() }));
vi.mock('../src/live/checkout/leave', () => ({ leave: left }));

const SAVING = '0b9f4a52-7a35-4c0e-9d5e-3b1f2a7c8d90';
const visa = (id: string, last_four: string) => ({ id, brand: 'visa', last_four, expiry_month: 8, expiry_year: 2028, state: 'active' });
const home = { recipient: 'Ann Smith', line1: 'Prosta 1', line2: '', postal_code: '00-001', city: 'Warsaw', country: 'PL', phone: '' };

type Body = Record<string, unknown>;
interface Server {
  user: string;
  guest: boolean;
  offers: object[] | number;
  /** The version of the text agreed to, or a refusal. */
  consent: string | number;
  cards: object[];
  addresses: object[];
  /** A piece in the subscription. */
  unit: number;
  /** What a start answers instead, once each. */
  starts: ([number, string] | 'lost')[];
  /** The subscriptions made, by key. */
  made: Map<string, Body>;
  /** The state a start answers with. */
  state: string;
  /** Starts are answered when it settles. */
  held?: Promise<void>;
  calls: { url: string; method: string; body?: Body }[];
}

let app: Awaited<ReturnType<typeof modules>>;
let router: ReturnType<typeof createHashRouter>;

async function modules() {
  return { ...(await import('../src/live/routes')), ...(await import('../src/live/account/session')), ...(await import('../src/live/savingReturn')), ...(await import('../src/state/settings')) };
}

function serve(extra: Partial<Server> = {}) {
  const server: Server = {
    user: 'ann',
    guest: false,
    offers: [{ product_id: 'a', discount_percent: 10, rhythms: [1, 3] }],
    consent: 'v1',
    cards: [visa('m1', '1881')],
    addresses: [{ id: 'h', label: 'Home', address: home, is_default: true }, { id: 'w', label: 'Work', address: { ...home, line1: 'Nowa 2' }, is_default: false }],
    unit: 900,
    starts: [],
    made: new Map(),
    state: 'starting',
    calls: [],
    ...extra,
  };
  vi.stubGlobal('fetch', async (url: string, init: RequestInit = {}) => {
    const method = init.method ?? 'GET';
    const body = typeof init.body === 'string' ? (JSON.parse(init.body) as Body) : undefined;
    server.calls.push({ url, method, body });
    if (url === 'config.json') return json({ api_key: 'browser-key' });
    if (url === '/accounts/session/login') server.user = 'ann';
    if (url.startsWith('/accounts/session/')) return server.user ? json({ user_id: server.user, token: `t-${server.user}`, access_expires_in_secs: 900 }) : refuseAt(url, 401);
    if (url === '/accounts/me') return json({ identities: [{ provider: server.guest ? 'guest' : 'password', subject: 'ann@example.com' }] });
    if (url === '/payments/provider') return json({ armed: true });
    if (url === '/payments/methods') return json({ methods: server.cards });
    if (url.startsWith('/payments/consents/')) return json({ version: 'c1', language: url.split('/').at(-1), text: 'Card text' });
    if (url === '/payments/savings') return json({ saving_id: SAVING, url: `/payments/pretended/${SAVING}` }, 201);
    if (url === `/payments/savings/${SAVING}`) return json({ id: SAVING, state: 'saved', method: server.cards.at(-1) });
    if (url === '/shipping/addresses' && method === 'POST') {
      const made = { id: 'n', label: '', address: home, is_default: true };
      server.addresses.push(made);
      return json(made, 201);
    }
    if (url === '/shipping/addresses') return json(server.addresses);
    if (url === '/store/delivery-methods') return json([{ key: 'courier', names: { en: 'Courier', pl: 'Kurier' }, price: 1500, currency: 'EUR', estimated_days: 2 }, { key: 'box', names: { en: 'Locker' }, price: 900, currency: 'EUR', estimated_days: 4, kind: 'locker' }]);
    if (url === '/store/families/cards') return json([{ product_ids: ['a'], card: card('f', [{ id: 'a' }], { name: 'Oil', names: { en: 'Oil', pl: 'Olej' } }) }]);
    if (url === '/store/families/f' || url === '/store/families/a') return json(family('f', [{ id: 'a' }], { names: { en: 'Oil', pl: 'Olej' } }));
    if (url === '/subscriptions/offers/list') return typeof server.offers === 'number' ? refuse(server.offers) : json(server.offers);
    if (url === '/subscriptions/mine') return json([]);
    if (url.startsWith('/subscriptions/consents/')) {
      const language = url.split('/').at(-1);
      return typeof server.consent === 'number' ? refuse(server.consent) : json({ version: server.consent, language, text: `Text ${server.consent} in ${language}` });
    }
    if (url === '/subscriptions/price') {
      const products = server.unit * (body!.quantity as number);
      return json({ currency: 'EUR', discount_percent: 10, list_price: 1000, unit_price: server.unit, products_total: products, delivery: 1500, total: products + 1500 });
    }
    if (url === '/subscriptions') {
      await server.held;
      const answer = server.starts.shift();
      if (Array.isArray(answer)) return refuse(...answer);
      const { idempotency_key: key, subscription } = body as { idempotency_key: string; subscription: Body };
      server.made.set(key, subscription);
      if (answer === 'lost') throw new TypeError('timed out');
      return json({ id: 's1', state: server.state }, 201);
    }
    return refuse(404, 'unknown operation');
  });
  return server;
}

/** A tab opened at the address: the modules are loaded anew, the storage of the tab is what it was. */
async function open(address = '/#/subscribe/a?rhythm=3&quantity=2', lang: 'en' | 'pl' = 'en') {
  vi.resetModules();
  window.history.replaceState(null, '', address);
  app = await modules();
  app.useSettings.setState({ lang });
  app.takeSavingReturn();
  router = createHashRouter(app.routes);
  render(<RouterProvider router={router} />);
}
function shut() {
  cleanup();
  app.session.close();
}

const press = async (name: string | RegExp) => {
  const found = await screen.findByRole('button', { name });
  await act(async () => void fireEvent.click(found));
};
const checked = async (name: string | RegExp) => ((await screen.findByRole('radio', { name })) as HTMLInputElement).checked;
const agree = async () => fireEvent.click(await screen.findByLabelText('I have read this and I agree'));
const sent = (server: Server) => server.calls.filter(({ url }) => url === '/subscriptions').map(({ body }) => body!);
const START = 'Subscribe and pay €33.00';

beforeAll(async () => void (await modules()), 60_000);
beforeEach(() => left.mockReset());
afterEach(() => {
  shut();
  vi.unstubAllGlobals();
  localStorage.clear();
  sessionStorage.clear();
  window.history.replaceState(null, '', '/');
});

describe('the product page', () => {
  it('offers one time or again and again, and leads to the start with what was chosen', async () => {
    serve();
    await open('/#/product/f');
    fireEvent.click(await screen.findByRole('radio', { name: /^Subscribe/ }));
    expect(screen.getByText(/^10% off each delivery/)).toBeTruthy();
    fireEvent.change(screen.getByLabelText('How often'), { target: { value: '3' } });
    fireEvent.change(screen.getByLabelText('Quantity in each delivery'), { target: { value: '2' } });
    expect(screen.getByRole('link', { name: 'Go on with the subscription' }).getAttribute('href')).toBe('#/subscribe/a?rhythm=3&quantity=2');
  });

  it.each<[string, Partial<Server>]>([
    ['nothing is offered', { offers: [] }],
    ['the service is older', { offers: 404 }],
    ['the key may not ask', { offers: 403 }],
    ['the service does not answer', { offers: 503 }],
    ['the key knows the offers and not the start', { consent: 403 }],
  ])('shows no offer and no error when %s', async (_, extra) => {
    const server = serve(extra);
    await open('/#/product/f');
    await screen.findByRole('heading', { name: 'Oil' });
    await waitFor(() => expect(server.calls.some(({ url }) => url === '/subscriptions/offers/list')).toBe(true));
    await act(async () => void (await new Promise((done) => setTimeout(done, 20))));
    expect(screen.queryByRole('radio', { name: /^Subscribe/ })).toBeNull();
    expect(screen.queryByText('The offer did not load')).toBeNull();
  });
});

describe('the start page', () => {
  it('says that a product is not offered', async () => {
    serve({ consent: 404 });
    await open();
    await screen.findByText('This product has no subscription now');
  });

  it('starts what is shown, once for two presses, and leads to the subscriptions', async () => {
    let answer = () => {};
    const server = serve({ held: new Promise<void>((done) => (answer = done)) });
    await open();
    await agree();
    const button = await screen.findByRole('button', { name: START });
    expect(screen.queryByRole('radio', { name: /Locker/ })).toBeNull();
    await act(async () => {
      fireEvent.click(button);
      fireEvent.click(button);
    });
    await act(async () => answer());
    await screen.findByText('The subscription has started');
    expect(sent(server)).toHaveLength(1);
    expect(sent(server)[0]!.subscription).toEqual({ product_id: 'a', quantity: 2, rhythm_months: 3, delivery_method: 'courier', address_id: 'h', method_id: 'm1', shown_total: 3300, currency: 'EUR', consent_version: 'v1', language: 'en' });
    expect(Object.keys(sessionStorage).filter((name) => name.startsWith('kovan-live-subscribing'))).toEqual([]);
  });

  describe.each([
    ['once the page is there again', true],
    ['while the page is still being read', false],
  ])('left while the start is on its way and opened again, answered %s', (_, seen) => {
    async function leaveAndReturn(extra: Partial<Server> = {}) {
      let answer = () => {};
      const server = serve({ held: new Promise<void>((done) => (answer = done)), ...extra });
      await open();
      await agree();
      await press(START);
      await act(async () => void (await router.navigate('/wishlist')));
      expect(screen.queryByLabelText('How often')).toBeNull();
      await act(async () => {
        await router.navigate('/subscribe/a?rhythm=1&quantity=5');
        if (!seen) answer();
      });
      if (seen) {
        expect(((await screen.findByLabelText('How often')) as HTMLSelectElement).disabled).toBe(true);
        expect(screen.queryByText('We could not confirm the start')).toBeNull();
        await act(async () => answer());
      }
      return server;
    }

    it('goes where a started one goes, with one subscription', async () => {
      const server = await leaveAndReturn();
      await screen.findByText('The subscription has started');
      expect(location.hash).toBe('#/account/subscriptions');
      expect(sent(server)).toHaveLength(1);
      expect(server.made.size).toBe(1);
    });

    it('tells a refusal and frees the choice', async () => {
      const server = await leaveAndReturn({ starts: [[409, 'method_unusable: gone']] });
      await screen.findByText('The subscription did not start');
      await agree();
      await press('Subscribe and pay €60.00');
      await screen.findByText('The subscription has started');
      expect(sent(server)).toHaveLength(2);
      expect(server.made.size).toBe(1);
      expect(sent(server)[1]!.subscription).toMatchObject({ quantity: 5, rhythm_months: 1 });
    });

    it('sends the very same again when the answer was lost', async () => {
      const server = await leaveAndReturn({ starts: ['lost'] });
      await screen.findByText('We could not confirm the start');
      await press(START);
      await screen.findByText('The subscription has started');
      expect(sent(server)[1]).toEqual(sent(server)[0]);
      expect(server.made.size).toBe(1);
    });
  });

  it('says once that it has started', async () => {
    serve();
    await open();
    await agree();
    await press(START);
    await screen.findByText('The subscription has started');
    // Reloaded: the entry of the history keeps its state.
    expect((window.history.state as { usr?: unknown } | null)?.usr ?? undefined).toBeUndefined();
    await act(async () => void (await router.navigate('/wishlist')));
    await act(async () => void (await router.navigate(-1)));
    await screen.findByRole('heading', { name: 'Subscriptions' });
    expect(screen.queryByText('The subscription has started')).toBeNull();
  });

  it('asks for the agreement before anything is sent', async () => {
    const server = serve();
    await open();
    await press(START);
    expect(screen.getByRole('alert').textContent).toBe('Tick the box to go on.');
    expect(sent(server)).toHaveLength(0);
  });

  it('leads somebody signed out through signing in and back, with the choice', async () => {
    serve({ user: '' });
    await open();
    await screen.findByText('Sign in to subscribe');
    await act(async () => void fireEvent.click(within(screen.getByRole('main')).getByRole('link', { name: 'Sign in' })));
    fireEvent.change(await screen.findByLabelText(/^Email/), { target: { value: 'ann@example.com' } });
    fireEvent.change(screen.getByLabelText(/^Password/), { target: { value: 'long enough words' } });
    await act(async () => void fireEvent.submit(screen.getByLabelText(/^Password/).closest('form')!));
    await screen.findByRole('button', { name: START });
    expect(location.hash).toContain('/subscribe/a?rhythm=3&quantity=2');
  });

  it('a guest is asked for an account', async () => {
    serve({ guest: true });
    await open();
    await screen.findByText(/You are visiting without an account/);
    expect(screen.queryByRole('button', { name: /^Subscribe and pay/ })).toBeNull();
  });

  it('without a card leads through saving one and back, with the choice and the new card', async () => {
    const server = serve({ cards: [] });
    await open();
    await screen.findByText(/You have no saved card/);
    fireEvent.click(await screen.findByRole('radio', { name: /^Work/ }));
    await press('Save a card');
    fireEvent.click(await within(screen.getByRole('dialog')).findByLabelText('I have read this and I agree'));
    await press('Go to the provider');
    const back = server.calls.find(({ url }) => url === '/payments/savings')!.body!.return_url as string;
    expect(left).toHaveBeenCalledTimes(1);
    shut();
    server.cards = [visa('m1', '1881'), visa('m2', '4242')];
    const url = new URL(back);
    await open(`${url.pathname}?payment_saving=${SAVING}${url.hash}`);
    await waitFor(async () => expect(await checked(/4242/)).toBe(true));
    expect(await checked(/^Work/)).toBe(true);
    expect((screen.getByLabelText('How often') as HTMLSelectElement).value).toBe('3');
    expect(location.search).toBe('');
    await agree();
    await press(START);
    await screen.findByText('The subscription has started');
    expect(sent(server)[0]!.subscription).toMatchObject({ method_id: 'm2', address_id: 'w', rhythm_months: 3, quantity: 2 });
  });

  it('without an address asks for one, and nothing is sent before it', async () => {
    const server = serve({ addresses: [] });
    await open();
    await screen.findByText('Your address book is empty. Add the address to deliver to.');
    await agree();
    await press(START);
    expect(screen.getByText('Choose an address.')).toBeTruthy();
    expect(sent(server)).toHaveLength(0);
    await press('Add an address');
    expect(screen.getByRole('dialog')).toBeTruthy();
  });

  it('a price that went up is shown anew and sent only after another press', async () => {
    const server = serve();
    await open();
    await agree();
    await screen.findByRole('button', { name: START });
    server.unit = 1000;
    server.starts = [[409, 'price_changed: 3500']];
    await press(START);
    await screen.findByText(/A delivery costs more now/);
    await press('Subscribe and pay €35.00');
    await screen.findByText('The subscription has started');
    const [first, second] = sent(server);
    expect((second!.subscription as Body).shown_total).toBe(3500);
    expect(second!.idempotency_key).not.toBe(first!.idempotency_key);
  });

  it('a changed text has to be agreed to again', async () => {
    const server = serve();
    await open();
    await agree();
    await screen.findByRole('button', { name: START });
    server.consent = 'v2';
    server.starts = [[409, 'consent_changed: read it']];
    await press(START);
    await screen.findByText('Text v2 in en');
    expect((screen.getByLabelText('I have read this and I agree') as HTMLInputElement).checked).toBe(false);
    await press(START);
    expect(sent(server)).toHaveLength(1);
  });

  it.each<[string, Server['starts'][number]]>([
    ['a lost answer', 'lost'],
    ['a service that is down', [503, 'try later']],
  ])('after %s sends the very same again, also after a reload, though the offer is gone', async (_, answer) => {
    const server = serve({ starts: [answer] });
    await open();
    await agree();
    await press(START);
    await screen.findByText('We could not confirm the start');
    expect((screen.getByLabelText('How often') as HTMLSelectElement).disabled).toBe(true);
    shut();
    server.offers = [];
    server.unit = 1000;
    await open('/#/subscribe/a?rhythm=1&quantity=5');
    await press(START);
    await screen.findByText('The subscription has started');
    expect(sent(server)).toHaveLength(2);
    expect(sent(server)[1]).toEqual(sent(server)[0]);
    expect(server.made.size).toBe(1);
  });

  it('a repeat refused for good, with the offer gone since, leaves nothing to press', async () => {
    const server = serve({ starts: ['lost', [409, 'not_offered: gone']] });
    await open();
    await agree();
    await press(START);
    await screen.findByText('We could not confirm the start');
    shut();
    server.offers = [];
    await open();
    await press(START);
    await screen.findByText('The subscription did not start');
    expect(screen.getByText('This product has no subscription now')).toBeTruthy();
    expect(screen.queryByRole('button', { name: /^Subscribe and pay/ })).toBeNull();
  });

  it('a repeat that finds it ended does not say it has started', async () => {
    const server = serve({ starts: ['lost'], state: 'ended' });
    await open();
    await agree();
    await press(START);
    await screen.findByText('We could not confirm the start');
    await press(START);
    await waitFor(() => expect(location.hash).toBe('#/account/subscriptions'));
    expect(screen.queryByText('The subscription has started')).toBeNull();
    expect(sent(server)).toHaveLength(2);
  });

  it('a refused start is no open one: the choice can be changed', async () => {
    const server = serve({ starts: [[403, 'email_not_verified: verify it']] });
    await open();
    await agree();
    await press(START);
    await screen.findByText('The subscription did not start');
    expect(screen.queryByText('We could not confirm the start')).toBeNull();
    fireEvent.change(screen.getByLabelText('Quantity in each delivery'), { target: { value: '1' } });
    await press('Subscribe and pay €24.00');
    await screen.findByText('The subscription has started');
    expect(server.made.size).toBe(1);
    expect(sent(server)[1]!.idempotency_key).not.toBe(sent(server)[0]!.idempotency_key);
  });

  it('speaks Polish and agrees to the Polish text', async () => {
    const server = serve();
    await open(undefined, 'pl');
    await screen.findByText('Text v1 in pl');
    expect(screen.getByText('Olej')).toBeTruthy();
    fireEvent.click(screen.getByLabelText('Znam tę treść i wyrażam zgodę'));
    await press(/^Subskrybuj i zapłać/);
    await screen.findByText('Subskrypcja ruszyła');
    expect(sent(server)[0]!.subscription).toMatchObject({ language: 'pl' });
  });
});

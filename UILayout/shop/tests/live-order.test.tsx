import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { createMemoryRouter, RouterProvider } from 'react-router';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { CartLine } from '../src/live/cart';
import { json } from './live-fixtures';

const left = vi.hoisted(() => vi.fn());
vi.mock('../src/live/checkout/leave', () => ({ leave: left }));

const line = (id: string, extra: Partial<CartLine> = {}): CartLine => ({ productId: id, familyId: 'f', name: `Knife ${id}`, names: {}, axes: [], price: 1000, currency: 'EUR', source: 'fake', quantity: 1, ...extra });
const home = { recipient: 'Ann Smith', line1: 'Prosta 1', line2: '', postal_code: '00-001', city: 'Warsaw', country: 'PL', phone: '' };

interface Order {
  id: string;
  user: string;
  key: string;
  body: string;
  lines: { product_id: string; quantity: number }[];
  total: number;
  state: string;
  expired?: boolean;
  address?: { address: object; email: string };
  session?: string;
}
type Route = 'guest' | 'checkout' | 'address' | 'pay';

/** The store, the accounts and the shipping as far as an order needs them. */
class Shop {
  /** Who the refresh cookie signs in; empty is nobody. */
  user = '';
  price = 1000;
  available = 9;
  methods = [{ key: 'courier', names: { en: 'Courier' }, price: 1500, currency: 'EUR', estimated_days: 2 }];
  providers = ['stripe'];
  book = [{ id: 'h', label: 'Home', is_default: true, address: home as typeof home }];
  bookFull = false;
  guests = 0;
  orders: Order[] = [];
  calls: { route: string; user: string; body: Record<string, unknown> }[] = [];
  /** Carried out once, the answer lost. */
  lose = new Set<Route>();
  /** Answered with this status and not carried out. */
  fail: Partial<Record<Route, number>> = {};
  /** Runs before the checkout answers. */
  during?: () => Promise<unknown>;

  /** What anyone can still buy: every unpaid order holds its lines, its own customer's too. */
  private free(id: string) {
    const held = this.orders.filter((o) => o.state !== 'cancelled' && !o.expired).flatMap((o) => o.lines);
    return this.available - held.reduce((sum, l) => (l.product_id === id ? sum + l.quantity : sum), 0);
  }

  made = (route: string) => this.calls.filter((call) => call.route === route);

  private view(order: Order) {
    const { id, state, total, expired } = order;
    return { id, number: `N-${id}`, state, total, currency: 'EUR', ...(state === 'pending' && !expired && { payable_until: '2026-12-22T18:00:00Z' }) };
  }

  private answer(route: Route, response: Response) {
    if (this.lose.delete(route)) throw new TypeError('network');
    return response;
  }

  fetch = async (url: string, init: RequestInit = {}): Promise<Response> => {
    const method = init.method ?? 'GET';
    const user = ((init.headers ?? {}) as Record<string, string>).Authorization?.replace('Bearer ', '') ?? '';
    const body = (init.body ? JSON.parse(init.body as string) : {}) as Record<string, unknown>;
    this.calls.push({ route: `${method} ${url}`, user, body });
    if (url === 'config.json') return json({ api_key: 'browser-key' });
    if (url === '/accounts/session/guest') {
      if (this.fail.guest) return json({}, this.fail.guest);
      this.user = `guest${++this.guests}`;
      return this.answer('guest', json({ user_id: this.user, token: this.user }));
    }
    if (url === '/accounts/session/logout') return new Response(null, { status: 204 });
    if (url.startsWith('/accounts/session/')) return this.user ? json({ user_id: this.user, token: this.user }) : json({}, 401);
    if (url === '/accounts/me') return json({ identities: [{ provider: user.startsWith('guest') ? 'guest' : 'password', subject: user }] });
    if (url === '/store/products/check') {
      return json((body.product_ids as string[]).map((id) => ({ product_id: id, price: this.price, currency: 'EUR', on_sale: true, available: this.free(id) })));
    }
    if (url === '/store/delivery-methods') return json(this.methods);
    if (url === '/store/payment-providers') return json(this.providers.map((provider) => ({ provider })));
    if (url === '/shipping/addresses') return method === 'GET' ? json(this.book) : json({}, this.bookFull ? 409 : 201);
    if (url === '/store/checkout') return this.checkout(user, body);
    const [, id, action] = /^\/(?:store|shipping)\/orders\/([^/]+)(?:\/(\w+))?$/.exec(url) ?? [];
    const order = this.orders.find((o) => o.id === id && o.user === user);
    if (!order) return json({}, 404);
    if (!action) return json(this.view(order));
    if (action === 'cancel') {
      if (order.state !== 'pending' && order.state !== 'cancelled') return json({}, 409);
      order.state = 'cancelled';
      return json(this.view(order));
    }
    if (action === 'address') {
      if (this.fail.address) return json({}, this.fail.address);
      order.address = body as unknown as Order['address'];
      return this.answer('address', json({ order_id: id, status: 'awaiting', tracking: '' }));
    }
    if (this.fail.pay) return json({}, this.fail.pay);
    if (order.state !== 'pending' || order.expired || (order.session && order.session !== body.provider)) return json({ err: 'words' }, 409);
    order.session = body.provider as string;
    return this.answer('pay', json({ order_id: id, provider: order.session, redirect_url: `https://pay.example/${id}`, expires_at: '' }));
  };

  private async checkout(user: string, body: Record<string, unknown>) {
    if (this.fail.checkout) return json({}, this.fail.checkout);
    const { lines, idempotency_key: key, delivery_method: wanted, shown_total: shown } = body as { lines: Order['lines']; idempotency_key: string; delivery_method: string | null; shown_total: number };
    const same = JSON.stringify([lines, wanted]);
    let order = this.orders.find((o) => o.user === user && o.key === key);
    if (order && order.body !== same) return json({}, 409);
    if (!order) {
      const method = this.methods.find((m) => m.key === wanted);
      const total = lines.reduce((sum, l) => sum + l.quantity * this.price, 0) + (method?.price ?? 0);
      if (!method || shown !== total || lines.some((l) => l.quantity > this.free(l.product_id))) return json({ err: 'words' }, 409);
      order = { id: `o${this.orders.length + 1}`, user, key, body: same, lines, total, state: 'pending' };
      this.orders.push(order);
    }
    await this.during?.();
    return this.answer('checkout', json(this.view(order), 201));
  }
}

async function load() {
  vi.resetModules();
  const modules = {
    ...(await import('../src/live/routes')),
    ...(await import('../src/live/account/session')),
    ...(await import('../src/live/cart')),
    ...(await import('../src/live/checkout/draft')),
    ...(await import('../src/live/checkout/attempt')),
    ...(await import('../src/live/checkout/placeOrder')),
    ...(await import('../src/state/settings')),
  };
  modules.useSettings.setState({ lang: 'en' });
  loaded.push(modules);
  return modules;
}

let app: Awaited<ReturnType<typeof load>>;
const loaded: { session: { close: () => void } }[] = [];
let shop: Shop;

beforeEach(async () => {
  shop = new Shop();
  vi.stubGlobal('fetch', shop.fetch);
  app = await load();
  hold(line('a'));
  ready();
});

afterEach(() => {
  cleanup();
  for (const modules of loaded.splice(0)) modules.session.close();
  vi.unstubAllGlobals();
  localStorage.clear();
  sessionStorage.clear();
  left.mockReset();
});

function hold(...lines: CartLine[]) {
  localStorage.setItem(app.CART_KEY, JSON.stringify({ version: 1, lines }));
  app.useCart.setState({ lines });
}
/** A visitor who went on without an account up to the review. */
const ready = (extra: object = {}) => app.setDraft({ guest: true, email: 'ann@example.com', address: home, method: 'courier', ...extra });
const signIn = async (user: string) => {
  shop.user = user;
  await act(() => app.session.signIn('login', {}));
};
function open(path = '/checkout/review') {
  const router = createMemoryRouter(app.routes, { initialEntries: [path] });
  render(<RouterProvider router={router} />);
  return router;
}
/** The page opened anew in the same browser: nothing in memory survives. */
async function reload(path?: string) {
  cleanup();
  app.session.close();
  app = await load();
  return open(path);
}
const main = () => within(screen.getByRole('main'));
const button = () => main().findByRole<HTMLButtonElement>('button', { name: 'Order with obligation to pay' });
async function press() {
  await waitFor(async () => expect((await button()).disabled).toBe(false));
  fireEvent.click(await button());
}
const gone = (times = 1) => waitFor(() => expect(left).toHaveBeenCalledTimes(times), { timeout: 3000 });
const at = (router: ReturnType<typeof open>, path: string) => waitFor(() => expect(router.state.location.pathname).toBe(path), { timeout: 3000 });
const keys = () => shop.made('POST /store/checkout').map((call) => call.body.idempotency_key);
const live = () => shop.orders.filter((order) => order.state === 'pending' && !order.expired);

describe('order and pay', () => {
  it('makes the guest, the order, its address and the payment, in this order', async () => {
    open();
    await screen.findByRole('heading', { level: 1, name: 'Check your order' });
    expect(main().getByText('Prosta 1')).toBeTruthy();
    expect(main().getByText('Email: ann@example.com')).toBeTruthy();
    for (const [name, to] of [['Change the cart', '/cart'], ['Change the address or email', '/checkout/address'], ['Change the delivery', '/checkout/delivery']]) {
      expect(main().getByRole('link', { name }).getAttribute('href')).toBe(to);
    }
    await press();
    await gone();
    expect(left).toHaveBeenCalledWith('https://pay.example/o1');
    const sent = shop.calls.filter((c) => /guest$|checkout$|address$|pay$/.test(c.route));
    expect(sent.map((c) => [c.route, c.user])).toEqual([
      ['POST /accounts/session/guest', ''],
      ['POST /store/checkout', 'guest1'],
      ['PUT /shipping/orders/o1/address', 'guest1'],
      ['POST /store/orders/o1/pay', 'guest1'],
    ]);
    expect(sent[1]!.body).toEqual({ lines: [{ product_id: 'a', quantity: 1 }], idempotency_key: expect.stringMatching(/^[0-9a-f]{32}$/), delivery_method: 'courier', shown_total: 2500 });
    expect(sent[2]!.body).toEqual({ address: home, email: 'ann@example.com' });
    expect(sent[3]!.body).toEqual({ provider: 'stripe', return_url: `${location.origin}${location.pathname}#/orders/o1` });
  });

  it('forgets the address once the order holds it, and keeps nothing personal with the order', async () => {
    open();
    await press();
    await gone();
    expect(app.useDraft.getState()).toEqual({ owner: 'guest1', guest: true, method: 'courier' });
    const stored = JSON.stringify({ ...localStorage }) + JSON.stringify({ ...sessionStorage });
    expect(stored).not.toMatch(/Prosta|ann@example/);
    expect(app.readAttempt()).toMatchObject({ userId: 'guest1', orderId: 'o1', addressed: true, provider: 'stripe', opened: true });
  });

  it('says in Polish too that pressing means paying', async () => {
    app.useSettings.setState({ lang: 'pl' });
    open();
    expect(await main().findByRole('button', { name: 'Zamawiam z obowiązkiem zapłaty' })).toBeTruthy();
  });

  it('makes one order and one payment of a double click', async () => {
    open();
    await waitFor(async () => expect((await button()).disabled).toBe(false));
    const twice = await button();
    act(() => {
      twice.click();
      twice.click();
    });
    await gone();
    await act(() => new Promise((done) => setTimeout(done, 100)));
    expect(shop.orders).toHaveLength(1);
    expect(shop.made('POST /store/orders/o1/pay')).toHaveLength(1);
  });

  it('makes one order of two tabs with one cart', async () => {
    await signIn('ann');
    const other = await load();
    await other.session.retry();
    other.setDraft({ email: 'ann@example.com', address: home, method: 'courier' });
    const shown = { lines: [{ product_id: 'a', quantity: 1 }], method: 'courier', total: 2500, currency: 'EUR', provider: 'stripe' };
    const outcomes = await Promise.all([app.placeOrder(shown), other.placeOrder(shown)]);
    expect(outcomes).toEqual([{ kind: 'leave', url: 'https://pay.example/o1' }, { kind: 'leave', url: 'https://pay.example/o1' }]);
    expect(shop.orders).toHaveLength(1);
  });

  it('replaces an earlier order once when two tabs do it at the same moment', async () => {
    await signIn('ann');
    act(() => ready());
    const shown = { lines: [{ product_id: 'a', quantity: 1 }], method: 'courier', total: 2500, currency: 'EUR', provider: 'stripe' };
    await app.placeOrder(shown);
    act(() => ready());
    const other = await load();
    await other.session.retry();
    other.setDraft({ email: 'ann@example.com', address: home, method: 'courier' });
    const more = { ...shown, lines: [{ product_id: 'a', quantity: 2 }], total: 3500 };
    await Promise.all([app.placeOrder(more), other.placeOrder(more)]);
    expect(shop.orders.map((o) => o.state)).toEqual(['cancelled', 'pending']);
  });

  it('makes one guest of two tabs of a visitor', async () => {
    const other = await load();
    other.setDraft({ guest: true, email: 'ann@example.com', address: home, method: 'courier' });
    const shown = { lines: [{ product_id: 'a', quantity: 1 }], method: 'courier', total: 2500, currency: 'EUR', provider: 'stripe' };
    await Promise.all([app.placeOrder(shown), other.placeOrder(shown)]);
    expect(shop.guests).toBe(1);
    expect(shop.orders).toHaveLength(1);
  });
});

describe('a press repeated', () => {
  it.each(['guest', 'checkout', 'address', 'pay'] as const)('after a lost answer to the %s goes on with the same order', async (route) => {
    shop.lose.add(route);
    open();
    await press();
    await main().findByText(/^(The shop gave no usable answer|The payment page did not open|Your order could not be started)$/, {}, { timeout: 3000 });
    await press();
    await gone();
    expect(shop.guests).toBe(1);
    expect(shop.orders).toHaveLength(1);
    expect(new Set(keys()).size).toBe(1);
    expect(shop.orders[0]!.address).toEqual({ address: home, email: 'ann@example.com' });
  });

  it.each(['checkout', 'address', 'pay'] as const)('after a lost answer to the %s and a reload goes on with the same order', async (route) => {
    shop.lose.add(route);
    open();
    await press();
    await main().findByText(/^(The shop gave no usable answer|The payment page did not open)$/, {}, { timeout: 3000 });
    await reload();
    await press();
    await gone();
    expect(shop.orders).toHaveLength(1);
    expect(new Set(keys()).size).toBe(1);
  });

  it('pays without asking for the address again once the order holds it', async () => {
    shop.fail.pay = 503;
    open();
    await press();
    await main().findByText('The payment page did not open');
    expect(main().getByText('Your order already holds the address and the email you gave.')).toBeTruthy();
    shop.fail.pay = undefined;
    await press();
    await gone();
    expect(shop.made('PUT /shipping/orders/o1/address')).toHaveLength(1);
    expect(shop.made('POST /store/checkout')).toHaveLength(1);
  });

  it('replaces an order whose total is not the one shown now', async () => {
    shop.lose.add('checkout');
    open();
    await press();
    await main().findByText('The shop gave no usable answer');
    shop.price = 1200;
    await reload();
    await press();
    await gone();
    expect(shop.orders.map((o) => [o.state, o.total])).toEqual([['cancelled', 2500], ['pending', 2700]]);
  });
});

describe('the same cart ordered again', () => {
  const end = { cancelled: (order: Order) => (order.state = 'cancelled'), expired: (order: Order) => (order.expired = true) };
  for (const [name, over] of Object.entries(end)) {
    it(`after an order that was ${name} is a new order`, async () => {
      open();
      await press();
      await gone();
      over(shop.orders[0]!);
      const router = await reload();
      await press();
      await at(router, '/orders/o1');
      await screen.findByText(name === 'expired' ? 'Not paid in time' : 'Cancelled');
      await waitFor(() => expect(app.readAttempt()).toBeUndefined());
      ready();
      await act(() => router.navigate('/checkout/review'));
      await press();
      await gone(2);
      expect(new Set(keys()).size).toBe(2);
      expect(live().map((o) => o.id)).toEqual(['o2']);
    });

    it(`after a lost answer to an order that was ${name} is a new order at the same press`, async () => {
      shop.lose.add('checkout');
      open();
      await press();
      await main().findByText('The shop gave no usable answer');
      over(shop.orders[0]!);
      await press();
      await gone();
      expect(left).toHaveBeenCalledWith('https://pay.example/o2');
      expect(live().map((o) => o.id)).toEqual(['o2']);
    });
  }

  it('after a paid order first shows that one', async () => {
    open();
    await press();
    await gone();
    shop.orders[0]!.state = 'paid';
    ready();
    hold(line('a', { quantity: 2 }));
    const router = await reload();
    await press();
    await at(router, '/orders/o1');
    await screen.findByText('Paid');
    expect(shop.orders).toHaveLength(1);
    await waitFor(() => expect(app.readAttempt()).toBeUndefined());
  });

  it('with another quantity cancels the unpaid order first', async () => {
    open();
    await press();
    await gone();
    hold(line('a', { quantity: 2 }));
    ready();
    await reload();
    await press();
    await gone(2);
    expect(shop.orders.map((o) => o.state)).toEqual(['cancelled', 'pending']);
    expect(new Set(keys()).size).toBe(2);
  });
});

describe('another user', () => {
  it('after a lost answer never gets the earlier order sent under their name', async () => {
    shop.lose.add('checkout');
    open();
    await press();
    await main().findByText('The shop gave no usable answer');
    await signIn('ann');
    act(() => ready());
    await reload();
    await screen.findByText('An earlier order may still hold products');
    expect(shop.made('POST /store/checkout')).toHaveLength(1);
    await press();
    await gone();
    const [first, second] = shop.made('POST /store/checkout');
    expect([first!.user, second!.user]).toEqual(['guest1', 'ann']);
    expect(second!.body.idempotency_key).not.toBe(first!.body.idempotency_key);
    expect(screen.queryByText('An earlier order may still hold products')).toBeNull();
  });

  it('signed in while the order is placed gets nothing of it sent as them', async () => {
    await signIn('ann');
    act(() => ready());
    shop.during = () => {
      shop.user = 'bob';
      return app.session.retry();
    };
    const outcome = await app.placeOrder({ lines: [{ product_id: 'a', quantity: 1 }], method: 'courier', total: 2500, currency: 'EUR', provider: 'stripe' });
    expect(outcome).toEqual({ kind: 'otherUser' });
    expect(shop.calls.filter((c) => c.user === 'bob')).toEqual([]);
    expect(app.readAttempt()).toMatchObject({ userId: 'ann', orderId: 'o1' });
  });
});

describe('what changed since the review was shown', () => {
  it('is shown after a refusal, and nothing is ordered before the next press', async () => {
    open();
    await waitFor(async () => expect((await button()).disabled).toBe(false));
    shop.price = 1100;
    shop.methods[0]!.price = 1600;
    await press();
    await screen.findByText('Your order was not placed');
    await screen.findByText(/The total was €25.00 and is €27.00 now/);
    expect(main().getByText('Knife a: The price changed. It was €10.00 for one.')).toBeTruthy();
    expect(main().getByText('The price of the delivery changed. It was €15.00.')).toBeTruthy();
    expect(shop.orders).toEqual([]);
    expect(app.readAttempt()).toBeUndefined();
    await press();
    await gone();
    expect(shop.orders[0]!.total).toBe(2700);
  });

  it('says that the chosen method was switched off, here and in the delivery step', async () => {
    shop.methods = [{ ...shop.methods[0]!, key: 'express', price: 3000 }];
    const router = open();
    await screen.findByText('The delivery options changed');
    expect((await button()).disabled).toBe(true);
    fireEvent.click(main().getByRole('link', { name: 'To the delivery' }));
    await at(router, '/checkout/delivery');
    await screen.findByText('The delivery options changed');
    expect(app.useDraft.getState().method).toBe('express');
    fireEvent.click(main().getByRole('link', { name: 'Review the order' }));
    await at(router, '/checkout/review');
  });
});

describe('the address', () => {
  const saved = (extra: object = {}) => act(() => app.setDraft({ email: 'ann@example.com', address: home, savedId: 'h', method: 'courier', ...extra }));

  it('of the book is read again, and a changed one is shown before anything is ordered', async () => {
    await signIn('ann');
    saved();
    shop.book[0]!.address = { ...home, line1: 'Nowa 2' };
    open();
    await press();
    await screen.findByText('Your saved address changed');
    expect(main().getByText('Nowa 2')).toBeTruthy();
    expect(shop.orders).toEqual([]);
    await press();
    await gone();
    expect(shop.orders[0]!.address!.address).toMatchObject({ line1: 'Nowa 2' });
  });

  it('gone from the book is asked for again', async () => {
    await signIn('ann');
    saved();
    shop.book = [];
    open();
    await press();
    await screen.findByText('The address you chose is no longer in your address book');
    expect(main().getByRole('link', { name: 'To the address' })).toBeTruthy();
    expect(shop.orders).toEqual([]);
  });

  it('refused by the shop leads back to it, and the corrected one goes to the same order', async () => {
    shop.fail.address = 400;
    open();
    await press();
    await screen.findByText('The shop did not take the address or the email');
    shop.fail.address = undefined;
    act(() => app.setDraft({ address: { ...home, city: 'Radom' } }));
    await press();
    await gone();
    expect(shop.orders).toHaveLength(1);
    expect(shop.orders[0]!.address!.address).toMatchObject({ city: 'Radom' });
  });

  it.each([
    ['a member asked for it', 'ann', { savedId: undefined, save: true }, 1],
    ['a member did not ask', 'ann', { savedId: undefined }, 0],
    ['it is from the book', 'ann', { save: true }, 0],
    ['the member is a guest', 'guest7', { savedId: undefined, save: true }, 0],
  ])('goes into the book when %s', async (_name, user, extra, times) => {
    await signIn(user);
    saved(extra);
    shop.bookFull = true;
    open();
    await press();
    await gone();
    const added = shop.made('POST /shipping/addresses');
    expect(added).toHaveLength(times);
    if (times) expect(added[0]!.body).toEqual({ entry: { label: '', address: home, is_default: false } });
  });
});

describe('the payment', () => {
  it('cannot be started where there is no provider, so nothing is ordered', async () => {
    shop.providers = [];
    open();
    await screen.findByText('Payments are not available now');
    expect((await button()).disabled).toBe(true);
  });

  it('is chosen among several, and stays where it was opened', async () => {
    shop.providers = ['fake', 'stripe'];
    open();
    await press();
    await screen.findByText('Choose how to pay');
    expect(shop.orders).toEqual([]);
    fireEvent.click(main().getByRole('radio', { name: 'Stripe' }));
    await press();
    await gone();
    await reload();
    await screen.findByText('The payment of this order is already open there.');
    expect(main().queryByRole('radio')).toBeNull();
  });

  it('opened unseen at one provider is not opened at another', async () => {
    shop.providers = ['fake', 'stripe'];
    shop.lose.add('pay');
    open();
    fireEvent.click(await main().findByRole('radio', { name: 'Stripe' }));
    await press();
    await screen.findByText('The payment page did not open');
    fireEvent.click(main().getByRole('radio', { name: 'Test payment, no money moves' }));
    await press();
    await screen.findByText('The payment is already open somewhere else');
    await press();
    await gone();
    expect(shop.made('POST /store/orders/o1/pay').at(-1)!.body.provider).toBe('stripe');
  });

  it('refused because the order ended meanwhile leads to that order', async () => {
    shop.fail.pay = 503;
    const router = open();
    await press();
    await screen.findByText('The payment page did not open');
    shop.fail.pay = 409;
    const answer = shop.fetch;
    vi.stubGlobal('fetch', async (url: string, init?: RequestInit) => {
      if (url.endsWith('/pay')) shop.orders[0]!.state = 'cancelled';
      return answer(url, init);
    });
    await press();
    await at(router, '/orders/o1');
    await screen.findByText('Cancelled');
    expect(shop.orders).toHaveLength(1);
  });

  it('can be pressed again when the browser brings the page back as it was left', async () => {
    open();
    await press();
    await gone();
    expect((await button()).getAttribute('aria-busy')).toBe('true');
    act(() => void window.dispatchEvent(Object.assign(new Event('pageshow'), { persisted: true })));
    await press();
    await gone(2);
    expect(shop.orders).toHaveLength(1);
  });
});

describe("the order's page", () => {
  it('shows the number and the state, and keeps the attempt of an order that can still be paid', async () => {
    open();
    await press();
    await gone();
    await reload('/orders/o1');
    await screen.findByRole('heading', { level: 1, name: 'Order N-o1' });
    expect(main().getByText('Waiting for the payment')).toBeTruthy();
    expect(app.readAttempt()?.orderId).toBe('o1');
  });

  it("does not show another user's order", async () => {
    open();
    await press();
    await gone();
    shop.user = 'bob';
    await reload('/orders/o1');
    await screen.findByRole('heading', { level: 1, name: 'There is no such order here' });
  });
});

describe('the stock the own order holds', () => {
  const cart = (quantity: number) => hold(line('a', { quantity }));
  const quantity = () => app.useCart.getState().lines[0]!.quantity;
  const failed = /^(The shop gave no usable answer|The payment page did not open)$/;

  it.each([
    [1, 1, 'checkout'],
    [1, 1, 'pay'],
    [3, 2, 'checkout'],
    [3, 2, 'pay'],
  ] as const)('of %i with %i in the cart does not stop it after a reload: %s failed', async (stock, wanted, route) => {
    shop.available = stock;
    cart(wanted);
    if (route === 'pay') shop.fail.pay = 503;
    else shop.lose.add(route);
    open();
    await press();
    await main().findByText(failed, {}, { timeout: 3000 });
    shop.fail.pay = undefined;
    const router = await reload();
    await press();
    await gone();
    expect(router.state.location.pathname).toBe('/checkout/review');
    expect(quantity()).toBe(wanted);
    expect(shop.orders.map((o) => o.state)).toEqual(['pending']);
  });

  it('is not sold out or lowered in the cart either', async () => {
    shop.available = 3;
    cart(2);
    open();
    await press();
    await gone();
    await reload('/cart');
    await screen.findByText('Prices and stock are up to date.');
    expect(quantity()).toBe(2);
  });

  it('counts no more once the order was cancelled', async () => {
    shop.available = 3;
    cart(2);
    open();
    await press();
    await gone();
    shop.orders[0]!.state = 'cancelled';
    shop.available = 1;
    await reload('/cart');
    await screen.findByText('Quantity lowered to 1, no more is in stock.');
  });

  it('does not count for another user', async () => {
    shop.available = 3;
    cart(2);
    open();
    await press();
    await gone();
    cleanup();
    shop.user = 'ann';
    await reload('/cart');
    await screen.findByText('Quantity lowered to 1, no more is in stock.');
  });

  it.each([
    [0, '/cart'],
    [1, '/checkout/review'],
  ])('counted for an order the shop never got, with %i left, ends in one refusal that says so', async (rest, path) => {
    shop.available = 2;
    cart(2);
    shop.fail.checkout = 503;
    open();
    await press();
    await main().findByText(failed, {}, { timeout: 3000 });
    shop.fail.checkout = undefined;
    shop.available = rest;
    const router = await reload();
    await press();
    await at(router, path);
    if (rest === 0) expect((await screen.findAllByText(/sold out/i)).length).toBeGreaterThan(0);
    else {
      await screen.findByText('Your order was not placed');
      await screen.findByText(/Quantity lowered to 1/);
    }
    expect(app.readAttempt()).toBeUndefined();
    expect(shop.made('POST /store/checkout')).toHaveLength(2);
    expect(shop.orders).toEqual([]);
  });
});

describe('a customer who changes or a provider that closes', () => {
  it('leaves the draft of the next user alone when the address book answers late', async () => {
    await signIn('ann');
    act(() => ready({ savedId: 'h' }));
    shop.book[0]!.address = { ...home, line1: 'Nowa 2' };
    const answer = shop.fetch;
    vi.stubGlobal('fetch', async (url: string, init?: RequestInit) => {
      const response = await answer(url, init);
      if (url === '/shipping/addresses') {
        shop.user = 'bob';
        await app.session.retry();
      }
      return response;
    });
    const outcome = await app.placeOrder({ lines: [{ product_id: 'a', quantity: 1 }], method: 'courier', total: 2500, currency: 'EUR', provider: 'stripe' });
    expect(outcome).toEqual({ kind: 'otherUser' });
    expect(app.useDraft.getState()).toEqual({ owner: 'bob' });
  });

  it('can cancel an order whose payment was opened where none is taken now, and order again', async () => {
    shop.available = 1;
    open();
    await press();
    await gone();
    shop.providers = ['fake'];
    const router = await reload();
    await screen.findByText('Stripe takes no payments now');
    expect((await button()).disabled).toBe(true);
    fireEvent.click(main().getByRole('button', { name: 'Cancel this order' }));
    await at(router, '/checkout/address');
    expect(shop.orders[0]!.state).toBe('cancelled');
    act(() => ready());
    await act(() => router.navigate('/checkout/review'));
    await press();
    await gone(2);
    expect(live().map((o) => [o.id, o.session])).toEqual([['o2', 'fake']]);
  });

  it('is told so at once when the payment had opened there unseen', async () => {
    shop.providers = ['fake', 'stripe'];
    shop.lose.add('pay');
    open();
    fireEvent.click(await main().findByRole('radio', { name: 'Stripe' }));
    await press();
    await screen.findByText('The payment page did not open');
    shop.providers = ['fake'];
    await reload();
    await press();
    await screen.findByText('Stripe takes no payments now');
    expect(screen.queryByText('The payment is already open somewhere else')).toBeNull();
  });
});

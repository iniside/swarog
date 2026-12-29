import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { createMemoryRouter, RouterProvider } from 'react-router';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { CartLine } from '../src/live/cart';
import { family, json, refuse } from './live-fixtures';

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
  method?: string;
  attention?: string[];
  until?: number;
  /** What else the store says of it, and its shipment; none answers 404. */
  more?: Record<string, unknown>;
  shipment?: Record<string, unknown>;
}
type Route = 'guest' | 'checkout' | 'address' | 'pay' | 'shipment';

/** The store, the accounts and the shipping as far as an order needs them. */
class Shop {
  /** Who the refresh cookie signs in; empty is nobody. */
  user = '';
  price = 1000;
  available = 9;
  methods = [{ key: 'courier', names: { en: 'Courier' }, price: 1500, currency: 'EUR', estimated_days: 2 }];
  providers = ['stripe'];
  /** The methods the listing offers at every provider; absent is a store without a choice. */
  terms?: { method: string; currency?: string; min_total?: number; max_total?: number }[];
  /** The word a payment is refused with. */
  refuse?: string;
  book = [{ id: 'h', label: 'Home', is_default: true, address: home as typeof home }];
  bookFull = false;
  /** The account's contact email; absent where there is no profile to read. */
  contact?: string;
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
  free(id: string) {
    const held = this.orders.filter((o) => o.state !== 'cancelled' && !o.expired).flatMap((o) => o.lines);
    return this.available - held.reduce((sum, l) => (l.product_id === id ? sum + l.quantity : sum), 0);
  }

  made = (route: string) => this.calls.filter((call) => call.route === route);

  /** Where the customer is sent to pay, as the store says it: the fake provider's page is a path on the shop's origin. */
  redirect = (id: string) => `/store/pay/fake/${id}`;

  /** How far the server's clock is from the computer's, and whether its answers say the time. */
  skew = 0;
  dated = false;

  private view(order: Order) {
    const { id, state, total, expired, lines, attention = [] } = order;
    order.until ??= Date.now() + this.skew + 30 * 60_000;
    return {
      id,
      number: `N-${id}`,
      state,
      total,
      currency: 'EUR',
      lines: lines.map((l) => ({ ...l, title: `Knife ${l.product_id}`, unit_price: this.price })),
      lines_total: lines.reduce((sum, l) => sum + l.quantity * this.price, 0),
      delivery: { key: 'courier', names: { en: 'Courier' }, price: 1500 },
      created_at: '2026-12-20T10:00:00Z',
      attention: attention.map((reason) => ({ reason, since: '2026-12-20T10:00:00Z' })),
      ...order.more,
      ...(state === 'pending' && !expired && { payable_until: new Date(order.until).toISOString() }),
    };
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
      if (this.fail.guest) return refuse(this.fail.guest);
      this.user = `guest${++this.guests}`;
      return this.answer('guest', json({ user_id: this.user, token: this.user }));
    }
    if (url === '/accounts/session/logout') return new Response(null, { status: 204 });
    if (url.startsWith('/accounts/session/')) return this.user ? json({ user_id: this.user, token: this.user }) : json({}, 401);
    if (url === '/accounts/me') return json({ identities: [{ provider: user.startsWith('guest') ? 'guest' : 'password', subject: user }] });
    if (url === '/store/products/check') {
      return json((body.product_ids as string[]).map((id) => ({ product_id: id, price: this.price, currency: 'EUR', on_sale: true, available: this.free(id) })));
    }
    if (url.startsWith('/store/families/')) return json(family('f', [{ id: 'a', available: this.free('a') }]));
    if (url === '/store/delivery-methods') return json(this.methods);
    if (url === '/store/payment-providers') return json(this.providers.map((provider) => ({ provider, methods: this.terms })));
    if (url === '/shipping/addresses') return method === 'GET' ? json(this.book) : this.bookFull ? refuse(409, 'an address book holds at most 20 addresses') : json({}, 201);
    if (url === '/accounts/customer-profile') return this.contact ? json({ contact_email: this.contact, contact_email_read_only: true }) : refuse(404);
    if (url === '/store/checkout') return this.checkout(user, body);
    const [, id, action] = /^\/(?:store|shipping)\/orders\/([^/]+)(?:\/(\w+))?$/.exec(url) ?? [];
    const order = this.orders.find((o) => o.id === id && o.user === user);
    if (!order) return refuse(404);
    if (!action) {
      const headers = this.dated ? { date: new Date(Date.now() + this.skew).toUTCString() } : undefined;
      return new Response(JSON.stringify(this.view(order)), { status: 200, headers });
    }
    if (action === 'cancel') {
      if (order.state !== 'pending' && order.state !== 'cancelled') return refuse(409);
      order.state = 'cancelled';
      return json(this.view(order));
    }
    // A server without returns: the page shows nothing of them.
    if (action === 'returns') return refuse(404);
    if (action === 'shipment') {
      if (this.fail.shipment) return refuse(this.fail.shipment);
      return order.shipment ? json({ order_id: id, address: home, tracking: '', ...order.shipment }) : refuse(404);
    }
    if (action === 'address') {
      if (this.fail.address) return refuse(this.fail.address);
      order.address = body as unknown as Order['address'];
      return this.answer('address', json({ order_id: id, status: 'awaiting', tracking: '' }));
    }
    if (this.fail.pay) return refuse(this.fail.pay);
    if (order.state !== 'pending' || order.expired || (order.session && order.session !== body.provider)) return refuse(409, 'words');
    if (this.refuse) return refuse(409, `${this.refuse}: words`);
    order.session = body.provider as string;
    // A call without a method keeps the open page's.
    order.method = (body.method as string) ?? order.method;
    return this.answer('pay', json({ order_id: id, method: order.method, provider: order.session, redirect_url: this.redirect(id!), expires_at: '' }));
  };

  private async checkout(user: string, body: Record<string, unknown>) {
    if (this.fail.checkout) return refuse(this.fail.checkout);
    const { lines, idempotency_key: key, delivery_method: wanted, shown_total: shown } = body as { lines: Order['lines']; idempotency_key: string; delivery_method: string | null; shown_total: number };
    const same = JSON.stringify([lines, wanted]);
    let order = this.orders.find((o) => o.user === user && o.key === key);
    if (order && order.body !== same) return refuse(409);
    if (!order) {
      const method = this.methods.find((m) => m.key === wanted);
      const total = lines.reduce((sum, l) => sum + l.quantity * this.price, 0) + (method?.price ?? 0);
      if (!method || shown !== total || lines.some((l) => l.quantity > this.free(l.product_id))) return refuse(409, 'words');
      order = { id: `o${this.orders.length + 1}`, user, key, body: same, lines, total, state: 'pending' };
      this.orders.push(order);
    }
    await this.during?.();
    return this.answer('checkout', json(this.view(order), 201));
  }
}

const payUrl = (id: string) => `${location.origin}/store/pay/fake/${id}`;

async function load() {
  vi.resetModules();
  const modules = {
    ...(await import('../src/live/routes')),
    ...(await import('../src/live/account/session')),
    ...(await import('../src/live/cart')),
    ...(await import('../src/live/checkout/draft')),
    ...(await import('../src/live/checkout/attempt')),
    ...(await import('../src/live/checkout/placeOrder')),
    ...(await import('../src/live/checkout/settle')),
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
  vi.useRealTimers();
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
    expect(left).toHaveBeenCalledWith(payUrl('o1'));
    const sent = shop.calls.filter((c) => /guest$|checkout$|address$|pay$/.test(c.route));
    expect(sent.map((c) => [c.route, c.user])).toEqual([
      ['POST /accounts/session/guest', ''],
      ['POST /store/checkout', 'guest1'],
      ['PUT /shipping/orders/o1/address', 'guest1'],
      ['POST /store/orders/o1/pay', 'guest1'],
    ]);
    expect(sent[1]!.body).toEqual({ lines: [{ product_id: 'a', quantity: 1 }], idempotency_key: expect.stringMatching(/^[0-9a-f]{32}$/), delivery_method: 'courier', shown_total: 2500 });
    expect(sent[2]!.body).toEqual({ address: home, email: 'ann@example.com', language: 'en' });
    expect(sent[3]!.body).toEqual({ provider: 'stripe', return_url: `${location.origin}${location.pathname}#/orders/o1` });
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
    const shown = { lines: [{ product_id: 'a', quantity: 1 }], method: 'courier', total: 2500, currency: 'EUR', way: { provider: 'stripe' } };
    const outcomes = await Promise.all([app.placeOrder(shown), other.placeOrder(shown)]);
    expect(outcomes).toEqual([{ kind: 'leave', url: payUrl('o1') }, { kind: 'leave', url: payUrl('o1') }]);
    expect(shop.orders).toHaveLength(1);
  });

  it('replaces an earlier order once when two tabs do it at the same moment', async () => {
    await signIn('ann');
    act(() => ready());
    const shown = { lines: [{ product_id: 'a', quantity: 1 }], method: 'courier', total: 2500, currency: 'EUR', way: { provider: 'stripe' } };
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
    const shown = { lines: [{ product_id: 'a', quantity: 1 }], method: 'courier', total: 2500, currency: 'EUR', way: { provider: 'stripe' } };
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
    expect(shop.orders[0]!.address).toEqual({ address: home, email: 'ann@example.com', language: 'en' });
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
      vi.useFakeTimers({ shouldAdvanceTime: true });
      const router = await reload();
      await press();
      await at(router, '/orders/o1');
      await says(unconfirmed);
      await pass(120_000);
      await says(name === 'expired' ? 'Not paid in time' : 'Cancelled');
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
      expect(left).toHaveBeenCalledWith(payUrl('o2'));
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
    const outcome = await app.placeOrder({ lines: [{ product_id: 'a', quantity: 1 }], method: 'courier', total: 2500, currency: 'EUR', way: { provider: 'stripe' } });
    expect(outcome).toEqual({ kind: 'otherUser' });
    // The new customer's own companies are read, whoever orders.
    expect(shop.calls.filter((c) => c.user === 'bob' && c.route !== 'GET /companies/mine')).toEqual([]);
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
    // The method changed, the address did not: its step is passed through as it was left.
    fireEvent.click(main().getByRole('link', { name: 'Continue to the address' }));
    await at(router, '/checkout/address');
    act(() => app.setDraft({ typed: { ...home, label: '' } }));
    fireEvent.click(await main().findByRole('button', { name: 'Review the order' }));
    await at(router, '/checkout/review');
  });
});

describe('the delivery of an order that holds its address', () => {
  const back = async () => {
    shop.methods = [shop.methods[0]!, { ...shop.methods[0]!, key: 'express', names: { en: 'Express' } }];
    open();
    await press();
    await gone();
    const router = await reload('/checkout/review');
    fireEvent.click(await main().findByRole('link', { name: 'Change the delivery' }));
    await at(router, '/checkout/delivery');
    return router;
  };

  it('leads to the review while the method is kept', async () => {
    const router = await back();
    fireEvent.click(await main().findByRole('link', { name: 'Review the order' }));
    await at(router, '/checkout/review');
    await main().findByText('Your order already holds the address and the email you gave.');
  });

  it('asks for the address again after another method was chosen', async () => {
    const router = await back();
    fireEvent.click(await main().findByRole('radio', { name: /Express/ }));
    fireEvent.click(await main().findByRole('link', { name: 'Continue to the address' }));
    await at(router, '/checkout/address');
  });
});

describe('a change of the address that was not sent on', () => {
  const work = { id: 'w', label: 'Work', is_default: false, address: { ...home, line1: 'Biurowa 2' } };
  /** An order that holds its address, and the address step opened on it again. */
  const changing = async () => {
    await signIn('ann');
    shop.contact = 'ann@example.com';
    shop.book.push(work);
    app.setDraft({ savedId: 'h' });
    open();
    await press();
    await gone();
    const router = await reload('/checkout/review');
    fireEvent.click(await main().findByRole('link', { name: 'Change the address or email' }));
    await at(router, '/checkout/address');
    await main().findByRole('radio', { name: /Work/ });
    return router;
  };
  const changes = [
    ['typed', async () => {
      fireEvent.click(main().getByRole('radio', { name: 'A different address' }));
      fireEvent.change(main().getByLabelText('Recipient'), { target: { value: 'Bea' } });
    }, () => expect(main().getByLabelText<HTMLInputElement>('Recipient').value).toBe('Bea')],
    ['picked from the book', async () => void fireEvent.click(main().getByRole('radio', { name: /Work/ })),
      () => expect(main().getByRole<HTMLInputElement>('radio', { name: /Work/ }).checked).toBe(true)],
    ['of the email', async () => void fireEvent.change(main().getByLabelText('Email'), { target: { value: 'bea@example.com' } }),
      () => expect(main().getByLabelText<HTMLInputElement>('Email').value).toBe('bea@example.com')],
  ] as const;

  it.each(changes)('(%s) is not passed from the delivery step', async (_, change, kept) => {
    const router = await changing();
    await change();
    fireEvent.click(main().getByRole('link', { name: 'Back to the delivery' }));
    await at(router, '/checkout/delivery');
    expect(main().queryByRole('link', { name: 'Review the order' })).toBeNull();
    fireEvent.click(await main().findByRole('link', { name: 'Continue to the address' }));
    await at(router, '/checkout/address');
    await main().findByRole('radio', { name: /Work/ });
    kept();
  });

  it.each(changes)("(%s) is not passed by the review's address or the browser's back and forward", async (_, change, kept) => {
    const router = await changing();
    await change();
    for (const go of [() => router.navigate('/checkout/review'), () => router.navigate(-1), () => router.navigate(1)]) {
      await act(async () => void (await go()));
      await at(router, '/checkout/address');
    }
    await main().findByRole('radio', { name: /Work/ });
    kept();
  });

  it('is none when the customer only looked, though the email field was filled in', async () => {
    const router = await changing();
    await waitFor(() => expect(main().getByLabelText<HTMLInputElement>('Email').value).toBe('ann@example.com'));
    await act(() => router.navigate(-1));
    await at(router, '/checkout/review');
    await main().findByText('Your order already holds the address and the email you gave.');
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
    expect(main().getByText('Waiting for the confirmation of your payment')).toBeTruthy();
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
    const outcome = await app.placeOrder({ lines: [{ product_id: 'a', quantity: 1 }], method: 'courier', total: 2500, currency: 'EUR', way: { provider: 'stripe' } });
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

/** An order placed and sent to the provider; the customer has not come back yet. */
async function ordered(user?: string) {
  if (user) {
    await signIn(user);
    act(() => ready());
  }
  open();
  await press();
  await gone();
}
const reads = () => shop.made('GET /store/orders/o1').length;
const heading = (name: string) => screen.findByRole('heading', { level: 1, name });
const says = (text: string) => screen.findByText(text, {}, { timeout: 4000 });
const pass = (ms: number) => act(() => vi.advanceTimersByTimeAsync(ms));
const cartNow = () => app.useCart.getState().lines.map((l) => [l.productId, l.quantity]);
const waiting = 'Waiting for the confirmation of your payment';
const unconfirmed = 'The payment is not confirmed yet';
const payAgain = async () => {
  const pay = await main().findByRole('button', { name: 'Pay again' });
  fireEvent.click(pay);
};

describe('back from the payment', () => {
  it('asks by itself until the order is paid, then takes what was bought out of the cart', async () => {
    await ordered();
    hold(line('a', { quantity: 3 }), line('b'));
    await reload('/orders/o1');
    await says(waiting);
    expect(cartNow()).toEqual([['a', 3], ['b', 1]]);
    shop.orders[0]!.state = 'paid';
    await says('Paid');
    await waitFor(() => expect(app.readAttempt()).toBeUndefined());
    expect(cartNow()).toEqual([['a', 2], ['b', 1]]);
    await reload('/orders/o1');
    await says('Paid');
    expect(cartNow()).toEqual([['a', 2], ['b', 1]]);
  });

  it('takes it out once when two tabs see the payment at the same moment', async () => {
    await ordered();
    hold(line('a', { quantity: 3 }));
    const other = await load();
    const paid = { id: 'o1', state: 'paid', payable: false } as Parameters<typeof app.settleOrder>[0];
    await Promise.all([app.settleOrder(paid), other.settleOrder(paid)]);
    expect(JSON.parse(localStorage.getItem(app.CART_KEY)!).lines[0].quantity).toBe(2);
  });

  it('stops asking after a while without calling it failed, and asks again on demand', async () => {
    await ordered();
    vi.useFakeTimers({ shouldAdvanceTime: true });
    // The review page read the order too, for its prices.
    const earlier = reads();
    await reload('/orders/o1');
    await says(waiting);
    await pass(120_000);
    await says(unconfirmed);
    expect(reads() - earlier).toBe(8);
    await pass(120_000);
    expect(reads() - earlier).toBe(8);
    expect(screen.queryByText(/fail|declin/i)).toBeNull();
    shop.orders[0]!.state = 'paid';
    fireEvent.click(main().getByRole('button', { name: 'Check again' }));
    await says('Paid');
  });

  it('stops asking when the page is left', async () => {
    await ordered();
    vi.useFakeTimers({ shouldAdvanceTime: true });
    const router = await reload('/orders/o1');
    await says(waiting);
    await act(() => router.navigate('/cart'));
    const before = reads();
    await pass(120_000);
    expect(reads()).toBe(before);
  });

  it('keeps what it showed when a check gets no answer, and says so', async () => {
    await ordered();
    await reload('/orders/o1');
    await says(waiting);
    const answer = shop.fetch;
    vi.stubGlobal('fetch', async (url: string, init?: RequestInit) => {
      if (url === '/store/orders/o1') throw new TypeError('network');
      return answer(url, init);
    });
    await says('The last check got no answer. What you see may be out of date.');
    expect(screen.getByRole('heading', { level: 1, name: 'Order N-o1' })).toBeTruthy();
  });
});

describe('the time left to pay', () => {
  it("is counted on the server's clock, not the computer's", async () => {
    shop.skew = -3 * 60 * 60_000;
    shop.dated = true;
    await ordered();
    await reload('/orders/o1');
    const timer = await screen.findByRole('timer');
    expect(timer.textContent).toMatch(/^(30:0\d|29:5\d)$/);
  });

  it('an order of a subscription whose card is being charged is not over, and is asked about until it is paid', async () => {
    await ordered();
    localStorage.removeItem('kovan-live-order');
    Object.assign(shop.orders[0]!, { expired: true, more: { recurring: { percent: 10, list_price: 1000 } } });
    vi.useFakeTimers({ shouldAdvanceTime: true });
    await reload('/orders/o1');
    await says('We are charging your card');
    expect(main().getByText(/paid with your saved card/)).toBeTruthy();
    expect(main().queryByRole('link', { name: 'Back to the cart' })).toBeNull();
    expect(main().queryByRole('button', { name: 'Pay again' })).toBeNull();
    shop.orders[0]!.state = 'paid';
    await pass(10_000);
    await says('Paid');
  });

  it('an order of a subscription nobody paid in time leads to the subscriptions and not to the cart', async () => {
    await ordered();
    localStorage.removeItem('kovan-live-order');
    Object.assign(shop.orders[0]!, { expired: true, more: { recurring: { percent: 10, list_price: 1000, charging: false } } });
    await reload('/orders/o1');
    await says('Not paid in time');
    expect(main().getByText(/A delivery of your subscription, 10% off/)).toBeTruthy();
    expect(main().getByRole('link', { name: 'Your subscriptions' }).getAttribute('href')).toBe('/account/subscriptions');
    expect(main().queryByRole('link', { name: 'Back to the cart' })).toBeNull();
  });

  it('over, the order is read again and leads back to the cart, which is untouched', async () => {
    await ordered();
    vi.useFakeTimers({ shouldAdvanceTime: true });
    await reload('/orders/o1');
    await screen.findByRole('timer');
    await pass(100_000);
    shop.orders[0]!.expired = true;
    await pass(31 * 60_000);
    await pass(120_000);
    await says('Not paid in time');
    expect(main().getByRole('link', { name: 'Back to the cart' }).getAttribute('href')).toBe('/cart');
    expect(main().queryByRole('button', { name: 'Pay again' })).toBeNull();
    expect(cartNow()).toEqual([['a', 1]]);
    await waitFor(() => expect(app.readAttempt()).toBeUndefined());
  });

  it('over only here, the server is asked once more and not over and over', async () => {
    await ordered();
    shop.orders[0]!.until = Date.now() - 60_000;
    vi.useFakeTimers({ shouldAdvanceTime: true });
    await reload('/orders/o1');
    await pass(120_000);
    // The eight reads of one round of asking, and what the ended countdown starts once.
    expect(reads()).toBeLessThanOrEqual(10);
  });
});

describe('paying and cancelling from the order', () => {
  it('pays again where the payment was opened, without a second order', async () => {
    shop.providers = ['fake', 'stripe'];
    open();
    fireEvent.click(await main().findByRole('radio', { name: 'Stripe' }));
    await press();
    await gone();
    await reload('/orders/o1');
    await says('The payment of this order is already open there.');
    expect(main().queryByRole('radio')).toBeNull();
    await payAgain();
    await gone(2);
    expect(shop.made('POST /store/orders/o1/pay').at(-1)!.body).toEqual({ provider: 'stripe', return_url: `${location.origin}${location.pathname}#/orders/o1` });
    expect(shop.made('POST /store/checkout')).toHaveLength(1);
  });

  it('lets the provider be chosen where this browser kept no record', async () => {
    await ordered();
    localStorage.removeItem(app.ATTEMPT_KEY);
    shop.providers = ['fake', 'stripe'];
    shop.orders[0]!.session = undefined;
    await reload('/orders/o1');
    await payAgain();
    await says('Choose how to pay');
    fireEvent.click(main().getByRole('radio', { name: 'Test payment, no money moves' }));
    await payAgain();
    await gone(2);
    expect(shop.made('POST /store/orders/o1/pay').at(-1)!.body.provider).toBe('fake');
    expect(app.readAttempt()).toBeUndefined();
  });

  it('cancels, leaves the cart alone and lets the same cart be ordered again', async () => {
    await ordered();
    const router = await reload('/orders/o1');
    fireEvent.click(await main().findByRole('button', { name: 'Cancel the order' }));
    await says('Cancelled');
    expect(shop.orders[0]!.state).toBe('cancelled');
    expect(cartNow()).toEqual([['a', 1]]);
    expect(app.readAttempt()).toBeUndefined();
    act(() => ready());
    await act(() => router.navigate('/checkout/review'));
    await press();
    await gone(2);
    expect(live().map((o) => o.id)).toEqual(['o2']);
  });

  it('asks for the address first when the order holds none', async () => {
    shop.fail.address = 400;
    open();
    await press();
    await screen.findByText('The shop did not take the address or the email');
    await reload('/orders/o1');
    await says('This order has no address yet');
    expect(main().queryByRole('button', { name: 'Pay again' })).toBeNull();
    expect(main().getByRole('link', { name: 'Give the address' }).getAttribute('href')).toBe('/checkout/address');
  });

  it('leads to the delivery first, and keeps the order, when a new tab gives the missing address', async () => {
    shop.fail.address = 400;
    open();
    await press();
    await screen.findByText('The shop did not take the address or the email');
    shop.fail.address = undefined;
    sessionStorage.clear();
    const router = await reload('/orders/o1');
    fireEvent.click(await main().findByRole('link', { name: 'Give the address' }));
    await at(router, '/checkout/delivery');
    fireEvent.click(await main().findByRole('link', { name: 'Continue to the address' }));
    await at(router, '/checkout/address');
    fireEvent.change(await main().findByLabelText('Email'), { target: { value: 'ann@example.com' } });
    // The account's default address is already picked.
    fireEvent.click(main().getByRole('button', { name: 'Review the order' }));
    await at(router, '/checkout/review');
    await press();
    await gone();
    expect(shop.orders).toHaveLength(1);
  });
});

describe('what the order page tells', () => {
  it('sums up the order, promises no mail and shows a guest the number to keep', async () => {
    await ordered();
    shop.orders[0]!.state = 'paid';
    await reload('/orders/o1');
    await says('Paid');
    const page = screen.getByRole('main').textContent!;
    expect(page).toContain('Knife a × 1');
    expect(page).toContain('Delivery: Courier');
    expect(page).toContain('€25.00');
    expect(page).not.toMatch(/mail|Prosta/i);
    await says('Keep the order number N-o1: you have no account, so this page is shown only in this browser while your visit lasts.');
  });

  it('does not tell a member to keep the number', async () => {
    await ordered('ann');
    await reload('/orders/o1');
    await screen.findByRole('timer');
    await waitFor(() => expect(shop.made('GET /accounts/me').length).toBeGreaterThan(0));
    expect(screen.queryByText(/Keep the order number/)).toBeNull();
  });

  it.each([
    ['refunded', 'Refunded'],
    ['chargeback', 'The payment was taken back'],
  ])('names a %s order in plain words', async (state, words) => {
    await ordered();
    shop.orders[0]!.state = state;
    await reload('/orders/o1');
    await says(words);
    expect(main().queryByRole('link', { name: 'Back to the cart' })).toBeNull();
  });

  it('tells a guest whose visit ended that the order exists', async () => {
    await ordered();
    shop.user = '';
    await reload('/orders/o1');
    await heading('This browser cannot show the order');
    expect(main().getByRole('link', { name: 'Sign in' })).toBeTruthy();
  });

  it('asks a signed out visitor to sign in and brings them back', async () => {
    const router = open('/orders/o9');
    await heading('Sign in to see this order');
    fireEvent.click(main().getByRole('link', { name: 'Sign in' }));
    expect(router.state.location.state).toEqual({ from: '/orders/o9' });
  });
});

describe('the product page of the piece the own order holds', () => {
  const add = () => main().findByRole<HTMLButtonElement>('button', { name: 'Add to cart' });

  it('does not show it sold out to its own customer', async () => {
    shop.available = 1;
    await ordered();
    await reload('/product/a');
    await waitFor(async () => expect((await add()).disabled).toBe(false));
  });

  it('shows it sold out to anyone else', async () => {
    shop.available = 1;
    await ordered();
    shop.user = 'ann';
    await reload('/product/a');
    await waitFor(async () => expect((await add()).disabled).toBe(true));
  });
});

describe('where the payment page is', () => {
  it('goes to an absolute address of a provider elsewhere', async () => {
    shop.redirect = (id) => `https://pay.example/${id}`;
    await ordered();
    expect(left).toHaveBeenCalledWith('https://pay.example/o1');
  });

  it.each(['//evil.example/x', '/\\evil.example/x', '/\t/evil.example/x', 'https:\\\\evil.example', 'javascript:alert(1)', 'ftp://evil.example/x', 'store/pay', ''])('goes nowhere for %j', async (to) => {
    shop.redirect = () => to;
    open();
    await press();
    await screen.findByText('The payment page did not open');
    expect(left).not.toHaveBeenCalled();
  });
});

describe('a payment on its way when the order runs out', () => {
  const late = 'If you have paid, do not order again. This page is still checking.';
  const over = /Not paid in time|This order will not be paid for/;

  it.each(['expired', 'cancelled'])('is not called failed when the order is first read %s, and its cart is emptied once paid', async (how) => {
    await ordered();
    if (how === 'expired') shop.orders[0]!.expired = true;
    else shop.orders[0]!.state = 'cancelled';
    await reload('/orders/o1');
    await says(late);
    expect(screen.queryByText(over)).toBeNull();
    expect(main().queryByRole('link', { name: 'Back to the cart' })).toBeNull();
    expect(app.readAttempt()?.orderId).toBe('o1');
    shop.orders[0]!.state = 'paid';
    await says('Paid');
    await waitFor(() => expect(app.readAttempt()).toBeUndefined());
    expect(cartNow()).toEqual([]);
  });
});

describe('what happened to the order', () => {
  const at = (hour: string) => `2026-12-20T${hour}Z`;
  const paid = async (more: Record<string, unknown>, shipment?: Record<string, unknown>, state = 'paid') => {
    await ordered();
    Object.assign(shop.orders[0]!, { state, shipment, more: { paid_at: at('10:05:00'), paid_provider: 'stripe', ...more } });
    await reload('/orders/o1');
  };
  const events = async () => {
    const list = await screen.findByRole('list', { name: 'What happened' });
    return within(list).getAllByRole('listitem').map((item) => item.querySelector('span.font-semibold')!.textContent);
  };
  const reads = () => shop.made('GET /shipping/orders/o1/shipment').length;

  it('tells the times of both modules oldest first, and the shipment with its number and address', async () => {
    const write = vi.fn().mockResolvedValue(undefined);
    vi.stubGlobal('navigator', { ...navigator, clipboard: { writeText: write } });
    await paid({}, { status: 'delivered', tracking: 'PL123', shipped_at: at('12:00:00'), delivered_at: at('15:00:00') }, 'fulfilled');
    await says('PL123');
    expect(await events()).toEqual(['Ordered', 'Paid with Stripe', 'Shipped', 'Delivered']);
    const shipment = within(main().getByRole('region', { name: 'Shipment' }));
    expect(shipment.getByText('Delivered')).toBeTruthy();
    expect(shipment.getByText('Prosta 1')).toBeTruthy();
    expect(shipment.queryByRole('link')).toBeNull();
    fireEvent.click(shipment.getByRole('button', { name: 'Copy: Tracking number' }));
    await says('Tracking number copied');
    expect(write).toHaveBeenCalledWith('PL123');
  });

  it.each(['11:59:59', '12:00:00', '12:00:01'])('puts a shipment cancelled at %s after the refund made at noon', async (cancelled) => {
    await paid({ refund_requested_at: at('11:00:00'), refunded_at: at('12:00:00') }, { status: 'cancelled', cancelled_at: at(cancelled) }, 'refunded');
    await within(await screen.findByRole('main')).findByRole('region', { name: 'Shipment' });
    expect(await events()).toEqual(['Ordered', 'Paid with Stripe', 'Refund asked for', 'Refunded', 'Shipment cancelled']);
  });

  it('puts a chargeback before the shipment it cancels', async () => {
    await paid({ charged_back_at: at('12:00:00') }, { status: 'cancelled', cancelled_at: at('12:00:01') }, 'chargeback');
    await within(await screen.findByRole('main')).findByRole('region', { name: 'Shipment' });
    expect(await events()).toEqual(['Ordered', 'Paid with Stripe', 'Payment taken back', 'Shipment cancelled']);
  });

  const comeBack = () => act(() => void document.dispatchEvent(new Event('visibilitychange')));

  it('shows the parcel that shipped while the page was open, keeping the shipment on screen', async () => {
    await paid({}, { status: 'awaiting' });
    await says('Being prepared');
    shop.orders[0]!.shipment = { status: 'shipped', tracking: 'PL123', shipped_at: at('12:00:00') };
    await comeBack();
    expect(main().getByRole('region', { name: 'Shipment' })).toBeTruthy();
    await says('PL123');
    expect(await events()).toEqual(['Ordered', 'Paid with Stripe', 'Shipped']);
  });

  it('never says a refunded order is being prepared, and reads its cancelled shipment later', async () => {
    await paid({ refunded_at: at('12:00:00') }, { status: 'awaiting' }, 'refunded');
    await within(await screen.findByRole('main')).findByRole('region', { name: 'Shipment' });
    expect(screen.queryByText('Being prepared')).toBeNull();
    shop.orders[0]!.shipment = { status: 'cancelled', cancelled_at: at('12:00:00') };
    await comeBack();
    await waitFor(() => expect(within(main().getByRole('region', { name: 'Shipment' })).getByText('Shipment cancelled')).toBeTruthy());
  });

  it('says a refund is in progress', async () => {
    await paid({ refund_requested_at: at('11:00:00') });
    await says('A refund was asked for and is not made yet.');
    expect(main().getAllByText('Refund in progress')).toHaveLength(1);
    expect(await events()).toEqual(['Ordered', 'Paid with Stripe', 'Refund asked for']);
  });

  it('shows no shipment and no error where there is none', async () => {
    await paid({});
    await says('Paid with Stripe');
    await waitFor(() => expect(reads()).toBe(1));
    await waitFor(() => expect(screen.queryByRole('region', { name: 'Shipment' })).toBeNull());
    expect(screen.queryByText('The shipment did not load')).toBeNull();
  });

  it('keeps the order when the shipment does not load, and reads it again', async () => {
    shop.fail.shipment = 503;
    await paid({}, { status: 'awaiting' });
    await says('The shipment did not load');
    expect(main().getByText('Knife a × 1')).toBeTruthy();
    delete shop.fail.shipment;
    fireEvent.click(main().getByRole('button', { name: 'Try again' }));
    await says('Being prepared');
  });

  it('reads the shipment once before the payment, and again when the order is paid', async () => {
    await ordered();
    shop.orders[0]!.shipment = { status: 'awaiting' };
    await reload('/orders/o1');
    await screen.findByRole('timer');
    await waitFor(() => expect(reads()).toBe(1));
    expect(main().queryByRole('region', { name: 'Shipment' })).toBeNull();
    shop.orders[0]!.state = 'paid';
    await says('Being prepared');
    expect(reads()).toBe(2);
  });
});

describe('a "Pay again" that gets no page', () => {
  it.each([
    ['refused', 503],
    ['not answered', 0],
  ])('does not say the order is not paid when it is %s', async (_how, status) => {
    await ordered();
    await reload('/orders/o1');
    if (status) shop.fail.pay = status;
    else shop.lose.add('pay');
    await payAgain();
    await says('If you have already paid, wait for the confirmation. If not, try again in a moment.');
    expect(screen.queryByText(/not paid/i)).toBeNull();
  });
});

describe('a page the browser kept in memory', () => {
  it('reads the cart and the attempt anew, and does not write the old cart back', async () => {
    await ordered();
    // Another page of this browser saw the payment; this one heard nothing of it.
    localStorage.setItem(app.CART_KEY, JSON.stringify({ version: 1, lines: [] }));
    localStorage.removeItem(app.ATTEMPT_KEY);
    expect(app.useCart.getState().lines).toHaveLength(1);
    act(() => void window.dispatchEvent(Object.assign(new Event('pageshow'), { persisted: true })));
    expect(app.useCart.getState().lines).toEqual([]);
    expect(app.useAttempt.getState().attempt).toBeUndefined();
  });
});

describe('the payment method', () => {
  const card = { method: 'card' };
  const blik = { method: 'blik', currency: 'EUR', min_total: 200, max_total: 99_999_999 };
  const radio = (name: RegExp) => main().findByRole<HTMLInputElement>('radio', { name });
  const paySent = () => shop.made('POST /store/orders/o1/pay').map((call) => call.body.method);
  const pay = async () => fireEvent.click(await main().findByRole('button', { name: 'Pay again' }));
  /** An order whose payment page for BLIK was opened, seen from the order's page. */
  const openedWithBlik = async () => {
    shop.terms = [card, blik];
    open();
    fireEvent.click(await radio(/^BLIK/));
    await press();
    await gone();
    await reload('/orders/o1');
    expect((await radio(/^BLIK/)).checked).toBe(true);
  };

  it('is chosen by the customer, with none chosen in advance, and remembered with the attempt', async () => {
    shop.terms = [card, blik];
    open();
    const choices = [await radio(/^Card.*Visa or Mastercard/), await radio(/^BLIK.*6-digit code/)];
    expect(choices.map((choice) => choice.checked)).toEqual([false, false]);
    // One named group of native radios, so the keyboard and a screen reader get them as one choice.
    const group = within(main().getByRole('group', { name: 'How do you want to pay?' }));
    expect(group.getAllByRole<HTMLInputElement>('radio').map((choice) => choice.name)).toEqual(Array(2).fill(choices[0]!.name));
    await press();
    await screen.findByText('Choose how to pay');
    expect(shop.orders).toEqual([]);
    fireEvent.click(choices[1]!);
    await press();
    await gone();
    expect(paySent()).toEqual(['blik']);
    expect(app.readAttempt()).toMatchObject({ provider: 'stripe', payMethod: 'blik', opened: true });
  });

  it('says at which provider where two offer it', async () => {
    shop.providers = ['fake', 'stripe'];
    shop.terms = [card, blik];
    open();
    fireEvent.click(await radio(/^BLIK \(Stripe\)/));
    expect(main().getByRole('radio', { name: /^BLIK \(Test payment, no money moves\)/ })).toBeTruthy();
    await press();
    await gone();
    expect(shop.made('POST /store/orders/o1/pay')[0]!.body).toMatchObject({ provider: 'stripe', method: 'blik' });
  });

  it.each([
    ['is over the largest amount', { ...blik, max_total: 2000 }],
    ['is under the smallest amount', { ...blik, min_total: 3000 }],
    ['is for another currency', { ...blik, currency: 'PLN' }],
  ])('leaves out one that %s', async (_, terms) => {
    shop.terms = [card, terms];
    open();
    await press();
    await gone();
    expect(main().queryByRole('radio')).toBeNull();
    expect(main().queryByText('BLIK')).toBeNull();
    expect(paySent()).toEqual(['card']);
  });

  it('drops a remembered one that no longer fits the order', async () => {
    await openedWithBlik();
    shop.terms = [card, { ...blik, max_total: 2000 }];
    await reload('/orders/o1');
    await pay();
    await gone(2);
    expect(paySent()).toEqual(['blik', 'card']);
    expect(app.readAttempt()).toMatchObject({ payMethod: 'card' });
  });

  it("can be changed on the unpaid order, and follows another tab's change", async () => {
    await openedWithBlik();
    await says('The payment of this order is already open there. You can still choose another way to pay.');
    act(() => {
      const stored = JSON.stringify({ ...app.readAttempt(), payMethod: 'card' });
      localStorage.setItem(app.ATTEMPT_KEY, stored);
      window.dispatchEvent(new StorageEvent('storage', { key: app.ATTEMPT_KEY, newValue: stored }));
    });
    expect((await radio(/^Card/)).checked).toBe(true);
    fireEvent.click(await radio(/^BLIK/));
    fireEvent.click(await radio(/^Card/));
    await pay();
    await gone(2);
    expect(paySent()).toEqual(['blik', 'card']);
  });

  it.each([
    ['session_still_open', 'The way to pay was not changed', 'The earlier payment page is still open.'],
    ['session_no_answer', 'The way to pay was not changed', 'The payment provider did not say how the earlier payment page stands.'],
    ['session_paid', 'This order has already been paid', 'We are reading the order again.'],
  ])('keeps the earlier one when the change is refused with %s', async (word, title, body) => {
    await openedWithBlik();
    shop.refuse = word;
    fireEvent.click(await radio(/^Card/));
    const before = shop.made('GET /store/orders/o1').length;
    await pay();
    await says(title);
    expect(main().getByText(body, { exact: false })).toBeTruthy();
    expect((await radio(/^BLIK/)).checked).toBe(true);
    expect(app.readAttempt()).toMatchObject({ payMethod: 'blik', opened: true });
    // Read once to see that it can still be paid, and once more when the word says it is paid.
    await waitFor(() => expect(shop.made('GET /store/orders/o1').length - before).toBeGreaterThanOrEqual(word === 'session_paid' ? 2 : 1));
    expect(left).toHaveBeenCalledTimes(1);
  });

  it.each([
    ['session_still_open', 'Sposób płatności się nie zmienił'],
    ['session_no_answer', 'Sposób płatności się nie zmienił'],
    ['session_paid', 'To zamówienie jest już opłacone'],
  ])('tells %s in Polish too', async (word, title) => {
    await openedWithBlik();
    shop.refuse = word;
    act(() => app.useSettings.setState({ lang: 'pl' }));
    fireEvent.click(await radio(/^Karta/));
    fireEvent.click(main().getByRole('button', { name: 'Zapłać ponownie' }));
    await says(title);
  });

  /** BLIK is open, then a change to the card gets no answer: it may or may not have been made. */
  const lostChange = async () => {
    await openedWithBlik();
    fireEvent.click(await radio(/^Card/));
    shop.lose.add('pay');
    await pay();
    await says('The payment page did not open');
    expect(app.readAttempt()).toMatchObject({ payMethod: 'blik', askedMethod: 'card' });
  };
  const checked = () => main().getAllByRole<HTMLInputElement>('radio').map((choice) => choice.checked);

  it.each([
    ['session_still_open', 'The earlier payment page is still open. Try again in a moment.', false],
    ['session_still_open', 'The earlier payment page is still open. Try again in a moment.', true],
    ['session_no_answer', 'The payment provider did not say how the earlier payment page stands. Try again in a moment.', false],
    ['session_no_answer', 'The payment provider did not say how the earlier payment page stands. Try again in a moment.', true],
  ])('selects nothing and names no earlier choice on %s after a lost change (reload: %s)', async (word, body, reloaded) => {
    await lostChange();
    if (reloaded) {
      await reload('/orders/o1');
      expect((await radio(/^Card/)).checked).toBe(true);
    }
    shop.refuse = word;
    await pay();
    await says(body);
    expect(checked()).toEqual([false, false]);
    expect(app.readAttempt()!.payMethod).toBeUndefined();
    expect(app.readAttempt()!.askedMethod).toBeUndefined();
    await reload('/orders/o1');
    await radio(/^Card/);
    expect(checked()).toEqual([false, false]);
  });

  it('knows the open page again once a call after a lost change is answered', async () => {
    await lostChange();
    await pay();
    await gone(2);
    expect(app.readAttempt()).toMatchObject({ payMethod: 'card' });
    expect(app.readAttempt()!.askedMethod).toBeUndefined();
    await reload('/orders/o1');
    fireEvent.click(await radio(/^BLIK/));
    shop.refuse = 'session_still_open';
    await pay();
    await says('The earlier payment page is still open. Pay the way you chose before, or try again in a moment.');
    expect((await radio(/^Card/)).checked).toBe(true);
  });

  it('keeps the earlier one when the order cannot be read after the refusal', async () => {
    await openedWithBlik();
    shop.refuse = 'session_still_open';
    fireEvent.click(await radio(/^Card/));
    const answer = shop.fetch;
    let refusedOnce = false;
    vi.stubGlobal('fetch', async (url: string, init?: RequestInit) => {
      if (refusedOnce && url === '/store/orders/o1') throw new TypeError('network');
      refusedOnce ||= url.endsWith('/pay');
      return answer(url, init);
    });
    await pay();
    await says('The shop gave no usable answer');
    expect(app.readAttempt()).toMatchObject({ payMethod: 'blik', opened: true });
    expect(app.readAttempt()!.askedMethod).toBeUndefined();
  });

  it('names no earlier choice where the open page has no known method', async () => {
    await ordered();
    shop.terms = [card, blik];
    await reload('/orders/o1');
    shop.refuse = 'session_still_open';
    fireEvent.click(await radio(/^Card/));
    await pay();
    await says('The earlier payment page is still open. Try again in a moment.');
    expect(checked()).toEqual([false, false]);
  });

  it.each([
    ['session_still_open', '/checkout/review', 'The way to pay was not changed'],
    ['session_paid', '/orders/o1', 'This order has already been paid'],
  ])('refused with %s on the review page, where the customer came back to', async (word, path, title) => {
    shop.terms = [card, blik];
    const router = open();
    fireEvent.click(await radio(/^BLIK/));
    await press();
    await gone();
    act(() => void window.dispatchEvent(Object.assign(new Event('pageshow'), { persisted: true })));
    shop.refuse = word;
    fireEvent.click(await radio(/^Card/));
    await press();
    await says(title);
    expect(router.state.location.pathname).toBe(path);
    expect((await radio(/^BLIK/)).checked).toBe(true);
  });

  it.each([
    [{ paid_method: 'blik' }, 'Paid with BLIK (Stripe)'],
    [{ paid_method: 'card' }, 'Paid with Card (Stripe)'],
    [{ paid_method: 'transfer' }, 'Paid with Stripe'],
    [{}, 'Paid with Stripe'],
  ])('is named on the paid order: %o', async (told, label) => {
    await ordered();
    Object.assign(shop.orders[0]!, { state: 'paid', more: { paid_at: '2026-12-20T10:05:00Z', paid_provider: 'stripe', ...told } });
    await reload('/orders/o1');
    const history = await screen.findByRole('list', { name: 'What happened' });
    expect(within(history).getByText(label)).toBeTruthy();
  });
});

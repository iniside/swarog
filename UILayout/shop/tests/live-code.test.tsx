import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { createMemoryRouter, RouterProvider } from 'react-router';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { CartLine } from '../src/live/cart';
import { json } from './live-fixtures';

const left = vi.hoisted(() => vi.fn());
vi.mock('../src/live/checkout/leave', () => ({ leave: left }));

const line = (id: string, extra: Partial<CartLine> = {}): CartLine => ({ productId: id, familyId: 'f', name: `Knife ${id}`, names: {}, axes: [], price: 1000, currency: 'EUR', source: 'fake', quantity: 1, ...extra });
const home = { recipient: 'Ann Smith', line1: 'Prosta 1', line2: '', postal_code: '00-001', city: 'Warsaw', country: 'PL', phone: '' };

type Lines = { product_id: string; quantity: number }[];
interface Order {
  id: string;
  user: string;
  key: string;
  asked: string;
  lines: Lines;
  code?: string;
  percent: number;
  price: number;
  delivery: number;
  state: string;
}
interface Code {
  percent: number;
  uses?: number;
  once?: boolean;
  least?: number;
}

/** The store as far as a promo code needs it: it counts the uses and never tells the quote about an account. */
class Shop {
  user = '';
  price = 1000;
  freeFrom?: number;
  gone = new Set<string>();
  codes: Record<string, Code> = { LATO10: { percent: 10 } };
  /** The status the quote answers instead. */
  noQuote?: number;
  loseCheckout = false;
  orders: Order[] = [];
  calls: { route: string; body: Record<string, unknown> }[] = [];
  /** A quote for this code is answered when this settles. */
  slow: Record<string, Promise<unknown>> = {};

  made = (route: string) => this.calls.filter((call) => call.route === route).map((call) => call.body);
  sum = (o: Pick<Order, 'lines' | 'price'>) => o.lines.reduce((sum, l) => sum + l.quantity * o.price, 0);
  delivery = (lines: Lines) => (this.freeFrom !== undefined && this.sum({ lines, price: this.price }) >= this.freeFrom ? 0 : 1500);
  unit = (percent: number, price = this.price) => price - Math.round((price * percent) / 100);

  /** Why a code does not apply; `user` is known at the checkout only. */
  refuses(code: string, lines: Lines, user?: string): { reason: string; least?: number } | undefined {
    const rule = this.codes[code];
    if (!rule) return { reason: 'code_not_valid' };
    const counted = this.orders.filter((o) => o.code === code && o.state !== 'cancelled');
    const own = counted.filter((o) => o.user === user);
    const unpaid = own.some((o) => o.state === 'pending');
    if (rule.uses !== undefined && counted.length >= rule.uses) return { reason: unpaid ? 'code_held_by_unpaid_order' : 'code_not_valid' };
    if (rule.once && own.length) return { reason: unpaid ? 'code_held_by_unpaid_order' : 'code_already_used' };
    if (rule.least !== undefined && this.sum({ lines, price: this.price }) < rule.least) return { reason: 'code_sum_too_small', least: rule.least };
    return undefined;
  }

  private view(o: Order) {
    const list = this.sum(o);
    const paid = this.sum({ ...o, price: this.unit(o.percent, o.price) });
    return {
      id: o.id,
      state: o.state,
      currency: 'EUR',
      total: paid + o.delivery,
      lines: o.lines.map((l) => ({ ...l, title: l.product_id, unit_price: this.unit(o.percent, o.price), ...(o.code && { list_price: o.price }) })),
      lines_total: paid,
      ...(o.code && { code: { code: o.code, percent: o.percent, taken_off: list - paid } }),
      delivery: { key: 'courier', names: { en: 'Courier' }, price: o.delivery },
      ...(o.state === 'pending' && { payable_until: new Date(Date.now() + 1_800_000).toISOString() }),
    };
  }

  private quote({ lines: asked, code, delivery_method: method }: { lines: Lines; code?: string; delivery_method?: string }) {
    const lines = asked.filter((l) => !this.gone.has(l.product_id));
    if (!lines.length) return json({ status: 'Invalid', err: 'words' }, 400);
    const refusal = code === undefined ? undefined : this.refuses(code, lines);
    const percent = code === undefined || refusal ? 0 : this.codes[code]!.percent;
    const list = this.sum({ lines, price: this.price });
    const products = this.sum({ lines, price: this.unit(percent) });
    const delivery = method === undefined ? undefined : this.delivery(lines);
    return json({
      currency: 'EUR',
      lines: lines.map((l) => ({ ...l, list_price: this.price, unit_price: this.unit(percent), list_total: l.quantity * this.price, total: l.quantity * this.unit(percent) })),
      left_out: asked.flatMap((l, at) => (this.gone.has(l.product_id) ? [at] : [])),
      list_total: list,
      taken_off: list - products,
      products_total: products,
      ...(delivery !== undefined && { delivery }),
      total: products + (delivery ?? 0),
      ...(percent && { code: { code, percent } }),
      ...(refusal && { refusal }),
    });
  }

  private checkout(user: string, body: Record<string, unknown>) {
    const { lines, idempotency_key: key, code, shown_total: shown } = body as { lines: Lines; idempotency_key: string; code?: string; shown_total?: number };
    const no = (word: string) => json({ status: 'Conflict', err: `${word}: a reason in words: with colons` }, 409);
    const asked = JSON.stringify([lines, body.delivery_method, code]);
    let order = this.orders.find((o) => o.user === user && o.key === key);
    if (order && order.asked !== asked) return no('key_used');
    if (!order) {
      const refusal = code === undefined ? undefined : this.refuses(code, lines, user);
      if (refusal) return no(refusal.reason);
      const percent = code === undefined ? 0 : this.codes[code]!.percent;
      order = { id: `o${this.orders.length + 1}`, user, key, asked, lines, code, percent, price: this.price, delivery: this.delivery(lines), state: 'pending' };
      if (shown !== this.view(order).total) return no('total_changed');
      this.orders.push(order);
    }
    if (this.loseCheckout) {
      this.loseCheckout = false;
      throw new TypeError('network');
    }
    return json(this.view(order), 201);
  }

  fetch = async (url: string, init: RequestInit = {}): Promise<Response> => {
    const method = init.method ?? 'GET';
    const user = ((init.headers ?? {}) as Record<string, string>).Authorization?.replace('Bearer ', '') ?? '';
    const body = (init.body ? JSON.parse(init.body as string) : {}) as Record<string, unknown>;
    this.calls.push({ route: `${method} ${url}`, body });
    if (url === 'config.json') return json({ api_key: 'browser-key' });
    if (url === '/accounts/session/guest') this.user = 'guest1';
    if (url.startsWith('/accounts/session/')) return this.user ? json({ user_id: this.user, token: this.user }) : json({}, 401);
    if (url === '/accounts/me') return json({ identities: [{ provider: 'password', subject: user }] });
    if (url === '/store/products/check') {
      return json((body.product_ids as string[]).map((id) => ({ product_id: id, price: this.price, currency: 'EUR', on_sale: !this.gone.has(id), available: 9 })));
    }
    if (url === '/store/cart/quote') {
      if (this.noQuote) return json({}, this.noQuote);
      const answer = this.quote(body as Parameters<Shop['quote']>[0]);
      await this.slow[String(body.code)];
      return answer;
    }
    if (url === '/store/delivery-methods') return json([{ key: 'courier', names: { en: 'Courier' }, price: 1500, currency: 'EUR', free_from: this.freeFrom, estimated_days: 2 }]);
    if (url === '/store/payment-providers') return json([{ provider: 'stripe' }]);
    if (url === '/shipping/addresses') return json([]);
    if (url === '/store/checkout') return this.checkout(user, body);
    const [, id, action] = /^\/(?:store|shipping)\/orders\/([^/]+)(?:\/(\w+))?$/.exec(url) ?? [];
    const order = this.orders.find((o) => o.id === id && o.user === user);
    if (!order || action === 'returns' || action === 'shipment') return json({}, 404);
    if (action === 'cancel') {
      if (order.state !== 'pending' && order.state !== 'cancelled') return json({}, 409);
      order.state = 'cancelled';
    }
    if (action === 'pay') return json({ redirect_url: `/store/pay/fake/${id}` });
    return json(this.view(order));
  };
}

async function load() {
  vi.resetModules();
  const modules = {
    ...(await import('../src/live/routes')),
    ...(await import('../src/live/account/session')),
    ...(await import('../src/live/cart')),
    ...(await import('../src/live/checkout/draft')),
    ...(await import('../src/live/checkout/attempt')),
    ...(await import('../src/state/settings')),
  };
  modules.useSettings.setState({ lang: 'en' });
  loaded.push(modules);
  return modules;
}

const loaded: { session: { close: () => void } }[] = [];
let app: Awaited<ReturnType<typeof load>>;
let shop: Shop;

beforeEach(async () => {
  shop = new Shop();
  vi.stubGlobal('fetch', shop.fetch);
  app = await load();
  hold([line('a')]);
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

function hold(lines: CartLine[], code?: string) {
  localStorage.setItem(app.CART_KEY, JSON.stringify({ version: 1, lines, code }));
  app.useCart.setState({ lines, code });
}
const ready = () => app.setDraft({ guest: true, email: 'ann@example.com', address: home, method: 'courier' });
function open(path: string) {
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
const click = (name: string) => act(async () => void fireEvent.click(await main().findByRole('button', { name })));
const summary = () => screen.getByRole('region', { name: 'Order summary' }).textContent;
const sums = (text: string) => waitFor(() => expect(summary()).toContain(text));
const field = () => main().findByLabelText<HTMLInputElement>('Promo code');
async function apply(code: string) {
  fireEvent.change(await field(), { target: { value: code } });
  await click('Apply');
}
const orderButton = () => main().findByRole<HTMLButtonElement>('button', { name: 'Order with obligation to pay' });
async function press() {
  await waitFor(async () => expect((await orderButton()).disabled).toBe(false));
  fireEvent.click(await orderButton());
}
const gone = (times = 1) => waitFor(() => expect(left).toHaveBeenCalledTimes(times), { timeout: 3000 });
const quiet = () => act(() => new Promise((done) => setTimeout(done, 60)));
const states = () => shop.orders.map((o) => o.state);
const cancels = () => shop.calls.filter((c) => c.route.endsWith('/cancel'));
const checkouts = () => shop.made('POST /store/checkout');
/** An order with the code whose payment page was opened. */
async function ordered(code = 'LATO10') {
  hold([line('a')], code);
  open('/checkout/review');
  await press();
  await gone();
}

describe('the code in the cart', () => {
  it('is trimmed, counted by the shop and kept with the cart until it is taken off', async () => {
    open('/cart');
    await apply('  lato10 ');
    await main().findByText('Code LATO10: 10% off the products');
    expect(shop.made('POST /store/cart/quote').at(-1)).toEqual({ lines: [{ product_id: 'a', quantity: 1 }], code: 'LATO10' });
    expect(summary()).toContain('Discount LATO10−€1.00');
    expect(summary()).toContain('Sum with the code€9.00');
    await reload('/cart');
    await sums('Sum with the code€9.00');
    await click('Remove code LATO10');
    await sums('Sum of products€10.00');
    expect(app.parseCode(localStorage.getItem(app.CART_KEY))).toBeUndefined();
    expect((await field()).value).toBe('');
  });

  it('that does not apply is told why, and the price stays the full one', async () => {
    shop.codes.DUZY = { percent: 20, least: 5000 };
    open('/cart');
    await apply('nothing');
    await main().findByText('This code is not valid.');
    await apply('duzy');
    await main().findByText('The products this code applies to have to come to at least €50.00.');
    expect(summary()).toContain('Sum of products€10.00');
    expect(summary()).not.toContain('Discount');
  });

  it('speaks Polish', async () => {
    app.useSettings.setState({ lang: 'pl' });
    hold([line('a')], 'LATO10');
    open('/cart');
    await main().findByText('Kod LATO10: 10% taniej na produkty');
    expect(screen.getByRole('region', { name: 'Podsumowanie' }).textContent).toContain('Rabat LATO10');
  });

  it('is counted without the lines that cannot be bought', async () => {
    shop.gone.add('b');
    hold([line('a'), line('b')], 'LATO10');
    open('/cart');
    await sums('Sum with the code€9.00');
    expect(shop.made('POST /store/cart/quote')).toEqual([{ lines: [{ product_id: 'a', quantity: 1 }], code: 'LATO10' }]);
  });

  it.each([404, 403])('has no field where the quote answers %i, and an order goes without it', async (status) => {
    shop.noQuote = status;
    hold([line('a')], 'LATO10');
    const router = open('/cart');
    await waitFor(() => expect(shop.made('POST /store/cart/quote')).not.toEqual([]));
    await quiet();
    expect(main().queryByLabelText('Promo code')).toBeNull();
    expect(summary()).toContain('Sum of products€10.00');
    await act(() => router.navigate('/checkout/review'));
    await press();
    await gone();
    expect(checkouts()).toEqual([expect.not.objectContaining({ code: expect.anything() })]);
    expect(checkouts()[0]).toMatchObject({ shown_total: 2500 });
  });

  it('that could not be checked stops the order until it is, or is taken off', async () => {
    shop.noQuote = 503;
    hold([line('a')], 'LATO10');
    open('/checkout/review');
    await main().findByText('Code LATO10 could not be checked');
    expect((await orderButton()).disabled).toBe(true);
    shop.noQuote = undefined;
    await click('Try again');
    await sums('Total€24.00');
    await waitFor(async () => expect((await orderButton()).disabled).toBe(false));
  });

  it('is counted again when the price changed under the quote', async () => {
    hold([line('a')], 'LATO10');
    const answer = shop.fetch;
    let checks = 0;
    vi.stubGlobal('fetch', async (url: string, init?: RequestInit) => {
      const response = await answer(url, init);
      if (url === '/store/products/check' && ++checks === 1) shop.price = 2000;
      return response;
    });
    open('/cart');
    await sums('Sum with the code€18.00');
    expect(summary()).toContain('Sum of products€20.00');
    expect(checks).toBe(2);
  });
});

describe('an answer that arrives late', () => {
  it.each([
    ['another code was given', () => app.setCode('INNY20'), 'Sum with the code€8.00'],
    ['the code was taken off', () => app.dropCode('LATO10'), 'Sum of products€10.00'],
    ['the cart changed', () => app.setQuantity('a', 3), 'Sum with the code€27.00'],
  ])('after %s changes nothing', async (_name, change, expected) => {
    shop.codes.INNY20 = { percent: 20 };
    let answer = () => {};
    shop.slow.LATO10 = new Promise<void>((done) => (answer = done));
    hold([line('a')], 'LATO10');
    open('/cart');
    await waitFor(() => expect(shop.made('POST /store/cart/quote')).toHaveLength(1));
    delete shop.slow.LATO10;
    act(change);
    await sums(expected);
    await act(async () => answer());
    await quiet();
    expect(summary()).toContain(expected);
  });

  it('for the customer who was signed in before shows nothing of their order', async () => {
    shop.codes.LATO10 = { percent: 10, uses: 1 };
    await ordered();
    cleanup();
    let answer = () => {};
    const slow = new Promise<void>((done) => (answer = done));
    const fetch = shop.fetch;
    vi.stubGlobal('fetch', async (url: string, init?: RequestInit) => {
      const response = await fetch(url, init);
      if (url === '/store/orders/o1') await slow;
      return response;
    });
    open('/cart');
    await waitFor(() => expect(shop.made('GET /store/orders/o1')).not.toEqual([]));
    shop.user = 'bob';
    await act(() => app.session.signIn('login', {}));
    await main().findByText('This code is not valid.');
    await act(async () => answer());
    await quiet();
    expect(summary()).toContain('Sum of products€10.00');
    expect(main().queryByRole('button', { name: 'Cancel that order' })).toBeNull();
  });

  it('or a code of another tab is followed at once', async () => {
    open('/cart');
    await field();
    const newValue = JSON.stringify({ version: 1, lines: [line('a')], code: 'LATO10' });
    act(() => void window.dispatchEvent(new StorageEvent('storage', { key: app.CART_KEY, newValue })));
    await sums('Sum with the code€9.00');
    act(() => void window.dispatchEvent(new StorageEvent('storage', { key: app.CART_KEY, newValue: JSON.stringify({ version: 1, lines: [line('a')] }) })));
    await sums('Sum of products€10.00');
  });
});

describe('ordering with a code', () => {
  it('sends the code and the total of the quote, and remembers both with the order', async () => {
    await ordered();
    expect(summary()).toContain('Discount LATO10−€1.00');
    expect(checkouts()).toEqual([{ lines: [{ product_id: 'a', quantity: 1 }], idempotency_key: expect.any(String), delivery_method: 'courier', shown_total: 2400, code: 'LATO10' }]);
    expect(app.readAttempt()).toMatchObject({ orderId: 'o1', code: 'LATO10', price: { total: 2400 } });
    expect(app.useCart.getState().code).toBe('LATO10');
  });

  it('measures free delivery before the discount', async () => {
    shop.freeFrom = 2000;
    hold([line('a', { quantity: 2 })], 'LATO10');
    open('/checkout/delivery');
    await main().findByRole('radio', { name: /Courier: Free/ });
    await sums('Total€18.00');
    expect(summary()).toContain('DeliveryFree');
  });

  it('with another code or none is a new order that replaces the unpaid one', async () => {
    shop.codes.INNY20 = { percent: 20 };
    shop.codes.DRUGI10 = { percent: 10 };
    await ordered();
    for (const [code, total] of [['DRUGI10', 2400], ['INNY20', 2300], [undefined, 2500]] as const) {
      hold([line('a')], code);
      ready();
      await reload('/checkout/review');
      await press();
      await waitFor(() => expect(checkouts().at(-1)).toMatchObject({ shown_total: total, ...(code && { code }) }));
      await waitFor(() => expect(app.readAttempt()?.opened).toBe(true));
    }
    expect(states()).toEqual(['cancelled', 'cancelled', 'cancelled', 'pending']);
    expect(new Set(checkouts().map((c) => c.idempotency_key)).size).toBe(4);
    expect(checkouts().at(-1)).not.toHaveProperty('code');
  });

  it('already used by the account takes the code off and orders nothing before the next press', async () => {
    shop.codes.LATO10 = { percent: 10, once: true };
    await ordered();
    shop.orders[0]!.state = 'paid';
    app.forgetAttempt();
    ready();
    hold([line('a')], 'LATO10');
    await reload('/checkout/review');
    await press();
    await main().findByText(/You have already used this code/);
    expect(app.useCart.getState().code).toBeUndefined();
    await main().findByText(/The total was €24.00 and is €25.00 now/);
    expect(shop.orders).toHaveLength(1);
    await press();
    await gone(2);
    expect(checkouts().at(-1)).toMatchObject({ shown_total: 2500 });
  });

  it('held by an unpaid order this browser does not know says so and offers to take the code off', async () => {
    shop.codes.LATO10 = { percent: 10, once: true };
    await ordered();
    app.forgetAttempt();
    ready();
    await reload('/checkout/review');
    await press();
    await main().findByText(/An order of yours that is not paid holds this code/);
    expect(app.useCart.getState().code).toBe('LATO10');
    expect(cancels()).toEqual([]);
    await click('Remove code LATO10');
    await sums('Total€25.00');
  });

  it('whose percentage changed asks for a new quote', async () => {
    hold([line('a')], 'LATO10');
    open('/checkout/review');
    await waitFor(async () => expect((await orderButton()).disabled).toBe(false));
    shop.codes.LATO10 = { percent: 20 };
    await press();
    await main().findByText(/The total was €24.00 and is €23.00 now/);
    expect(app.readAttempt()).toBeUndefined();
    await press();
    await gone();
    expect(checkouts().map((c) => c.shown_total)).toEqual([2400, 2300]);
  });

  it('that ended meanwhile is refused, never ordered at the full price', async () => {
    hold([line('a')], 'LATO10');
    open('/checkout/review');
    await waitFor(async () => expect((await orderButton()).disabled).toBe(false));
    delete shop.codes.LATO10;
    await press();
    await main().findByText('Code LATO10 does not count here');
    expect((await orderButton()).disabled).toBe(true);
    expect(shop.orders).toEqual([]);
    await click('Remove code LATO10');
    await press();
    await gone();
    expect(shop.orders[0]).toMatchObject({ code: undefined });
  });
});

describe("the attempt's unpaid order", () => {
  it('with the last use is gone on with for the same cart, at its own numbers, and nothing is cancelled', async () => {
    shop.codes.LATO10 = { percent: 10, uses: 1 };
    await ordered();
    shop.price = 1300;
    await reload('/cart');
    await sums('Sum with the code€9.00');
    expect(summary()).toContain('Sum of products€10.00');
    await reload('/checkout/review');
    await sums('Total€24.00');
    expect(cancels()).toEqual([]);
    await press();
    await gone(2);
    expect(states()).toEqual(['pending']);
    expect(cancels()).toEqual([]);
    expect(checkouts()).toHaveLength(1);
  });

  it('is gone on with after a lost answer, though the quote calls the code not valid', async () => {
    shop.codes.LATO10 = { percent: 10, uses: 1 };
    shop.loseCheckout = true;
    hold([line('a')], 'LATO10');
    open('/checkout/review');
    await press();
    await main().findByText('The shop gave no usable answer');
    await reload('/checkout/review');
    await sums('Total€24.00');
    await press();
    await gone();
    expect(shop.orders).toHaveLength(1);
    expect(checkouts()).toHaveLength(2);
    expect(checkouts()[1]).toEqual(checkouts()[0]);
  });

  it('with the last use is cancelled for a changed cart only when asked, and the code then counts', async () => {
    shop.codes.LATO10 = { percent: 10, uses: 1 };
    await ordered();
    hold([line('a', { quantity: 2 })], 'LATO10');
    ready();
    await reload('/cart');
    await main().findByText('Your earlier order holds this code');
    expect(main().getAllByRole('button', { name: 'Remove code LATO10' })).toHaveLength(1);
    await reload('/checkout/review');
    await main().findByText('Your earlier order holds this code');
    expect((await orderButton()).disabled).toBe(true);
    await quiet();
    expect(cancels()).toEqual([]);
    await click('Cancel that order');
    await sums('Total€33.00');
    expect(states()).toEqual(['cancelled']);
    await press();
    await gone(2);
    expect(shop.orders[1]).toMatchObject({ code: 'LATO10', state: 'pending' });
  });

  it('paid meanwhile is not cancelled but shown', async () => {
    shop.codes.LATO10 = { percent: 10, uses: 1 };
    await ordered();
    hold([line('a', { quantity: 2 })], 'LATO10');
    const router = await reload('/cart');
    await main().findByText('Your earlier order holds this code');
    shop.orders[0]!.state = 'paid';
    await click('Cancel that order');
    await waitFor(() => expect(router.state.location.pathname).toBe('/orders/o1'));
    expect(states()).toEqual(['paid']);
  });

  it('with a code for one use per account is replaced by the press for a changed cart, not before', async () => {
    shop.codes.LATO10 = { percent: 10, once: true };
    await ordered();
    hold([line('a', { quantity: 2 })], 'LATO10');
    ready();
    await reload('/cart');
    await sums('Sum with the code€18.00');
    await reload('/checkout/review');
    await sums('Total€33.00');
    expect(cancels()).toEqual([]);
    await press();
    await gone(2);
    expect(states()).toEqual(['cancelled', 'pending']);
    expect(shop.orders[1]!.code).toBe('LATO10');
  });

  it.each([
    ['LATO10', undefined],
    ['INNY20', 'INNY20'],
  ])('once paid takes its code out of a cart that has %s', async (now, after) => {
    await ordered();
    hold([line('a'), line('b')], now);
    shop.orders[0]!.state = 'paid';
    await reload('/orders/o1');
    await waitFor(() => expect(app.readAttempt()).toBeUndefined());
    expect(app.useCart.getState().lines.map((l) => l.productId)).toEqual(['b']);
    expect(app.useCart.getState().code).toBe(after);
    expect(app.parseCode(localStorage.getItem(app.CART_KEY))).toBe(after);
  });
});

import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { createMemoryRouter, RouterProvider } from 'react-router';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { CartLine } from '../src/live/cart';
import { json, refuse } from './live-fixtures';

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
  set?: number;
}
interface Piece {
  product_id: string;
  quantity: number;
  set: boolean;
  setPrice: number;
  unit: number;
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
  /** The percentage of a set of one 'a' with one 'b'. */
  set?: number;
  /** A VAT rate of everything sold, in basis points; while absent the store tells no VAT. */
  vatRate?: number;
  /** A second method beside the courier, so none is picked for the customer. */
  twoMethods = false;
  /** The shop's setting: a set or a code, whichever is cheaper. */
  oneOfThem = false;
  /** The shop's setting: beside a set the code lowers one piece only, here the last outside every set. */
  onePiece = false;
  loseCheckout = false;
  orders: Order[] = [];
  calls: { route: string; body: Record<string, unknown> }[] = [];
  /** A quote for this code is answered when this settles. */
  slow: Record<string, Promise<unknown>> = {};

  made = (route: string) => this.calls.filter((call) => call.route === route).map((call) => call.body);
  sum = (o: Pick<Order, 'lines' | 'price'>) => o.lines.reduce((sum, l) => sum + l.quantity * o.price, 0);
  delivery = (lines: Lines) => (this.freeFrom !== undefined && this.sum({ lines, price: this.price }) >= this.freeFrom ? 0 : 1500);
  private vat(gross: number) {
    if (this.vatRate === undefined) return {};
    const net = Math.round((gross * 10_000) / (10_000 + this.vatRate));
    return { vat: { net, vat: gross - net, gross, rates: [{ rate_bp: this.vatRate, net, vat: gross - net, gross }] } };
  }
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

  /** The cart's pieces by set and price, in the order asked. */
  pieces(lines: Lines, price: number, percent: number, set?: number): Piece[] {
    const of = (id: string) => lines.filter((l) => l.product_id === id).reduce((n, l) => n + l.quantity, 0);
    const times = set === undefined ? 0 : Math.min(of('a'), of('b'));
    const left: Record<string, number> = { a: times, b: times };
    const all = lines.flatMap((l) => {
      const inSet = Math.min(left[l.product_id] ?? 0, l.quantity);
      if (inSet) left[l.product_id]! -= inSet;
      const part = (quantity: number, isSet: boolean) => {
        const setPrice = isSet ? this.unit(set!, price) : price;
        return { product_id: l.product_id, quantity, set: isSet, setPrice, unit: this.unit(this.onePiece && times ? 0 : percent, setPrice) };
      };
      return [...(inSet ? [part(inSet, true)] : []), ...(l.quantity > inSet ? [part(l.quantity - inSet, false)] : [])];
    });
    const single = this.onePiece && times && percent ? all.filter((p) => !p.set).at(-1) : undefined;
    if (single) single.unit = this.unit(percent, single.setPrice);
    return all;
  }

  private sets(pieces: Piece[], price: number, percent?: number) {
    const inSet = pieces.filter((p) => p.set);
    if (!inSet.length) return [];
    const off = inSet.reduce((sum, p) => sum + p.quantity * (price - p.setPrice), 0);
    return [{ id: 's1', name: { en: 'Pair', pl: 'Para' }, percent, times: inSet[0]!.quantity, taken_off: off }];
  }

  private view(o: Order) {
    const pieces = this.pieces(o.lines, o.price, o.percent, o.set);
    const paid = pieces.reduce((sum, p) => sum + p.quantity * p.unit, 0);
    const codeOff = pieces.reduce((sum, p) => sum + p.quantity * (p.setPrice - p.unit), 0);
    const sets = this.sets(pieces, o.price, o.set);
    return {
      id: o.id,
      state: o.state,
      currency: 'EUR',
      total: paid + o.delivery,
      ...this.vat(paid + o.delivery),
      lines: pieces.map((p, index) => ({
        index,
        product_id: p.product_id,
        quantity: p.quantity,
        title: p.product_id,
        unit_price: p.unit,
        ...(o.code && { list_price: p.setPrice }),
        ...(p.set && { set: 's1', price_before_set: o.price }),
      })),
      lines_total: paid,
      ...(o.code && { code: { code: o.code, percent: o.percent, taken_off: codeOff } }),
      ...(sets.length && { sets }),
      delivery: { key: 'courier', names: { en: 'Courier' }, price: o.delivery },
      ...(o.state === 'pending' && { payable_until: new Date(Date.now() + 1_800_000).toISOString() }),
    };
  }

  private quote({ lines: asked, code, delivery_method: method }: { lines: Lines; code?: string; delivery_method?: string }) {
    const lines = asked.filter((l) => !this.gone.has(l.product_id));
    if (!lines.length) return refuse(400, 'words');
    const refusal = code === undefined ? undefined : (this.refuses(code, lines) ?? this.setsCheaper(code, lines));
    const percent = code === undefined || refusal ? 0 : this.codes[code]!.percent;
    const list = this.sum({ lines, price: this.price });
    const pieces = this.pieces(lines, this.price, percent, this.set);
    const products = pieces.reduce((sum, p) => sum + p.quantity * p.unit, 0);
    const sets = this.sets(pieces, this.price, this.set);
    const setsOff = sets.reduce((sum, one) => sum + one.taken_off, 0);
    const delivery = method === undefined ? undefined : this.delivery(lines);
    return json({
      currency: 'EUR',
      lines: lines.map((l) => {
        const own = pieces.filter((p) => p.product_id === l.product_id);
        return {
          ...l,
          list_price: this.price,
          unit_price: Math.max(...own.map((p) => p.unit)),
          list_total: l.quantity * this.price,
          total: own.reduce((sum, p) => sum + p.quantity * p.unit, 0),
          ...(sets.length && { pieces: own.map((p) => ({ quantity: p.quantity, list_price: this.price, set_price: p.setPrice, unit_price: p.unit, ...(p.set && { set: 's1' }) })) }),
        };
      }),
      ...(sets.length && { sets }),
      left_out: asked.flatMap((l, at) => (this.gone.has(l.product_id) ? [at] : [])),
      list_total: list,
      taken_off: list - setsOff - products,
      products_total: products,
      ...(delivery !== undefined && { delivery }),
      total: products + (delivery ?? 0),
      ...this.vat(products + (delivery ?? 0)),
      ...(percent && { code: { code, percent } }),
      ...(refusal && { refusal }),
    });
  }

  private setsCheaper(code: string, lines: Lines) {
    if (!this.oneOfThem || this.set === undefined) return undefined;
    const total = (percent: number, set?: number) => this.pieces(lines, this.price, percent, set).reduce((sum, p) => sum + p.quantity * p.unit, 0);
    return total(this.codes[code]!.percent) < total(0, this.set) ? undefined : { reason: 'code_sets_cheaper' };
  }

  private checkout(user: string, body: Record<string, unknown>) {
    const { lines, idempotency_key: key, code, shown_total: shown } = body as { lines: Lines; idempotency_key: string; code?: string; shown_total?: number };
    const no = (word: string) => refuse(409, `${word}: a reason in words: with colons`);
    const asked = JSON.stringify([lines, body.delivery_method, code]);
    let order = this.orders.find((o) => o.user === user && o.key === key);
    if (order && order.asked !== asked) return no('key_used');
    if (!order) {
      const refusal = code === undefined ? undefined : (this.refuses(code, lines, user) ?? this.setsCheaper(code, lines));
      if (refusal) return no(refusal.reason);
      const percent = code === undefined ? 0 : this.codes[code]!.percent;
      order = { id: `o${this.orders.length + 1}`, user, key, asked, lines, code, percent, price: this.price, delivery: this.delivery(lines), state: 'pending', set: this.set };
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
      if (this.noQuote) return refuse(this.noQuote);
      const answer = this.quote(body as Parameters<Shop['quote']>[0]);
      await this.slow[String(body.code)];
      return answer;
    }
    if (url === '/store/delivery-methods') return json([{ key: 'courier', names: { en: 'Courier' }, price: 1500, currency: 'EUR', free_from: this.freeFrom, estimated_days: 2 }, ...(this.twoMethods ? [{ key: 'post', names: { en: 'Post' }, price: 900, currency: 'EUR', estimated_days: 3 }] : [])]);
    if (url === '/store/payment-providers') return json([{ provider: 'stripe' }]);
    if (url === '/shipping/addresses') return json([]);
    if (url === '/store/checkout') return this.checkout(user, body);
    const [, id, action] = /^\/(?:store|shipping)\/orders\/([^/]+)(?:\/(\w+))?$/.exec(url) ?? [];
    const order = this.orders.find((o) => o.id === id && o.user === user);
    if (!order || action === 'returns' || action === 'shipment') return refuse(404);
    if (action === 'cancel') {
      if (order.state !== 'pending' && order.state !== 'cancelled') return refuse(409);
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

  it('is told apart from an attempt the shop has with other contents, also for a private customer', async () => {
    hold([line('a')]);
    open('/checkout/review');
    await waitFor(async () => expect((await orderButton()).disabled).toBe(false));
    const answer = shop.fetch;
    vi.stubGlobal('fetch', async (url: string, init?: RequestInit) => (url === '/store/checkout' ? refuse(409, 'key_used: the idempotency key was used for another cart') : answer(url, init)));
    await press();
    await main().findByText(/already has an order from this attempt with other contents/);
    vi.stubGlobal('fetch', answer);
    await press();
    await gone();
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

describe('product sets', () => {
  beforeEach(() => {
    shop.set = 10;
    shop.codes.PIEC = { percent: 5 };
  });
  const pair = (code?: string) => hold([line('a', { quantity: 2 }), line('b')], code);
  const rows = () => summary()!;

  it('are told without anything being typed, one row each, and the rows add up', async () => {
    pair();
    open('/cart');
    await sums('Sum with discounts€28.00');
    expect(rows()).toContain('Sum of products€30.00');
    expect(rows()).toContain('Set discount: Pair−€2.00');
    expect(main().getAllByText('1 × set −10%: €9.00 a piece')).toHaveLength(2);
    expect(shop.made('POST /store/cart/quote')).toEqual([{ lines: [{ product_id: 'a', quantity: 2 }, { product_id: 'b', quantity: 1 }] }]);
    act(() => app.useSettings.setState({ lang: 'pl' }));
    expect(screen.getByRole('region', { name: 'Podsumowanie' }).textContent).toContain('Rabat za zestaw: Para');
  });

  it('keep their row beside the row of a code', async () => {
    pair('LATO10');
    open('/cart');
    await sums('Sum with the code€25.20');
    expect(rows()).toContain('Sum of products€30.00');
    expect(rows()).toContain('Set discount: Pair−€2.00');
    expect(rows()).toContain('Discount LATO10−€2.80');
  });

  it('that take nothing off get no row', async () => {
    shop.set = 0;
    pair();
    open('/cart');
    await sums('Sum of products€30.00');
    expect(rows()).not.toContain('Set discount');
  });

  it('cheaper than the code stay on the page, and nothing is ordered until the code is taken off', async () => {
    shop.oneOfThem = true;
    pair('PIEC');
    open('/checkout/review');
    await main().findByText(/The sets in your cart are cheaper than this code/);
    await sums('Total€43.00');
    expect(rows()).toContain('Set discount: Pair−€2.00');
    expect(rows()).not.toContain('Discount PIEC');
    expect((await orderButton()).disabled).toBe(true);
    await click('Remove code PIEC');
    await waitFor(async () => expect((await orderButton()).disabled).toBe(false));
    await press();
    await gone();
    expect(checkouts()).toEqual([expect.objectContaining({ shown_total: 4300 })]);
  });

  it('show no total while the quote fails, ask once, and ask again on a press', async () => {
    shop.noQuote = 503;
    pair();
    open('/cart');
    await main().findByText('The price could not be worked out');
    await quiet();
    expect(rows()).not.toContain('€');
    expect(shop.made('POST /store/cart/quote')).toHaveLength(1);
    shop.noQuote = undefined;
    await click('Try again');
    await sums('Sum with discounts€28.00');
  });

  it('are not counted by a server without the quote', async () => {
    shop.noQuote = 404;
    pair();
    open('/cart');
    await sums('Sum of products€30.00');
    expect(rows()).not.toContain('Set discount');
  });

  it('send one quote for quick presses, and none for an empty cart', async () => {
    pair();
    open('/cart');
    await sums('Sum with discounts€28.00');
    act(() => app.setQuantity('a', 3));
    act(() => app.setQuantity('a', 4));
    expect(rows()).not.toContain('€');
    await sums('Sum with discounts€48.00');
    expect(shop.made('POST /store/cart/quote')).toHaveLength(2);
    act(() => app.useCart.setState({ lines: [] }));
    await quiet();
    expect(shop.made('POST /store/cart/quote')).toHaveLength(2);
  });

  it('that ended before "order and pay" are not ordered at the old price', async () => {
    pair();
    open('/checkout/review');
    await waitFor(async () => expect((await orderButton()).disabled).toBe(false));
    await sums('Total€43.00');
    shop.set = undefined;
    await press();
    await main().findByText(/The total was €43.00 and is €45.00 now/);
    expect(shop.orders).toEqual([]);
    expect(rows()).not.toContain('Set discount');
    await press();
    await gone();
    expect(checkouts().map((c) => c.shown_total)).toEqual([4300, 4500]);
  });

  it('keep an unpaid split order at its own numbers when the page goes on with it', async () => {
    pair();
    open('/checkout/review');
    await press();
    await gone();
    shop.set = undefined;
    shop.price = 1300;
    await reload('/checkout/review');
    await sums('Total€43.00');
    expect(rows()).toContain('Sum of products€30.00');
    expect(rows()).toContain('Set discount: Pair−€2.00');
    expect(main().getAllByText('1 × set −10%: €9.00 a piece')).toHaveLength(2);
    await press();
    await gone(2);
    expect(checkouts()).toHaveLength(1);
    await reload('/orders/o1');
    await main().findAllByText('1 × set −10%: €9.00 a piece');
    expect(rows()).toContain('Set discount: Pair−€2.00');
    expect(rows()).toContain('Total€43.00');
    expect(main().getAllByText('a × 1')).toHaveLength(2);
  });

  it('leave the field on the cart page of an unpaid order made without a code', async () => {
    pair();
    open('/checkout/review');
    await press();
    await gone();
    await reload('/cart');
    await sums('Sum with discounts€28.00');
    await apply('lato10');
    await main().findByText('Code LATO10 is applied: what it takes off is in its row');
    expect(shop.made('POST /store/cart/quote').at(-1)).toMatchObject({ code: 'LATO10' });
    expect(rows()).toContain('Discount LATO10−€2.80');
  });

  it('have no code field for that order on a server without the quote', async () => {
    pair();
    open('/checkout/review');
    await press();
    await gone();
    shop.noQuote = 404;
    await reload('/cart');
    await waitFor(() => expect(main().queryByLabelText('Promo code')).toBeNull());
    await quiet();
    expect(main().queryByLabelText('Promo code')).toBeNull();
  });

  it('beside a code on one piece do not claim it lowers every product, and mark that piece', async () => {
    shop.onePiece = true;
    pair('LATO10');
    open('/cart');
    await sums('Sum with the code€27.00');
    expect(main().getByText('Code LATO10 is applied: what it takes off is in its row')).toBeTruthy();
    expect(main().queryByText(/off the products/)).toBeNull();
    expect(main().getAllByText('1 × lowered by the code: €9.00 a piece')).toHaveLength(1);
    await reload('/checkout/review');
    await sums('Total€42.00');
    expect(main().getAllByText('1 × lowered by the code: €9.00 a piece')).toHaveLength(1);
  });

  it('beside a code on every piece mark none of them', async () => {
    pair('LATO10');
    open('/cart');
    await sums('Sum with the code€25.20');
    expect(main().queryByText(/lowered by the code/)).toBeNull();
  });
});

describe('the VAT in the total', () => {
  beforeEach(() => {
    shop.vatRate = 2300;
  });

  it('is told in the checkout, of the products alone until a delivery is chosen', async () => {
    shop.twoMethods = true;
    app.setDraft({ method: undefined });
    open('/checkout/delivery');
    await sums('Including VAT: €1.87');
    cleanup();
    ready();
    open('/checkout/review');
    await sums('Total€25.00Including VAT: €4.67');
  });

  it('is told on the order, and in the checkout that goes on with it', async () => {
    await ordered();
    await reload('/checkout/review');
    await sums('Total€24.00Including VAT: €4.49');
    await reload('/orders/o1');
    await sums('Total€24.00Including VAT: €4.49');
    act(() => app.useSettings.setState({ lang: 'pl' }));
    expect(main().getByText(/^W tym VAT: 4,49\s€$/)).toBeTruthy();
  });

  it('is not told under a sum of products that an order kept with its delivery', async () => {
    await ordered();
    shop.twoMethods = true;
    app.setDraft({ method: undefined });
    await reload('/checkout/delivery');
    await sums('Sum with the code€9.00');
    expect(summary()).not.toContain('VAT');
  });

  it('is not told when the shop does not tell it', async () => {
    shop.vatRate = undefined;
    await ordered();
    expect(summary()).toContain('Total€24.00');
    expect(summary()).not.toContain('VAT');
    await reload('/orders/o1');
    await sums('Total€24.00');
    expect(summary()).not.toContain('VAT');
  });
});

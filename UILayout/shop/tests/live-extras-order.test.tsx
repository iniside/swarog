import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { createMemoryRouter, RouterProvider } from 'react-router';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { CartExtra, CartLine } from '../src/live/cart';
import { json, refuse } from './live-fixtures';

const left = vi.hoisted(() => vi.fn());
vi.mock('../src/live/checkout/leave', () => ({ leave: left }));

type Body = Record<string, unknown>;
interface AskedLine {
  product_id: string;
  quantity: number;
  extras?: { key: string; text?: string }[];
}
interface Order {
  id: string;
  key: string;
  lines: AskedLine[];
  state: string;
  /** What else the store says of it. */
  more: Body;
}

const home = { recipient: 'Ann Smith', line1: 'Prosta 1', line2: '', postal_code: '00-001', city: 'Warsaw', country: 'PL', phone: '' };
const engraving = (text: string): CartExtra => ({ key: 'engraving', text, names: { en: 'Engraving', pl: 'Grawer' }, price: 500, noReturn: true });
const wrap: CartExtra = { key: 'wrap', names: { en: 'Gift wrap', pl: 'Pakowanie' }, price: 200 };
const line = (id: string, extra: Partial<CartLine> = {}): CartLine => ({ productId: id, familyId: 'f', name: `Knife ${id}`, names: {}, axes: [], price: 1000, currency: 'EUR', source: 'fake', quantity: 1, ...extra });

/** A store whose products cost 10.00, delivered for 15.00, and the shipping of its orders. */
class Shop {
  offers: Record<string, { names: object; price: number; no_return?: boolean }> = { engraving: { names: engraving('').names, price: 500, no_return: true }, wrap: { names: wrap.names, price: 200 } };
  /** Keys of offers switched off since. */
  off: string[] = [];
  /** The checkout is answered by a store older than extras. */
  old = false;
  available = 9;
  orders: Order[] = [];
  returns: Body[] = [];
  /** The word the next checkout or return is refused with. */
  word?: string;
  /** The checkout is carried out and its answer lost. */
  lose = false;
  payFails = false;
  calls: { route: string; body: Body }[] = [];

  made = (route: string) => this.calls.filter((call) => call.route === `POST ${route}`).map((call) => call.body);

  on = ({ key }: { key: string }) => !this.off.includes(key);

  sums(lines: AskedLine[]) {
    const goods = lines.reduce((sum, l) => sum + l.quantity * 1000, 0);
    const extras = lines.reduce((sum, l) => sum + (l.extras ?? []).reduce((n, { key }) => n + this.offers[key]!.price * l.quantity, 0), 0);
    return { goods, extras, total: goods + extras + 1500 };
  }

  view({ id, lines, state, more }: Order) {
    const { goods, extras, total } = this.sums(lines);
    return {
      id,
      number: `N-${id}`,
      state,
      total,
      currency: 'EUR',
      lines: lines.map((l, index) => ({
        index,
        product_id: l.product_id,
        quantity: l.quantity,
        title: `Knife ${l.product_id}`,
        unit_price: 1000,
        ...(l.extras && { extras: l.extras.map(({ key, text }) => ({ key, names: this.offers[key]!.names, unit_price: this.offers[key]!.price, ...(text && { text }), no_return: this.offers[key]!.no_return ?? false })) }),
      })),
      lines_total: goods,
      ...(lines.some((l) => l.extras) && { extras_total: extras }),
      delivery: { key: 'courier', names: { en: 'Courier', pl: 'Kurier' }, price: 1500 },
      created_at: '2026-12-20T10:00:00Z',
      attention: [],
      ...(state === 'pending' && { payable_until: new Date(Date.now() + 30 * 60_000).toISOString() }),
      ...more,
    };
  }

  quote({ lines, delivery_method: method }: { lines: AskedLine[]; delivery_method?: string }) {
    const has = (l: AskedLine) => (l.extras ?? []).filter(this.on);
    const { goods, extras } = this.sums(lines.map((l) => ({ ...l, extras: has(l) })));
    return {
      currency: 'EUR',
      lines: lines.map((l) => {
        const refused = (l.extras ?? []).filter((extra) => !this.on(extra)).map(({ key }) => ({ key, reason: 'extra_not_offered' }));
        return {
          product_id: l.product_id,
          quantity: l.quantity,
          list_price: 1000,
          unit_price: 1000,
          list_total: 1000 * l.quantity,
          total: 1000 * l.quantity,
          ...(has(l).length > 0 && { extras: has(l).map(({ key }) => ({ key, names: this.offers[key]!.names, price: this.offers[key]!.price, total: this.offers[key]!.price * l.quantity })) }),
          ...(refused.length > 0 && { refused_extras: refused }),
        };
      }),
      left_out: [],
      list_total: goods,
      taken_off: 0,
      products_total: goods,
      ...(extras > 0 && { extras_total: extras }),
      ...(method && { delivery: 1500 }),
      total: goods + extras + (method ? 1500 : 0),
    };
  }

  checkout(body: { lines: AskedLine[]; idempotency_key: string; shown_total: number }) {
    const { lines, idempotency_key: key, shown_total: shown } = body;
    let order = this.orders.find((one) => one.key === key);
    if (order && JSON.stringify(order.lines) !== JSON.stringify(lines)) return refuse(409, 'key_used: the idempotency key was used for another cart');
    if (!order) {
      if (this.word) return refuse(409, `${this.word}: an extra of line 1 cannot be had`);
      if (!this.old && lines.some((l) => l.extras?.some((extra) => !this.on(extra)))) return refuse(409, 'extra_not_offered: an extra of line 1 cannot be had');
      const kept = this.old ? lines.map(({ extras: _, ...rest }) => rest) : lines;
      if (this.sums(kept).total !== shown) return refuse(409, 'total_changed: words');
      order = { id: `o${this.orders.length + 1}`, key, lines: kept, state: 'pending', more: {} };
      this.orders.push(order);
    }
    if (this.lose) {
      this.lose = false;
      throw new TypeError('network');
    }
    return json(this.view(order), 201);
  }

  fetch = async (url: string, init: RequestInit = {}): Promise<Response> => {
    const method = init.method ?? 'GET';
    const body = (init.body ? JSON.parse(init.body as string) : {}) as Body;
    this.calls.push({ route: `${method} ${url}`, body });
    if (url === 'config.json') return json({ api_key: 'browser-key' });
    if (url.startsWith('/accounts/session/')) return json({ user_id: 'ann', token: 'ann' });
    if (url === '/accounts/me') return json({ identities: [{ provider: 'password', subject: 'ann@example.com' }] });
    if (url === '/store/products/check') return json((body.product_ids as string[]).map((id) => ({ product_id: id, price: 1000, currency: 'EUR', on_sale: true, available: this.available })));
    if (url === '/store/delivery-methods') return json([{ key: 'courier', names: { en: 'Courier', pl: 'Kurier' }, price: 1500, currency: 'EUR', estimated_days: 2 }]);
    if (url === '/store/payment-providers') return json([{ provider: 'stripe' }]);
    if (url === '/store/cart/quote') return json(this.quote(body as unknown as Parameters<Shop['quote']>[0]));
    if (url === '/store/checkout') return this.checkout(body as unknown as Parameters<Shop['checkout']>[0]);
    if (url === '/store/orders/list') return json({ items: this.orders.map((order) => this.view(order)), next_cursor: '' });
    const [, id, action] = /^\/(?:store|shipping)\/orders\/([^/]+)(?:\/(\w+))?$/.exec(url) ?? [];
    const order = this.orders.find((one) => one.id === id);
    if (!order) return refuse(404);
    if (!action) return json(this.view(order));
    if (action === 'cancel') {
      order.state = 'cancelled';
      return json(this.view(order));
    }
    if (action === 'address') return json({ order_id: id, status: 'awaiting', tracking: '' });
    if (action === 'pay') return this.payFails ? refuse(503) : json({ order_id: id, provider: 'stripe', redirect_url: `/store/pay/fake/${id}`, expires_at: '' });
    if (action === 'returns' && order.state === 'fulfilled') {
      if (method === 'GET') return json({ last_day: '2099-01-09', can_ask: this.returns.length === 0, held: [], returns: this.returns });
      if (this.word) return refuse(409, `${this.word}: line 1 of the order comes back only when it is damaged, wrong or not as described`);
      this.returns = [{ id: 'r1', order_id: id, state: 'requested', changes: [{ state: 'requested', at: '2026-12-22T10:00:00Z' }], ...(body.request as Body) }];
      return json(this.returns[0], 201);
    }
    return refuse(404);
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
  return modules;
}

let app: Awaited<ReturnType<typeof load>>;
let shop: Shop;

beforeEach(async () => {
  shop = new Shop();
  vi.stubGlobal('fetch', shop.fetch);
  app = await load();
  ready();
  await act(() => app.session.signIn('login', {}));
});

afterEach(() => {
  cleanup();
  app.session.close();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  localStorage.clear();
  sessionStorage.clear();
  left.mockReset();
});

const ready = () => app.setDraft({ email: 'ann@example.com', address: home, method: 'courier' });
const hold = (...lines: CartLine[]) => act(() => app.useCart.setState({ lines }));
function open(path = '/checkout/review') {
  const router = createMemoryRouter(app.routes, { initialEntries: [path] });
  render(<RouterProvider router={router} />);
  return router;
}
const main = () => within(screen.getByRole('main'));
const button = (name = 'Order with obligation to pay') => main().findByRole<HTMLButtonElement>('button', { name });
async function press(name?: string) {
  await waitFor(async () => expect((await button(name)).disabled).toBe(false));
  fireEvent.click(await button(name));
}
const says = (text: string | RegExp) => main().findByText(text, {}, { timeout: 3000 });
const gone = (times = 1) => waitFor(() => expect(left).toHaveBeenCalledTimes(times), { timeout: 3000 });
const part = (name: string | RegExp) => screen.getByRole('region', { name }).textContent;
/** An order as if it was made from this browser and is still to be paid. */
const sent = (lines: AskedLine[], more: Body = {}, state = 'pending') => shop.orders.push({ id: 'o1', key: 'k', lines, state, more });
const attempt = (lines: AskedLine[], extra: object = {}) => act(() => void app.writeAttempt({ key: 'k', userId: 'ann', lines, method: 'courier', at: Date.now(), orderId: 'o1', addressed: true, ...extra }));

describe('the checkout of a cart with extras', () => {
  it('names each line with its extras and their price, and orders them as they were shown', async () => {
    const complaints = vi.spyOn(console, 'error');
    hold(line('a', { quantity: 2, extras: [engraving('Ala')] }), line('a', { extras: [engraving('Ola'), wrap] }));
    const router = open('/checkout/delivery');
    await waitFor(() => expect(part('Order summary')).toContain('Extras€17.00'));
    expect(part('Order summary')).toMatch(/Knife a, Engraving: “Ala” × 2€20\.00Knife a, Engraving: “Ola”, Gift wrap × 1€10\.00Extras€17\.00/);
    await act(() => router.navigate('/checkout/review'));
    await says('€5.00 × 2 = €10.00');
    expect(part('Products')).toContain('comes back only when it is damaged, wrong or not as described');
    await waitFor(() => expect(part('Order summary')).toMatch(/Sum of products€30\.00Extras€17\.00Delivery€15\.00Total€62\.00/));
    await press();
    await gone();
    expect(shop.made('/store/checkout')).toEqual([
      expect.objectContaining({
        lines: [
          { product_id: 'a', quantity: 2, extras: [{ key: 'engraving', text: 'Ala' }] },
          { product_id: 'a', quantity: 1, extras: [{ key: 'engraving', text: 'Ola' }, { key: 'wrap' }] },
        ],
        shown_total: 6200,
      }),
    ]);
    expect(complaints.mock.calls.filter(([said]) => String(said).includes('same key'))).toEqual([]);
  });

  it('tells which of two lines of a product was lowered', async () => {
    shop.available = 2;
    hold(line('a', { quantity: 3 }), line('a', { extras: [wrap] }));
    open('/checkout/delivery');
    expect((await says(/Quantity lowered to 1/)).textContent).toMatch(/^Knife a: /);
  });

  it('goes on with the same order at a second press with the same text', async () => {
    hold(line('a', { extras: [engraving('Ala')] }));
    shop.payFails = true;
    open();
    await press();
    await says('The payment page did not open');
    shop.payFails = false;
    await press();
    await gone();
    expect(shop.orders).toHaveLength(1);
    expect(shop.made('/store/checkout')).toHaveLength(1);
  });

  it('makes another order of another text after a lost answer', async () => {
    hold(line('a', { extras: [engraving('Ala')] }));
    shop.lose = true;
    open();
    await press();
    await says('The shop gave no usable answer');
    hold(line('a', { extras: [engraving('Ola')] }));
    await says('An earlier order may still hold products');
    await press();
    await gone();
    expect(shop.orders.map((order) => order.lines[0]!.extras![0]!.text)).toEqual(['Ala', 'Ola']);
    expect(new Set(shop.made('/store/checkout').map((body) => body.idempotency_key)).size).toBe(2);
    expect(left).toHaveBeenCalledWith(expect.stringContaining('/o2'));
  });

  it('goes on after a lost answer with an extra switched off since, as the order has it', async () => {
    hold(line('a', { extras: [wrap] }));
    shop.lose = true;
    open();
    await press();
    await says('The shop gave no usable answer');
    shop.off = ['wrap'];
    cleanup();
    open();
    await waitFor(() => expect(part('Order summary')).toContain('Total€27.00'));
    await press();
    await gone();
    expect(shop.orders).toHaveLength(1);
  });

  it.each([
    ['en', 'The order was made without your extras', 'Order with obligation to pay', 'Cancel this order'],
    ['pl', 'Zamówienie powstało bez Twoich dodatków', 'Zamawiam z obowiązkiem zapłaty', 'Anuluj to zamówienie'],
  ] as const)('does not pay an order an older store made without a free extra (%s)', async (lang, words, order, cancel) => {
    app.useSettings.setState({ lang });
    shop.offers.wrap!.price = 0;
    shop.old = true;
    hold(line('a', { extras: [wrap] }));
    open();
    await press(order);
    await says(words);
    cleanup();
    open('/orders/o1');
    await says(words);
    expect(main().queryByRole('button', { name: /^(Pay again|Zapłać)/ })).toBeNull();
    cleanup();
    open();
    await press(order);
    await says(words);
    await press(cancel);
    await waitFor(() => expect(app.readAttempt()).toBeUndefined());
    expect(shop.orders.map(({ state }) => state)).toEqual(['cancelled']);
    expect(shop.calls.filter(({ route }) => /\/(pay|address)$/.test(route))).toEqual([]);
    expect(left).not.toHaveBeenCalled();
  });

  it('stops at an extra that cannot be had, and leads back to the cart', async () => {
    shop.off = ['wrap'];
    hold(line('a', { extras: [wrap] }), line('b'));
    open();
    const notice = await says('Knife a, Gift wrap: It is not offered any more.');
    expect(notice).toBeTruthy();
    expect((await button()).disabled).toBe(true);
    expect(main().getByRole('link', { name: 'Back to the cart' }).getAttribute('href')).toBe('/cart');
    await act(async () => void app.removeExtra(app.lineKey(line('a', { extras: [wrap] })), 'wrap'));
    await press();
    await gone();
  });

  it.each([
    ['en', 'extra_text_missing', 'Order with obligation to pay', /It needs a text now/],
    ['pl', 'extra_text_missing', 'Zamawiam z obowiązkiem zapłaty', /Wymaga teraz tekstu/],
    ['en', 'extra_not_offered', 'Order with obligation to pay', /One of the extras in your cart cannot be had\. It is not offered any more/],
    ['en', 'extra_newer_word', 'Order with obligation to pay', /It cannot be had now/],
  ] as const)('says why the checkout refused an extra (%s, %s)', async (lang, word, order, told) => {
    app.useSettings.setState({ lang });
    hold(line('a', { extras: [wrap] }));
    shop.word = word;
    open();
    await press(order);
    await says(told);
    expect(main().getByRole('link', { name: lang === 'en' ? 'Back to the cart' : 'Wróć do koszyka' })).toBeTruthy();
    expect(app.readAttempt()).toBeUndefined();
  });

  it('shows the gift card an order with extras already holds', async () => {
    const lines = [{ product_id: 'a', quantity: 3, extras: [{ key: 'engraving', text: 'Ala' }] }];
    hold(line('a', { quantity: 3, extras: [engraving('Ala')] }));
    // A set parted the line in the order.
    sent([{ ...lines[0]!, quantity: 1 }, { ...lines[0]!, quantity: 2 }], { card: { card_id: '1', number: 'GC-1', state: 'on', amount: 1000, left_to_pay: 5000 } });
    attempt(lines);
    open();
    await says('From the card GC-1: €10.00. Left to pay: €50.00.');
    expect(main().getByText('€5.00 × 3 = €15.00')).toBeTruthy();
    expect(part('Order summary')).toMatch(/Extras€15\.00.*Total€60\.00/);
  });
});

describe("the order's page and the list of orders", () => {
  it('names the extras with their texts and price, in both languages', async () => {
    sent([{ product_id: 'a', quantity: 2, extras: [{ key: 'engraving', text: 'Ala' }] }, { product_id: 'a', quantity: 1, extras: [{ key: 'wrap' }] }], {}, 'paid');
    const router = open('/orders/o1');
    await says('Engraving: “Ala”');
    expect(part('Products')).toMatch(/€5\.00 × 2 = €10\.00.*comes back only when it is damaged/);
    expect(part('Order summary')).toMatch(/Sum of products€30\.00Extras€12\.00.*Total€57\.00/);
    act(() => app.useSettings.setState({ lang: 'pl' }));
    expect(main().getByText('Grawer: „Ala”')).toBeTruthy();
    expect(part('Podsumowanie zamówienia')).toMatch(/Dodatki12,00\s€/);
    await act(() => router.navigate('/account/orders'));
    expect(await says(/^Dodatki: Grawer × 2, Pakowanie × 1 \(12,00\s€\)$/)).toBeTruthy();
  });

  it('warns of a change of the address begun for an order with extras', async () => {
    const lines = [{ product_id: 'a', quantity: 1, extras: [{ key: 'engraving', text: 'Ala' }] }];
    hold(line('a', { extras: [engraving('Ala')] }));
    sent(lines);
    attempt(lines);
    open('/orders/o1');
    expect((await main().findByRole('link', { name: 'Finish the change' })).getAttribute('href')).toBe('/checkout/review');
  });
});

describe('the return of an engraved piece', () => {
  const form = async () => {
    sent([{ product_id: 'a', quantity: 1, extras: [{ key: 'engraving', text: 'Ala' }] }, { product_id: 'a', quantity: 1 }], {}, 'fulfilled');
    open('/orders/o1');
  };
  const pick = (name: string | RegExp) => fireEvent.click(main().getByRole('checkbox', { name }));
  const because = (label: string, reason: string) => fireEvent.change(main().getByLabelText(label), { target: { value: reason } });
  const asked = () => shop.made('/shipping/orders/o1/returns');

  it('is asked for only as faulty, and a plain piece goes on its own', async () => {
    await form();
    await press('Return products');
    expect(main().getByText(/ask for one return now and for the next one once this one is finished/)).toBeTruthy();
    expect(main().getByText(/€15\.00 a piece with its extras/)).toBeTruthy();
    pick(/^Knife a, Engraving: “Ala”/);
    pick(/^Knife aBought/);
    because('Reason', 'changed_mind');
    expect(main().getByText(/^This comes back only as damaged, wrong or not as described: Knife a, Engraving: “Ala”\./)).toBeTruthy();
    await press('Send the request');
    expect(document.activeElement).toBe(main().getByLabelText('Reason'));
    expect(asked()).toEqual([]);
    pick(/^Knife a, Engraving: “Ala”/);
    await press('Send the request');
    await screen.findByRole('article');
    expect(asked()).toEqual([{ request: { lines: [{ index: 1, quantity: 1 }], reason: 'changed_mind' } }]);
  });

  it('goes with a reason that says it is faulty, and is named in Polish', async () => {
    app.useSettings.setState({ lang: 'pl' });
    await form();
    await press('Zwróć produkty');
    pick(/^Knife a, Grawer: „Ala”/);
    because('Powód', 'other');
    expect(main().getByText(/^Można to odesłać tylko jako uszkodzone/)).toBeTruthy();
    because('Powód', 'damaged');
    await press('Wyślij zgłoszenie');
    expect((await screen.findByRole('article')).textContent).toContain('Knife a, Grawer: „Ala” × 1');
    expect(asked()).toEqual([{ request: { lines: [{ index: 0, quantity: 1 }], reason: 'damaged' } }]);
  });

  it('tells the rule when the shop refuses by it', async () => {
    await form();
    await press('Return products');
    pick(/^Knife aBought/);
    because('Reason', 'changed_mind');
    shop.word = 'return_only_faulty';
    await press('Send the request');
    await says(/^Some of these pieces come back only as damaged, wrong or not as described/);
  });
});

import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { createMemoryRouter, RouterProvider } from 'react-router';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { CartLine } from '../src/live/cart';
import { card, facets, family, json, refuse } from './live-fixtures';

const left = vi.hoisted(() => vi.fn());
vi.mock('../src/live/checkout/leave', () => ({ leave: left }));

const line = (id: string, quantity = 1): CartLine => ({ productId: id, familyId: 'f', name: `Knife ${id}`, names: {}, axes: [], price: 1000, currency: 'EUR', source: 'fake', quantity });
const home = { recipient: 'Ann Smith', line1: 'Prosta 1', line2: '', postal_code: '00-001', city: 'Warsaw', country: 'PL', phone: '' };
const seat = { line1: 'Hutnicza 3', line2: '', postal_code: '40-241', city: 'Katowice', country: 'PL' };
const company = (id: string, name: string) => ({ id, name, tax_number: '5260250274', address: seat });
const ACME = company('c1', 'Acme');
const BOLT = company('c2', 'Bolt');

type Lines = { product_id: string; quantity: number }[];
interface Order {
  id: string;
  key: string;
  asked: string;
  lines: Lines;
  companyId?: string;
  state: string;
}
const word = (reason: string, status: number) => refuse(status, `${reason}: words: with colons`);
const netOf = (gross: number) => Math.round(gross / 1.23);

/** The store and `companies` as far as a company's purchase needs them. A piece is 10.00; a company pays 9.00, from ten 8.00. */
class Shop {
  user = 'ann';
  companies: Record<string, (typeof ACME)[]> = { ann: [ACME] };
  /** The status of every call about companies instead of an answer. */
  companiesDown?: number;
  /** What a call or a checkout for a company answers instead. */
  refuse?: () => Response;
  refuseCheckout?: () => Response;
  /** Products without a known VAT rate. */
  noVat = new Set<string>();
  /** The most one order of the buyer may come to, net. */
  limit?: { amount: number; currency: string };
  /** The quote names the obstacle and leaves the limit out. */
  untoldLimit = false;
  /** The checkout passes over the company, as an older version does. */
  older = false;
  loseCheckout = false;
  /** Who is signed in is answered when this settles. */
  checking?: Promise<void>;
  privateVat?: unknown;
  orders: Order[] = [];
  calls: { route: string; body: Record<string, unknown> }[] = [];

  made = (route: string) => this.calls.filter((call) => call.route === route).map((call) => call.body);
  piece = (quantity: number, companyId?: string) => (companyId === undefined ? 1000 : quantity >= 10 ? 800 : 900);
  sum = (lines: Lines, companyId?: string) => lines.reduce((sum, l) => sum + l.quantity * this.piece(l.quantity, companyId), 0);
  allowed = (companyId: unknown) => (this.companies[this.user] ?? []).find((one) => one.id === companyId);

  private view(o: Order) {
    const total = this.sum(o.lines, o.companyId) + 1500;
    return {
      id: o.id,
      state: o.state,
      currency: 'EUR',
      total,
      lines: o.lines.map((l, index) => {
        const price = this.piece(l.quantity, o.companyId);
        return { index, title: `Knife ${l.product_id}`, ...l, unit_price: price, ...(o.companyId && { net_price: netOf(price), net_total: netOf(price * l.quantity) }) };
      }),
      lines_total: total - 1500,
      vat: { net: netOf(total), vat: total - netOf(total), gross: total, rates: [] },
      delivery: { key: 'courier', names: { en: 'Courier' }, price: 1500, ...(o.companyId && { net_price: netOf(1500) }) },
      ...(o.companyId && { company: [ACME, BOLT].find(({ id }) => id === o.companyId) }),
      ...(o.state === 'pending' && { payable_until: new Date(Date.now() + 1_800_000).toISOString() }),
    };
  }

  private isOver = (total: number) => this.limit !== undefined && (this.limit.currency !== 'EUR' || netOf(total) > this.limit.amount);

  private quote({ company_id: companyId, lines, delivery_method: method }: { company_id: string; lines: Lines; delivery_method?: string }) {
    const products = this.sum(lines, companyId);
    const delivery = method === undefined ? undefined : 1500;
    const total = products + (delivery ?? 0);
    const over = this.isOver(total);
    const unknown = lines.flatMap((l, at) => (this.noVat.has(l.product_id) ? [at] : []));
    return json({
      currency: 'EUR',
      lines: lines.map((l) => {
        const price = this.piece(l.quantity, companyId);
        return { ...l, public_price: 1000, unit_price: price, total: price * l.quantity, ...(!this.noVat.has(l.product_id) && { net_price: netOf(price), net_total: netOf(price * l.quantity) }) };
      }),
      left_out: [],
      products_total: products,
      ...(delivery !== undefined && { delivery, delivery_net: netOf(delivery) }),
      total,
      ...(unknown.length ? { obstacle: { reason: 'company_vat_unknown', lines: unknown, delivery: false } } : { ...(over && { obstacle: { reason: 'company_over_limit', lines: [], delivery: false, ...(!this.untoldLimit && { limit: this.limit }) } }), vat: { net: netOf(total), vat: total - netOf(total), gross: total, rates: [] } }),
    });
  }

  private checkout(body: Record<string, unknown>) {
    const { lines, idempotency_key: key, shown_total: shown } = body as { lines: Lines; idempotency_key: string; shown_total: number };
    const companyId = this.older ? undefined : (body.company_id as string | undefined);
    const asked = JSON.stringify([lines, body.delivery_method, companyId]);
    let order = this.orders.find((o) => o.key === key);
    if (order && order.asked !== asked) return word('key_used', 409);
    if (!order) {
      if (body.company_id !== undefined && this.refuseCheckout) return this.refuseCheckout();
      if (companyId !== undefined && !this.allowed(companyId)) return word('company_not_allowed', 403);
      if (companyId !== undefined && this.isOver(this.sum(lines, companyId) + 1500)) return word(`company_over_limit: ${this.limit!.amount} ${this.limit!.currency}`, 409);
      if (!this.older && shown !== this.sum(lines, companyId) + 1500) return word('total_changed', 409);
      order = { id: `o${this.orders.length + 1}`, key, asked, lines, companyId, state: 'pending' };
      this.orders.push(order);
    }
    if (this.loseCheckout) {
      this.loseCheckout = false;
      throw new TypeError('network');
    }
    return json(this.view(order), 201);
  }

  fetch = async (url: string, init: RequestInit = {}): Promise<Response> => {
    const body = (init.body ? JSON.parse(init.body as string) : {}) as Record<string, unknown>;
    this.calls.push({ route: `${init.method ?? 'GET'} ${url}`, body });
    if (url === 'config.json') return json({ api_key: 'browser-key' });
    if (url === '/accounts/session/logout') {
      this.user = '';
      return new Response(null, { status: 204 });
    }
    if (url === '/accounts/session/refresh') await this.checking;
    if (url.startsWith('/accounts/session/')) return this.user ? json({ user_id: this.user, token: this.user }) : json({}, 401);
    if (url === '/accounts/me') return json({ identities: [{ provider: 'password', subject: this.user }] });
    if (url === '/companies/mine') return this.companiesDown ? refuse(this.companiesDown) : json({ items: this.companies[this.user] ?? [] });
    if (url.startsWith('/store/company/')) {
      if (this.refuse) return this.refuse();
      if (!this.allowed(body.company_id)) return word('company_not_allowed', 403);
      if (url.endsWith('/quote')) return this.quote(body as Parameters<Shop['quote']>[0]);
      return json((body.product_ids as string[]).map((product_id) => ({ product_id, currency: 'EUR', public_price: 1000, breaks: [[1, 900], [10, 800]].map(([least_quantity, price]) => ({ least_quantity, price, net_price: netOf(price!) })) })));
    }
    if (url === '/store/families/a') return json(family('a', [{ id: 'a', price: 1000, lowest: 2000 }]));
    if (url === '/store/families/list') return json({ items: [card('a', [{ id: 'a' }])], next_cursor: '', facets: facets() });
    if (url === '/store/products/check') return json((body.product_ids as string[]).map((id) => ({ product_id: id, price: 1000, currency: 'EUR', on_sale: true, available: 50 })));
    if (url === '/store/cart/quote') {
      const { lines, delivery_method: method } = body as { lines: Lines; delivery_method?: string };
      const products = this.sum(lines);
      return json({ currency: 'EUR', lines: lines.map((l) => ({ ...l, list_price: 1000, unit_price: 1000, list_total: l.quantity * 1000, total: l.quantity * 1000 })), left_out: [], list_total: products, taken_off: 0, products_total: products, ...(method && { delivery: 1500 }), total: products + (method ? 1500 : 0), vat: this.privateVat });
    }
    if (url === '/store/delivery-methods') return json([{ key: 'courier', names: { en: 'Courier' }, price: 1500, currency: 'EUR', estimated_days: 2 }]);
    if (url === '/store/payment-providers') return json([{ provider: 'stripe' }]);
    if (url === '/shipping/addresses') return json([]);
    if (url === '/store/checkout') return this.checkout(body);
    const [, id, action] = /^\/(?:store|shipping)\/orders\/([^/]+)(?:\/(\w+))?$/.exec(url) ?? [];
    const order = this.orders.find((o) => o.id === id);
    if (!order || action === 'returns' || action === 'shipment') return refuse(404);
    if (action === 'cancel') order.state = 'cancelled';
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
    ...(await import('../src/live/company')),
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
/** The visitor is signed in and has given what the checkout needs. */
async function signedIn() {
  app.session.start();
  await waitFor(() => expect(app.useBuying.getState().read).toBe('ready'));
  app.setDraft({ email: 'ann@example.com', address: home, method: 'courier' });
}
function open(path: string) {
  const router = createMemoryRouter(app.routes, { initialEntries: [path] });
  render(<RouterProvider router={router} />);
  return router;
}
async function reload(path: string) {
  cleanup();
  app.session.close();
  app = await load();
  app.session.start();
  return open(path);
}
/** The same, drawn before the server says who is signed in. */
async function reloadChecking(path: string) {
  let answer = () => {};
  shop.checking = new Promise<void>((done) => (answer = done));
  const router = await reload(path);
  await act(() => new Promise((done) => setTimeout(done, 20)));
  expect(app.session.state.getState().status).toBe('checking');
  await act(async () => answer());
  return router;
}
const main = () => within(screen.getByRole('main'));
const chooser = () => screen.findByLabelText<HTMLSelectElement>('You buy');
const choose = async (id: string) => void fireEvent.change(await chooser(), { target: { value: id } });
const click = (name: string) => act(async () => void fireEvent.click(await main().findByRole('button', { name })));
const summary = () => screen.getByRole('region', { name: 'Order summary' }).textContent;
const sums = (text: string) => waitFor(() => expect(summary()).toContain(text));
const orderButton = () => main().findByRole<HTMLButtonElement>('button', { name: 'Order with obligation to pay' });
async function press() {
  await waitFor(async () => expect((await orderButton()).disabled).toBe(false));
  fireEvent.click(await orderButton());
}
const gone = (times = 1) => waitFor(() => expect(left).toHaveBeenCalledTimes(times), { timeout: 3000 });
const checkouts = () => shop.made('POST /store/checkout');
/** The review page for Acme with its total. */
async function review() {
  await signedIn();
  app.chooseCompany('c1');
  const router = open('/checkout/review');
  await sums('Total to pay, gross€24.00');
  return router;
}
const stored = () => JSON.stringify([{ ...localStorage }, { ...sessionStorage }]);

describe('whom the customer buys for', () => {
  it('is no question to one without a company, whose cart stays as it was', async () => {
    shop.companies = {};
    await signedIn();
    open('/cart');
    await sums('Sum of products€10.00');
    expect(screen.queryByLabelText('You buy')).toBeNull();
    expect(shop.calls.some((call) => call.route.includes('/store/company/'))).toBe(false);
  });

  it.each([404, 403, 503])('is no question where the list of companies answers %i, and a private order goes on', async (status) => {
    shop.companiesDown = status;
    app.session.start();
    await waitFor(() => expect(app.useBuying.getState().read).toBe(status === 503 ? 'failed' : 'ready'));
    app.setDraft({ email: 'ann@example.com', address: home, method: 'courier' });
    open('/checkout/review');
    await press();
    await gone();
    expect(screen.queryByLabelText('You buy')).toBeNull();
    expect(checkouts()[0]).not.toHaveProperty('company_id');
  });

  it('is chosen among several, each with a cart of its own prices, and back', async () => {
    shop.companies.ann = [ACME, BOLT];
    hold([line('a', 10)], 'LATO10');
    await signedIn();
    open('/cart');
    expect([...(await chooser()).options].map((o) => o.text)).toEqual(['For me', 'Acme', 'Bolt']);
    await choose('c2');
    await sums('Sum of products, gross€80.00');
    expect(summary()).toContain('Sum of products, net€65.04');
    expect(shop.made('POST /store/company/quote')).toEqual([{ company_id: 'c2', lines: [{ product_id: 'a', quantity: 10 }] }]);
    main().getByText('You are buying for Bolt');
    main().getByText('€6.50 net (€8.00 gross) each');
    main().getByText(/promo codes do not count/);
    expect(main().queryByLabelText('Promo code')).toBeNull();
    await choose('');
    await main().findByText('€10.00 each');
    await main().findByLabelText('Promo code');
    expect(main().queryByText(/ net/)).toBeNull();
  });

  it('is kept over a reload as ids only, and forgotten at sign-out', async () => {
    await signedIn();
    app.chooseCompany('c1');
    await reload('/cart');
    await sums('Sum of products, gross€9.00');
    expect((await chooser()).value).toBe('c1');
    expect(stored()).not.toMatch(/Acme|5260250274|900/);
    await act(async () => void (await app.session.signOut()));
    await sums('Sum of products€10.00');
    expect(document.body.textContent).not.toMatch(/Acme|€9\.00/);
    expect(localStorage.getItem(app.COMPANY_KEY)).toBeNull();
    expect(app.useBuying.getState()).toMatchObject({ owner: '', companies: [] });
  });

  it.each([
    ['/cart', 'Sum of products, gross€9.00'],
    ['/checkout/delivery', 'Total to pay, gross€24.00'],
    ['/checkout/address', 'Total to pay, gross€24.00'],
    ['/checkout/review', 'Total to pay, gross€24.00'],
  ])('is remembered by %s drawn while the session is still being checked', async (path, text) => {
    await signedIn();
    app.chooseCompany('c1');
    await reloadChecking(path);
    await sums(text);
  });

  it.each([
    ['/cart', 'Sum of products€10.00', 'Sum of products, gross€9.00'],
    ['/checkout/review', 'Total€25.00', 'Total to pay, gross€24.00'],
  ])('changes to the company and back while %s is open', async (path, own, companys) => {
    await signedIn();
    open(path);
    await sums(own);
    await choose('c1');
    await sums(companys);
    await choose('');
    await sums(own);
  });

  it('is not taken over by the next account of the browser', async () => {
    localStorage.setItem(app.COMPANY_KEY, JSON.stringify({ userId: 'bob', companyId: 'c1' }));
    await signedIn();
    open('/cart');
    await sums('Sum of products€10.00');
    expect(localStorage.getItem(app.COMPANY_KEY)).toBeNull();
  });

  it('falls back to the customer and says so when the company is gone', async () => {
    await signedIn();
    app.chooseCompany('c1');
    shop.companies.ann = [];
    await reload('/cart');
    await screen.findByText('You buy for yourself again');
    await sums('Sum of products€10.00');
    expect(localStorage.getItem(app.COMPANY_KEY)).toBeNull();
  });

  it('stays chosen while the list does not answer, and the page says so', async () => {
    await signedIn();
    app.chooseCompany('c1');
    shop.companiesDown = 503;
    await reload('/cart');
    await screen.findByText('Your companies did not load');
    expect((await chooser()).value).toBe('c1');
    expect(summary()).not.toContain('€10.00');
  });

  it('is followed from another tab, which is said', async () => {
    await signedIn();
    open('/cart');
    await sums('Sum of products€10.00');
    act(() => void window.dispatchEvent(new StorageEvent('storage', { key: app.COMPANY_KEY, newValue: JSON.stringify({ userId: 'ann', companyId: 'c1' }) })));
    await screen.findByText('Another tab changed for whom you buy. Now: Acme.');
    await sums('Sum of products, gross€9.00');
  });
});

describe('the prices of a company', () => {
  it('are on the product page net first with the breaks, without the public reduction', async () => {
    await signedIn();
    app.chooseCompany('c1');
    open('/product/a');
    await main().findByText('€7.32 net');
    expect(main().getByRole('region', { name: 'Price by quantity' }).textContent).toContain('From 10 pcs€6.50 net (€8.00 gross)');
    expect(main().queryByText('−50%')).toBeNull();
    expect(main().queryByText('€20.00')).toBeNull();
    await choose('');
    await main().findByText('−50%');
    expect(main().queryByText('€7.32 net')).toBeNull();
  });

  it('are not on the listing, which says whose prices it shows', async () => {
    await signedIn();
    app.chooseCompany('c1');
    open('/products');
    await main().findByText(/These are the prices for everyone. The price for Acme/);
    await main().findByText('€10.00');
  });

  it.each([
    ['company_no_answer', () => word('company_no_answer', 503), 'The company could not be checked'],
    ['company_not_allowed', () => word('company_not_allowed', 403), 'You cannot buy for this company'],
    ['a server without the call', () => refuse(404), 'This shop does not sell to companies now'],
    ['a key without the call', () => refuse(403), 'This shop does not sell to companies now'],
    ['another failure', () => refuse(500), 'The prices of the company did not load'],
  ])('after %s are told as missing, never replaced by the public ones', async (_name, answer, title) => {
    shop.refuse = answer;
    await signedIn();
    app.chooseCompany('c1');
    const router = open('/product/a');
    await main().findByText(title);
    expect(main().queryByText('€10.00')).toBeNull();
    await act(() => router.navigate('/checkout/review'));
    await main().findByText(title);
    expect(document.body.textContent).not.toContain('€10.00');
    expect((await orderButton()).disabled).toBe(true);
    shop.refuse = undefined;
    await click('Try again');
    await sums('Total to pay, gross€24.00');
  });

  it('without a VAT rate name the product and stop the order', async () => {
    shop.noVat.add('b');
    hold([line('a'), line('b')]);
    await signedIn();
    app.chooseCompany('c1');
    const router = open('/cart');
    await main().findByText(/The VAT rate of these products is not known: Knife b\./);
    expect((await main().findByRole<HTMLButtonElement>('button', { name: 'Go to checkout' })).disabled).toBe(true);
    await act(() => router.navigate('/checkout/review'));
    await main().findByText(/The VAT rate of these products is not known: Knife b\./);
    expect((await orderButton()).disabled).toBe(true);
  });

  it('stop at the extras of a line, which are not asked about, until they are taken off', async () => {
    hold([{ ...line('a'), extras: [{ key: 'wrap', names: { en: 'Gift wrap' }, price: 200 }] }]);
    await signedIn();
    app.chooseCompany('c1');
    open('/cart');
    await main().findByText('Extras are not sold to companies.');
    expect(shop.made('POST /store/company/quote')[0]!.lines).toEqual([{ product_id: 'a', quantity: 1 }]);
    expect(main().getByRole<HTMLButtonElement>('button', { name: 'Go to checkout' }).disabled).toBe(true);
    await click('Remove from Knife a: Gift wrap');
    await main().findByRole('link', { name: 'Go to checkout' });
    expect(main().queryByText('Extras are not sold to companies.')).toBeNull();
  });
});

describe('the limit of a buyer', () => {
  const notOrdered = () => {
    main().getByRole('button', { name: 'Send for approval' });
    expect(main().queryByRole('button', { name: 'Order with obligation to pay' })).toBeNull();
  };

  it('is not spoken of by an order that comes to exactly it', async () => {
    shop.limit = { amount: netOf(2400), currency: 'EUR' };
    await review();
    expect(main().queryByText('This is over your limit')).toBeNull();
    await press();
    await gone();
  });

  it('is told in the cart with what it comes to, and lets the cart go on to a request', async () => {
    shop.limit = { amount: 700, currency: 'EUR' };
    await signedIn();
    app.chooseCompany('c1');
    open('/cart');
    await main().findByText(/^Your limit for one order is €7\.00 net, with delivery\. Without delivery this cart comes to €7\.32 net\. Order less, send the order for approval/);
    await main().findByRole('link', { name: 'Go to checkout' });
    act(() => app.useSettings.setState({ lang: 'pl' }));
    await main().findByText(/Twój limit na jedno zamówienie to 7,00\s€ netto, z dostawą\. Bez dostawy ten koszyk wynosi 7,32\s€ netto\./);
    act(() => app.useSettings.setState({ lang: 'en' }));
    shop.limit = undefined;
    await click('Check again');
    await main().findByRole('link', { name: 'Go to checkout' });
    expect(main().queryByText('This is over your limit')).toBeNull();
  });

  it('crossed by the delivery alone is told on the last step, which offers no payment', async () => {
    shop.limit = { amount: 1950, currency: 'EUR' };
    await signedIn();
    app.chooseCompany('c1');
    const router = open('/cart');
    await sums('Sum of products, gross€9.00');
    await main().findByRole('link', { name: 'Go to checkout' });
    await act(() => router.navigate('/checkout/review'));
    await main().findByText(/^Your limit for one order is €19\.50 net, with delivery\. This order comes to €19\.51 net\./);
    notOrdered();
  });

  it('in another currency than the cart says so', async () => {
    shop.limit = { amount: 100000, currency: 'PLN' };
    await signedIn();
    app.chooseCompany('c1');
    open('/cart');
    await main().findByText(/This order is in EUR, and an order in another currency counts as over the limit\. Send the order for approval/);
    await main().findByRole('link', { name: 'Go to checkout' });
  });

  it('lowered before the press refuses the order in the same words', async () => {
    await review();
    shop.limit = { amount: 1000, currency: 'EUR' };
    await press();
    await waitFor(() => expect(screen.getByRole('alert').textContent).toMatch(/Your limit for one order is €10\.00 net, with delivery\. This order comes to €19\.51 net\./));
    await main().findByText('This is over your limit');
    notOrdered();
    expect(shop.orders).toEqual([]);
    expect(app.readAttempt()).toBeUndefined();
    expect(left).not.toHaveBeenCalled();
  });

  it('refused though the order seen is not over it names no amount as over', async () => {
    await review();
    shop.refuseCheckout = () => word('company_over_limit: 1951 EUR', 409);
    await press();
    await waitFor(() => expect(screen.getByRole('alert').textContent).toMatch(/Your limit for one order is €19\.51 net, with delivery\. Order less, send the order for approval/));
    expect(screen.getByRole('alert').textContent).not.toContain('This order comes to');
  });

  it.each(['company_over_limit', 'company_over_limit: 12x EUR'])('refused as %s without a readable amount is told without it', async (reason) => {
    await review();
    shop.refuseCheckout = () => word(reason, 409);
    await press();
    await waitFor(() => expect(screen.getByRole('alert').textContent).toContain('The order is over your limit for one order for this company.'));
    expect(shop.orders).toEqual([]);
  });

  it('told by a quote without the limit is still told', async () => {
    shop.limit = { amount: 700, currency: 'EUR' };
    shop.untoldLimit = true;
    await signedIn();
    app.chooseCompany('c1');
    open('/cart');
    await main().findByText(/^The order is over your limit for one order for this company\./);
  });

  it('goes from loading over loaded to signed out, and leaves nothing behind', async () => {
    shop.limit = { amount: 1000, currency: 'EUR' };
    await signedIn();
    app.chooseCompany('c1');
    const router = await reloadChecking('/checkout/review');
    await main().findByText('This is over your limit');
    main().getByRole('region', { name: 'Send for approval' });
    await act(async () => void (await app.session.signOut()));
    await waitFor(() => expect(router.state.location.pathname).toBe('/checkout'));
    expect(document.body.textContent).not.toMatch(/Acme|over your limit|Send for approval/);
    expect(stored()).not.toMatch(/c1|Acme/);
  });
});

it('a private checkout says nothing of managers', async () => {
  await signedIn();
  open('/checkout/review');
  await sums('Total€25.00');
  expect(main().queryByText(/Managers and accountants/)).toBeNull();
});

describe('an order for a company', () => {
  it('sends the company and the total of its quote, and its page shows the company and the net amounts', async () => {
    await review();
    expect(summary()).toContain('Total net€19.51');
    expect(summary()).toContain('Including VAT: €4.49');
    await press();
    await gone();
    expect(checkouts()).toEqual([{ lines: [{ product_id: 'a', quantity: 1 }], idempotency_key: expect.any(String), delivery_method: 'courier', shown_total: 2400, company_id: 'c1' }]);
    expect(app.readAttempt()).toMatchObject({ orderId: 'o1', companyId: 'c1' });
    expect(app.readAttempt()).not.toHaveProperty('price');
    await reload('/orders/o1');
    const bought = within(await main().findByRole('region', { name: 'Bought for the company' }));
    bought.getByText('Acme');
    bought.getByText('Tax number (NIP): 5260250274');
    expect(summary()).toContain('Courier€12.20 net (€15.00 gross)');
    expect(summary()).toContain('Total to pay, gross€24.00');
  });

  it('is replaced when the choice changes, also after the way back in the browser', async () => {
    const router = await review();
    await press();
    await gone();
    await act(() => router.navigate('/cart'));
    await choose('');
    await sums('Sum of products€10.00');
    await act(() => router.navigate(-1));
    // The private order needs its address again, as after another delivery method.
    await waitFor(() => expect(router.state.location.pathname).toBe('/checkout/address'));
    act(() => app.setDraft({ email: 'ann@example.com', address: home }));
    await act(() => router.navigate('/checkout/review'));
    await sums('Total€25.00');
    await press();
    await gone(2);
    expect(shop.orders.map((o) => [o.companyId, o.state])).toEqual([['c1', 'cancelled'], [undefined, 'pending']]);
    expect(checkouts()[1]).toMatchObject({ shown_total: 2500 });
    expect(checkouts()[1]).not.toHaveProperty('company_id');
  });

  it('left unpaid is gone on with after the way back from the payment page, and "for me" replaces it', async () => {
    await review();
    await press();
    await gone();
    const router = await reloadChecking('/checkout/review');
    await sums('Total to pay, gross€24.00');
    main().getByText('Your order already holds the address and the email you gave.');
    await choose('');
    await waitFor(() => expect(router.state.location.pathname).toBe('/checkout/address'));
    act(() => app.setDraft({ email: 'ann@example.com', address: home }));
    await act(() => router.navigate('/checkout/review'));
    await sums('Total€25.00');
    await press();
    await gone(2);
    expect(shop.orders.map((o) => [o.companyId, o.state])).toEqual([['c1', 'cancelled'], [undefined, 'pending']]);
  });

  it.each([
    ['company_no_answer', 503],
    ['company_not_allowed', 403],
  ])('refused with %s keeps its key, and a repeat goes on with the order of an earlier press', async (reason, status) => {
    await review();
    shop.loseCheckout = true;
    await press();
    await main().findByText('The shop gave no usable answer');
    const [made] = shop.orders.splice(0);
    shop.refuseCheckout = () => word(reason, status);
    await press();
    await main().findByText(/this press made no order/);
    shop.orders.push(made!);
    await press();
    await gone();
    expect(shop.orders).toHaveLength(1);
    expect(new Set(checkouts().map((c) => c.idempotency_key)).size).toBe(1);
  });

  it.each([
    ['code_not_for_company', 409, /promo code does not count when you buy for a company/],
    ['company_vat_unknown', 409, /VAT rate of something in this order is not known/],
    ['shown_total_missing', 400, /did not get the total you saw/],
    ['key_used', 409, /already has an order from this attempt/],
    ['total_changed', 409, /Its price, stock or delivery has just changed/],
  ])('refused with %s says why and starts anew', async (reason, status, words) => {
    await review();
    shop.refuseCheckout = () => word(reason, status);
    await press();
    await waitFor(() => expect(screen.getByRole('alert').textContent).toMatch(words));
    expect(app.readAttempt()).toBeUndefined();
  });

  it('that an older shop made as a private one is told before any payment and can be cancelled', async () => {
    shop.older = true;
    await review();
    await press();
    await main().findByText('The order was made without your company');
    expect(left).not.toHaveBeenCalled();
    expect(shop.made('POST /store/orders/o1/pay')).toEqual([]);
    await press();
    await waitFor(() => expect(shop.made('GET /store/orders/o1')).not.toEqual([]));
    await main().findByText('The order was made without your company');
    expect(shop.orders).toHaveLength(1);
    await click('Cancel this order');
    await waitFor(() => expect(shop.orders[0]!.state).toBe('cancelled'));
    expect(left).not.toHaveBeenCalled();
  });

  it('that lost its company offers no payment on its own page either', async () => {
    shop.older = true;
    const router = await review();
    await press();
    await main().findByText('The order was made without your company');
    await act(() => router.navigate('/orders/o1'));
    await main().findByText('The order was made without your company');
    await main().findByRole('button', { name: 'Cancel the order' });
    expect(main().queryByRole('button', { name: 'Pay again' })).toBeNull();
  });
});

it.each([{ net: 813, vat: '187' }, { vat: -1 }, 'none'])('a private quote with the unreadable VAT %j keeps its price and shows no VAT', async (vat) => {
  shop.privateVat = vat;
  await signedIn();
  open('/checkout/review');
  await sums('Total€25.00');
  expect(summary()).not.toContain('Including VAT');
  expect((await orderButton()).disabled).toBe(false);
});

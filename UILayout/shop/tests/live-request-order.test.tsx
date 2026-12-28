import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { createMemoryRouter, RouterProvider } from 'react-router';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { CartLine } from '../src/live/cart';
import { approval, json, netOf, refuse } from './live-fixtures';

const left = vi.hoisted(() => vi.fn());
vi.mock('../src/live/checkout/leave', () => ({ leave: left }));

type Lines = { product_id: string; quantity: number }[];
type Body = Record<string, unknown> & { lines: Lines; delivery_method?: string | null; approval_id?: string };
interface Order {
  id: string;
  key: string;
  asked: string;
  lines: Lines;
  method: string;
  total: number;
  approvalId?: string;
  state: string;
}
const word = (reason: string, status = 409) => refuse(status, `${reason}: words: with colons`);
const home = { recipient: 'Ann Smith', line1: 'Prosta 1', line2: '', postal_code: '00-001', city: 'Warsaw', country: 'PL', phone: '' };
const DELIVERY: Record<string, number> = { courier: 1500, express: 2500 };

/** The store as far as ordering with an approval needs it; an approval is judged in the order of `company_approval_fit.rs`. */
class Shop {
  user = 'ann';
  companies = [{ id: 'c1', name: 'Acme' }];
  limit = 5000;
  price = 900;
  available = 50;
  requests: Record<string, unknown>[] = [approval('r1', { state: 'approved' })];
  orders: Order[] = [];
  /** The quote, the checkout: of a version that passes over the approval. */
  olderQuote = false;
  olderCheckout = false;
  loseCheckout = false;
  refuseAddress = false;
  /** Whether an order that waits is still in time. */
  payable = true;
  calls: { route: string; body: Body }[] = [];
  made = (route: string) => this.calls.filter((call) => call.route === route).map(({ body }) => body);

  total = (lines: Lines, method?: string | null) => lines.reduce((sum, l) => sum + l.quantity * this.price, 0) + (method ? DELIVERY[method]! : 0);
  private over = (total: number) => netOf(total) > this.limit;
  private standing = (id: unknown) => {
    const request = this.requests.find((one) => one.id === id && one.user_id === this.user);
    const order = this.orders.find((o) => o.approvalId === id && o.state !== 'cancelled');
    return request && { ...request, ...(order && { state: 'ordered', order_id: order.id }) };
  };

  private fit({ lines, delivery_method: method, approval_id: id }: Body): Record<string, unknown> {
    const request = this.standing(id) as ReturnType<typeof approval> & { order_id?: string };
    const no = (reason: string, more = {}) => ({ reason: `company_approval_${reason}`, ...more });
    if (!request) return no('unknown');
    if (request.state === 'ordered') return no('used', { order_id: request.order_id });
    if (request.state === 'expired') return no('expired');
    if (request.state !== 'approved') return no('not_approved');
    const differ = lines.flatMap((l, at) => (request.lines.some((one) => one.product_id === l.product_id && one.quantity === l.quantity) ? [] : [at]));
    const missing = request.lines.map((l) => l.product_id).filter((one) => !lines.some((l) => l.product_id === one));
    if (differ.length + missing.length > 0) return no('other_lines', { lines: differ, missing });
    if (request.delivery.key !== (method ?? undefined)) return no('other_delivery');
    return this.total(lines, method) > request.total ? no('higher_total') : {};
  }

  private quote(body: Body) {
    const { lines, delivery_method: method } = body;
    const total = this.total(lines, method);
    const fit = body.approval_id === undefined || this.olderQuote ? undefined : this.fit(body);
    return json({
      currency: 'EUR',
      lines: lines.map((l) => ({ ...l, public_price: 1000, unit_price: this.price, total: this.price * l.quantity, net_price: netOf(this.price), net_total: netOf(this.price * l.quantity) })),
      left_out: [],
      products_total: this.total(lines),
      ...(method && { delivery: DELIVERY[method], delivery_net: netOf(DELIVERY[method]!) }),
      total,
      ...(this.over(total) && !(fit && !fit.reason) && { obstacle: { reason: 'company_over_limit', lines: [], delivery: false, limit: { amount: this.limit, currency: 'EUR' } } }),
      vat: { net: netOf(total), vat: total - netOf(total), gross: total, rates: [] },
      ...(fit && { approval: fit }),
    });
  }

  private view = (o: Order) => ({
    id: o.id,
    state: o.state,
    currency: 'EUR',
    total: o.total,
    lines: o.lines.map((l, index) => ({ index, title: `Knife ${l.product_id}`, ...l, unit_price: this.price, net_price: netOf(this.price), net_total: netOf(this.price * l.quantity) })),
    lines_total: o.total - DELIVERY[o.method]!,
    vat: { net: netOf(o.total), vat: o.total - netOf(o.total), gross: o.total, rates: [] },
    delivery: { key: o.method, names: { en: o.method }, price: DELIVERY[o.method], net_price: netOf(DELIVERY[o.method]!) },
    company: { id: 'c1', name: 'Acme', tax_number: '', address: home },
    ...(o.approvalId && { approval_id: o.approvalId }),
    ...(o.state === 'pending' && this.payable && { payable_until: new Date(Date.now() + 1_800_000).toISOString() }),
  });

  private checkout(body: Body) {
    const { lines, delivery_method: method, idempotency_key: key, shown_total: shown } = body;
    const approvalId = this.olderCheckout ? undefined : body.approval_id;
    const asked = JSON.stringify([lines, method, body.company_id, approvalId]);
    let order = this.orders.find((o) => o.key === key);
    if (order && order.asked !== asked) return word('key_used');
    if (!order) {
      const total = this.total(lines, method);
      const reason = approvalId === undefined ? undefined : this.fit(body).reason;
      if (reason) return word(String(reason));
      if (approvalId === undefined && this.over(total)) return word(`company_over_limit: ${this.limit} EUR`);
      if (shown !== total) return word('total_changed');
      order = { id: `o${this.orders.length + 1}`, key: String(key), asked, lines, method: method!, total, approvalId, state: 'pending' };
      this.orders.push(order);
    }
    if (this.loseCheckout) {
      this.loseCheckout = false;
      throw new TypeError('network');
    }
    return json(this.view(order), 201);
  }

  fetch = async (url: string, init: RequestInit = {}): Promise<Response> => {
    const body = (init.body ? JSON.parse(init.body as string) : {}) as Body;
    this.calls.push({ route: `${init.method ?? 'GET'} ${url}`, body });
    if (url === 'config.json') return json({ api_key: 'browser-key' });
    if (url === '/accounts/session/logout') {
      this.user = '';
      return new Response(null, { status: 204 });
    }
    if (url.startsWith('/accounts/session/')) return this.user ? json({ user_id: this.user, token: this.user }) : json({}, 401);
    if (url === '/accounts/me') return json({ identities: [{ provider: 'password', subject: this.user }] });
    if (url === '/companies/mine') return json({ items: this.companies });
    if (url === '/companies/memberships') return json({ items: this.companies.map((company) => ({ company, role: 'buyer' })) });
    if (url === '/store/company/quote') return this.quote(body);
    if (url === '/store/checkout') return this.checkout(body);
    if (url === '/store/products/check') return json((body.product_ids as string[]).map((id) => ({ product_id: id, price: 1000, currency: 'EUR', on_sale: true, available: this.available })));
    if (url === '/store/delivery-methods') return json(Object.entries(DELIVERY).map(([key, price]) => ({ key, names: { en: key }, price, currency: 'EUR', estimated_days: 2 })));
    if (url === '/store/payment-providers') return json([{ provider: 'stripe' }]);
    if (url === '/shipping/addresses') return json([]);
    const [, id, action] = /^\/(?:store|shipping)\/orders\/([^/]+)(?:\/(\w+))?$/.exec(url) ?? [];
    const order = this.orders.find((o) => o.id === id);
    if (order && action !== 'returns' && action !== 'shipment') {
      if (action === 'address' && this.refuseAddress) return refuse(400);
      if (action === 'cancel') order.state = 'cancelled';
      return action === 'pay' ? json({ redirect_url: `/store/pay/fake/${id}` }) : json(this.view(order));
    }
    const [, asked] = /^\/store\/companies\/c1\/my-approvals(?:\/([^/]+))?$/.exec(url) ?? [];
    if (url === '/store/companies/c1/my-approvals') {
      const request = approval(`r${this.requests.length + 1}`, {}, body.lines);
      this.requests.push(request);
      return json(request, 201);
    }
    const request = this.standing(asked);
    return request ? json(request) : refuse(404, 'no such request');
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
  modules.session.start();
  await waitFor(() => expect(modules.useBuying.getState().read).toBe('ready'));
  return modules;
}

const loaded: { session: { close: () => void } }[] = [];
let app: Awaited<ReturnType<typeof load>>;
let shop: Shop;
/** The buyer's own cart, with a product that is in the request too, in fewer pieces. */
const own: CartLine[] = ['a', 'z'].map((id) => ({ productId: id, familyId: 'f', name: `Knife ${id}`, names: {}, axes: [], price: 1000, currency: 'EUR', source: 'fake', quantity: 3 }));

beforeEach(async () => {
  shop = new Shop();
  vi.stubGlobal('fetch', shop.fetch);
  localStorage.setItem('kovan-live-cart', JSON.stringify({ version: 1, lines: own, code: 'SPRING' }));
  app = await load();
});
afterEach(() => {
  cleanup();
  for (const modules of loaded.splice(0)) modules.session.close();
  vi.unstubAllGlobals();
  localStorage.clear();
  sessionStorage.clear();
  left.mockReset();
});

const base = (id = 'r1') => `/checkout/request/c1/${id}`;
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
const heading = (name: string) => main().findByRole('heading', { name }, { timeout: 3000 });
/** Found before `act`, which holds back what the page draws. */
const click = async (role: 'link' | 'button' | 'radio', name: string | RegExp) => {
  const found = await main().findByRole(role, { name }, { timeout: 3000 });
  await act(async () => void fireEvent.click(found));
};
const follow = (name: string) => click('link', name);
const press = async (name: string) => {
  await waitFor(() => expect(main().getByRole<HTMLButtonElement>('button', { name }).disabled).toBe(false), { timeout: 3000 });
  await act(async () => void fireEvent.click(main().getByRole('button', { name })));
};
const ORDER = 'Order with obligation to pay';
const gone = (times = 1) => waitFor(() => expect(left).toHaveBeenCalledTimes(times), { timeout: 3000 });
const ready = () => act(() => app.setDraft({ email: 'ann@example.com', address: home, method: 'courier' }));
async function review(id = 'r1') {
  ready();
  const router = open(`${base(id)}/review`);
  await heading('Check your order');
  return router;
}
const sent = () => shop.made('POST /store/checkout');
const ownCart = () => {
  expect(app.useCart.getState()).toEqual({ lines: own, code: 'SPRING' });
  expect(JSON.parse(localStorage.getItem('kovan-live-cart')!)).toEqual({ version: 1, lines: own, code: 'SPRING' });
};
const TEN = [{ product_id: 'a', quantity: 10 }];

describe('ordering an approved request', () => {
  it('goes from the request to the payment with its lines, delivery and approval, and leaves the cart alone', async () => {
    const router = open('/account/company/c1/requests/r1');
    await follow('Order and pay it');
    await main().findByText('You are ordering an approved request');
    // Nobody chose the company in the header: the request says for whom it is.
    main().getByText('You are buying for Acme');
    expect(main().getByRole<HTMLInputElement>('radio', { name: /^courier/ }).checked).toBe(true);
    await follow('Continue to the address');
    expect(router.state.location.pathname).toBe(`${base()}/address`);
    act(() => app.setDraft({ email: 'ann@example.com', address: home }));
    await act(async () => void (await router.navigate(`${base()}/review`)));
    await press(ORDER);
    await gone();
    expect(sent()).toEqual([{ lines: TEN, idempotency_key: expect.any(String), delivery_method: 'courier', shown_total: 10500, company_id: 'c1', approval_id: 'r1' }]);
    ownCart();
    shop.orders[0]!.state = 'paid';
    await reload('/orders/o1');
    await waitFor(() => expect(app.readAttempt()).toBeUndefined(), { timeout: 3000 });
    ownCart();
    cleanup();
    open('/account/company/c1/requests/r1');
    expect((await main().findByRole('link', { name: 'See the order' })).getAttribute('href')).toBe('/orders/o1');
    expect(main().queryByRole('link', { name: 'Order and pay it' })).toBeNull();
  });

  it('given up shows the cart as it was, and its checkout is without the request', async () => {
    const router = await review();
    await act(async () => void (await router.navigate('/cart')));
    await heading('Cart');
    main().getByText('Knife z');
    expect(main().getByRole('link', { name: 'Go to checkout' }).getAttribute('href')).toBe('/checkout');
    ownCart();
  });

  it('makes a new order instead of going on with that of another request for the same', async () => {
    shop.requests.push(approval('r2', { state: 'approved' }));
    await review();
    await press(ORDER);
    await gone();
    cleanup();
    await review('r2');
    await press(ORDER);
    await gone(2);
    expect(sent().map((body) => body.approval_id)).toEqual(['r1', 'r2']);
    expect(new Set(sent().map((body) => body.idempotency_key)).size).toBe(2);
    expect(shop.orders.map(({ state, approvalId }) => [state, approvalId])).toEqual([['cancelled', 'r1'], ['pending', 'r2']]);
  });

  it('reloaded after a lost answer goes on with the order it made, though the approval counts as used', async () => {
    await review();
    shop.loseCheckout = true;
    await press(ORDER);
    await main().findByText('The shop gave no usable answer');
    await reload(`${base()}/review`);
    await heading('Check your order');
    ownCart();
    await press(ORDER);
    await gone();
    expect(shop.orders).toHaveLength(1);
    expect(new Set(sent().map((body) => body.idempotency_key)).size).toBe(1);
  });

  it('whose order holds no address yet is led back to its own checkout from the page of the order', async () => {
    await review();
    shop.refuseAddress = true;
    await press(ORDER);
    await main().findByText('The shop did not take the address or the email');
    cleanup();
    open('/orders/o1');
    expect((await main().findByRole('link', { name: 'Give the address' }, { timeout: 3000 })).getAttribute('href')).toBe(`${base()}/address`);
  });

  it('tells an address as a change of its order only when it was begun in its own checkout', async () => {
    const router = await review();
    await press(ORDER);
    await gone();
    await act(async () => void (await router.navigate('/checkout/address')));
    await heading('Where should it go?');
    act(() => app.setDraft({ email: 'bea@example.com' }));
    await act(async () => void (await router.navigate('/orders/o1')));
    await main().findByRole('button', { name: 'Pay again' }, { timeout: 3000 });
    expect(main().queryByRole('link', { name: 'Finish the change' })).toBeNull();
    await act(async () => void (await router.navigate(`${base()}/address`)));
    await heading('Where should it go?');
    await act(async () => void (await router.navigate('/orders/o1')));
    expect((await main().findByRole('link', { name: 'Finish the change' }, { timeout: 3000 })).getAttribute('href')).toBe(`${base()}/address`);
  });

  it.each(['cancelled', 'expired'])('that is %s leads back to the request and to the cart', async (state) => {
    shop.orders = [{ id: 'o9', key: 'k', asked: '', lines: TEN, method: 'courier', total: 10500, approvalId: 'r1', state: state === 'expired' ? 'pending' : state }];
    shop.payable = state !== 'expired';
    open('/orders/o9');
    expect((await main().findByRole('link', { name: 'Back to the request' }, { timeout: 3000 })).getAttribute('href')).toBe('/account/company/c1/requests/r1');
    main().getByRole('link', { name: 'Back to the cart' });
  });

  it('reloaded with an order that waits for the payment pays that one', async () => {
    await review();
    await press(ORDER);
    await gone();
    await reload(`${base()}/review`);
    await press(ORDER);
    await gone(2);
    expect(sent()).toHaveLength(1);
    expect(shop.orders).toHaveLength(1);
  });
});

describe('a change', () => {
  it('of the lines drops the approval, says so and can be undone or sent as a new request', async () => {
    const router = await review();
    await follow('Change the products');
    await heading('Products of the request');
    await click('button', 'One more of Knife a');
    await main().findByText('The approval does not count for this order', undefined, { timeout: 3000 });
    main().getByText(/A manager approved other products or quantities/);
    await press('Order as approved');
    await main().findByText('You are ordering an approved request', undefined, { timeout: 3000 });
    await click('button', 'One more of Knife a');
    await main().findByText('The approval does not count for this order', undefined, { timeout: 3000 });
    await act(async () => void (await router.navigate(`${base()}/review`)));
    await heading('Send for approval');
    expect(main().queryByRole('button', { name: ORDER })).toBeNull();
    await press('Send for approval');
    await main().findByText('The request was sent');
    expect(router.state.location.pathname).toBe('/account/company/c1/requests/r2');
    expect(shop.made('POST /store/companies/c1/my-approvals')).toMatchObject([{ lines: [{ product_id: 'a', quantity: 11 }], shown_total: 11400 }]);
    ownCart();
  });

  it('within the limit is ordered without the approval, and paying it takes nothing out of the cart', async () => {
    shop.limit = 9000;
    const router = await review();
    await follow('Change the products');
    await click('button', 'One less of Knife a');
    await act(async () => void (await router.navigate(`${base()}/review`)));
    await main().findByText('The approval does not count for this order', undefined, { timeout: 3000 });
    await press(ORDER);
    await gone();
    expect(sent()[0]).toMatchObject({ lines: [{ product_id: 'a', quantity: 9 }], company_id: 'c1' });
    expect(sent()[0]).not.toHaveProperty('approval_id');
    shop.orders[0]!.state = 'paid';
    await reload('/orders/o1');
    await waitFor(() => expect(app.readAttempt()).toBeUndefined(), { timeout: 3000 });
    ownCart();
  });

  it('of the delivery drops it too', async () => {
    ready();
    open(`${base()}/delivery`);
    await click('radio', /^express/);
    await main().findByText(/A manager approved another delivery/, undefined, { timeout: 3000 });
    await press('Order as approved');
    await main().findByText('You are ordering an approved request', undefined, { timeout: 3000 });
    expect(main().getByRole<HTMLInputElement>('radio', { name: /^courier/ }).checked).toBe(true);
  });

  it('after the order was made and not paid replaces it, as for a cart', async () => {
    shop.limit = 9000;
    const router = await review();
    await press(ORDER);
    await gone();
    ready();
    await act(async () => void (await router.navigate(`${base()}/products`)));
    await click('button', 'One less of Knife a');
    await main().findByText(/A manager approved other products or quantities/, undefined, { timeout: 3000 });
    await act(async () => void (await router.navigate(`${base()}/review`)));
    await press(ORDER);
    await gone(2);
    expect(shop.orders.map(({ state, approvalId }) => [state, approvalId])).toEqual([['cancelled', 'r1'], ['pending', undefined]]);
  });

  it.each([
    ['lines', async () => click('button', 'One less of Knife a'), 'products', /A manager approved other products or quantities/],
    ['delivery', async () => click('radio', /^express/), 'delivery', /A manager approved another delivery/],
  ])('of the %s that was ordered and not paid is named again, and the approved order can still be made', async (_name, change, step, words) => {
    shop.limit = 9500;
    ready();
    const router = open(`${base()}/${step}`);
    await change();
    await main().findByText(words, undefined, { timeout: 3000 });
    await act(async () => void (await router.navigate(`${base()}/review`)));
    await press(ORDER);
    await gone();
    const again = await reload(`${base()}/delivery`);
    await main().findByText(words, undefined, { timeout: 3000 });
    await press('Order as approved');
    await main().findByText('You are ordering an approved request', undefined, { timeout: 3000 });
    ready();
    await act(async () => void (await again.navigate(`${base()}/review`)));
    await press(ORDER);
    await gone(2);
    expect(shop.orders.map(({ state, approvalId }) => [state, approvalId])).toEqual([['cancelled', undefined], ['pending', 'r1']]);
    expect(sent()[1]).toMatchObject({ lines: TEN, delivery_method: 'courier', approval_id: 'r1' });
  });

  it('is not made by the page: fewer in stock are told and not lowered', async () => {
    shop.available = 4;
    ready();
    const router = open(`${base()}/review`);
    await main().findByText(/Wait for more, or order fewer/, undefined, { timeout: 3000 });
    expect(router.state.location.pathname).toBe(`${base()}/products`);
    expect(main().getByRole('group', { name: 'Quantity of Knife a' }).textContent).toContain('10');
    expect(main().getByRole<HTMLButtonElement>('button', { name: 'Go to checkout' }).disabled).toBe(true);
    ownCart();
  });
});

describe('an approval that does not count', () => {
  it.each([
    ['a higher price', () => void (shop.price = 950), 'This costs more now than a manager approved.', true],
    ['run out', () => void (shop.requests = [approval('r1', { state: 'expired' })]), 'The time of the approval has passed.', true],
    ['withdrawn', () => void (shop.requests = [approval('r1', { state: 'withdrawn' })]), 'The request is not approved.', true],
    ['an older quote', () => void (shop.olderQuote = true), 'The shop did not take the approval into account.', false],
  ])('for %s is told with the way on', async (_name, change, words, asks) => {
    change();
    await review();
    await main().findByText((text) => text.includes(words), undefined, { timeout: 3000 });
    expect(main().queryByRole('button', { name: 'Send for approval' }) !== null).toBe(asks);
    expect(main().queryByRole('button', { name: ORDER })).toBeNull();
    expect(main().getByRole('link', { name: 'Back to the request' }).getAttribute('href')).toBe('/account/company/c1/requests/r1');
  });

  it('used by an order from elsewhere leads to that order and makes no other, also within the limit', async () => {
    shop.limit = 90000;
    shop.orders = [{ id: 'o9', key: 'k', asked: '', lines: TEN, method: 'courier', total: 10500, approvalId: 'r1', state: 'pending' }];
    await review();
    expect((await main().findByRole('link', { name: 'See the order' }, { timeout: 3000 })).getAttribute('href')).toBe('/orders/o9');
    expect(main().queryByRole('button', { name: ORDER })).toBeNull();
    expect(main().queryByRole('button', { name: 'Send for approval' })).toBeNull();
  });

  it.each([
    ['ran out', () => void (shop.requests = [approval('r1', { state: 'expired' })]), /The time of the approval has passed/],
    ['met an older checkout', () => void (shop.olderCheckout = true), /The shop did not take the approval into account/],
  ])('that %s right before the press is refused in words, and nothing is ordered', async (_name, change, words) => {
    await review();
    await main().findByRole('button', { name: ORDER });
    await waitFor(() => expect(main().getByRole<HTMLButtonElement>('button', { name: ORDER }).disabled).toBe(false), { timeout: 3000 });
    change();
    await press(ORDER);
    const told = (await main().findByText('Your order was not placed')).closest('[tabindex]')!;
    expect(told.textContent).toMatch(words);
    expect(shop.orders).toEqual([]);
    ownCart();
  });

  it('is told in Polish', async () => {
    shop.price = 950;
    app.useSettings.setState({ lang: 'pl' });
    ready();
    open(`${base()}/review`);
    await main().findByText('Akceptacja nie obejmuje tego zamówienia', undefined, { timeout: 3000 });
    main().getByText(/To kosztuje teraz więcej, niż zaakceptował kierownik/);
  });
});

describe('who is signed in', () => {
  it('goes to the sign-in with the sign-out, and the next customer sees nothing of the request', async () => {
    const router = await review();
    await act(async () => void (await app.session.signOut()));
    await waitFor(() => expect(router.state.location.pathname).toBe('/signin'));
    expect(document.body.textContent).not.toMatch(/Acme|Prosta/);
    expect(JSON.stringify({ ...sessionStorage })).not.toMatch(/Prosta|r1/);
    shop.user = 'bob';
    await act(async () => void (await app.session.signIn('login', {})));
    cleanup();
    open(base());
    await heading('There is no such request here');
    ownCart();
  });
});

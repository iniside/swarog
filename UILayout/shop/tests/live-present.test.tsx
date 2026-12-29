import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { createMemoryRouter, RouterProvider } from 'react-router';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { json, refuse } from './live-fixtures';

const left = vi.hoisted(() => vi.fn());
vi.mock('../src/live/checkout/leave', () => ({ leave: left }));

type Body = Record<string, unknown>;
interface Present {
  message: string;
  wished_day?: string;
  hide_prices: boolean;
}
interface Order {
  id: string;
  key: string;
  method: string;
  state: string;
  address?: Body;
  locker?: object;
  present?: Present;
  company?: object;
}

const home = { recipient: 'Bea Smith', line1: 'Prosta 1', line2: '', postal_code: '00-001', city: 'Warsaw', country: 'PL', phone: '600100200' };
const courier = { key: 'courier', names: { en: 'Courier', pl: 'Kurier' }, price: 1500, currency: 'EUR', estimated_days: 2 };
const box = { key: 'box', names: { en: 'Parcel locker', pl: 'Automat' }, price: 900, currency: 'EUR', estimated_days: 2, kind: 'locker' };
const LOCKER = { carrier: 'fake', code: 'WAW01', name: 'Test locker WAW01', line1: 'Marszałkowska 1', line2: '', postal_code: '00-001', city: 'Warszawa', country: 'PL' };
const inDays = (days: number) => new Intl.DateTimeFormat('sv-SE', { timeZone: 'Europe/Warsaw' }).format(Date.now() + days * 86_400_000);
const DAY = inDays(10);
const GIFT: Present = { message: 'Happy birthday, Bea!', wished_day: DAY, hide_prices: true };

/** The store and the shipping as far as an order that is a present needs them; the present is judged as `shipping` does. */
class Shop {
  user = 'ann';
  orders: Order[] = [];
  calls: { route: string; body: Body }[] = [];
  /** The shipping is older than presents. */
  old = false;
  /** The shipping does not answer what an order holds. */
  down = false;
  /** The word the next address is refused with. */
  word?: string;

  made = (route: string) => this.calls.filter((call) => call.route === route).map((call) => call.body);

  private view = ({ id, method, state, company }: Order) => ({
    id,
    state,
    total: method === 'box' ? 1900 : 2500,
    currency: 'EUR',
    lines: [{ product_id: 'a', title: 'Knife a', quantity: 1, unit_price: 1000 }],
    lines_total: 1000,
    delivery: { key: method, names: {}, price: method === 'box' ? 900 : 1500, ...(method === 'box' && { kind: 'locker' }) },
    ...(company && { company }),
    ...(state === 'paid' && { paid_at: '2026-12-24T10:00:00Z' }),
    ...(state === 'pending' && { payable_until: new Date(Date.now() + 1_800_000).toISOString() }),
  });

  private address(order: Order, body: Body) {
    if (this.word) return refuse(this.word === 'present_fixed' ? 409 : this.word === 'no_locker_answer' ? 503 : 400, `${this.word}: words`);
    const wanted = this.old ? undefined : (body.present as Present | undefined);
    const empty = wanted && !wanted.message && !wanted.wished_day && !wanted.hide_prices;
    const now = wanted ? (empty ? undefined : wanted) : order.present;
    if (order.address && order.state === 'paid' && JSON.stringify(now) !== JSON.stringify(order.present)) return refuse(409, 'present_fixed: words');
    Object.assign(order, { address: body.address, present: now, ...(body.locker_code !== undefined && { locker: { carrier: 'fake', code: 'WAW01', name: LOCKER.name } }) });
    return json({ order_id: order.id, status: 'awaiting', tracking: '', ...(now && { present: now }) });
  }

  fetch = async (url: string, init: RequestInit = {}): Promise<Response> => {
    const method = init.method ?? 'GET';
    const body = (init.body ? JSON.parse(init.body as string) : {}) as Body;
    this.calls.push({ route: `${method} ${url}`, body });
    if (url === 'config.json') return json({ api_key: 'browser-key' });
    if (url.startsWith('/accounts/session/')) return json({ user_id: this.user, token: this.user });
    if (url === '/accounts/me') return json({ identities: [{ provider: 'password', subject: this.user }] });
    if (url === '/accounts/customer-profile') return json({ contact_email: 'ann@example.com', contact_email_read_only: true });
    if (url === '/store/products/check') return json([{ product_id: 'a', price: 1000, currency: 'EUR', on_sale: true, available: 9 }]);
    if (url === '/store/delivery-methods') return json([courier, box]);
    if (url === '/store/payment-providers') return json([{ provider: 'stripe' }]);
    if (url === '/shipping/addresses') return json([]);
    if (url === '/shipping/lockers/search') return json([LOCKER]);
    if (url === '/store/checkout') {
      let order = this.orders.find((one) => one.key === body.idempotency_key);
      if (!order) {
        order = { id: `o${this.orders.length + 1}`, key: body.idempotency_key as string, method: body.delivery_method as string, state: 'pending', ...(body.company_id !== undefined && { company: { id: body.company_id, name: 'Acme', tax_number: '1', address: home } }) };
        this.orders.push(order);
      }
      return json(this.view(order), 201);
    }
    const [, id, action] = /^\/(?:store|shipping)\/orders\/([^/]+)(?:\/(\w+))?$/.exec(url) ?? [];
    const order = this.orders.find((one) => one.id === id);
    if (!order) return refuse(404);
    if (action === 'shipment' && this.down) return refuse(503);
    if (action === 'shipment') return order.address ? json({ order_id: id, status: 'awaiting', tracking: '', address: order.address, ...(order.locker && { locker: order.locker }), ...(order.present && { present: order.present }) }) : refuse(404);
    if (action === 'address') return this.address(order, body);
    if (action === 'cancel') order.state = 'cancelled';
    if (action === 'pay') return json({ redirect_url: `/store/pay/fake/${id}` });
    if (action === 'returns') return refuse(404);
    return json(this.view(order));
  };
}

async function load() {
  vi.resetModules();
  const modules = {
    ...(await import('../src/live/routes')),
    ...(await import('../src/live/account/session')),
    ...(await import('../src/live/cart')),
    ...(await import('../src/live/checkout/attempt')),
    ...(await import('../src/live/checkout/draft')),
    ...(await import('../src/live/checkout/placeOrder')),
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
  const lines = [{ productId: 'a', familyId: 'f', name: 'Knife a', names: {}, axes: [], price: 1000, currency: 'EUR', source: 'fake', quantity: 1 }];
  localStorage.setItem(app.CART_KEY, JSON.stringify({ version: 1, lines }));
  app.useCart.setState({ lines });
  await act(() => app.session.signIn('login', {}));
});

afterEach(() => {
  cleanup();
  app.session.close();
  vi.unstubAllGlobals();
  localStorage.clear();
  sessionStorage.clear();
  left.mockReset();
});

function open(path: string) {
  cleanup();
  const router = createMemoryRouter(app.routes, { initialEntries: [path] });
  render(<RouterProvider router={router} />);
  return router;
}
type Router = ReturnType<typeof open>;
const LONG = { timeout: 3000 };
const main = () => within(screen.getByRole('main'));
const at = (router: Router, path: string) => waitFor(() => expect(router.state.location.pathname).toBe(path), LONG);
const says = (text: string | RegExp) => main().findByText(text, undefined, LONG);
const click = async (role: 'button' | 'link' | 'radio' | 'checkbox', name: string | RegExp) => void fireEvent.click(await main().findByRole(role, { name }, LONG));
const type = async (name: string, value: string) => void fireEvent.change(await main().findByLabelText(name, undefined, LONG), { target: { value } });
const gone = (times = 1) => waitFor(() => expect(left).toHaveBeenCalledTimes(times), LONG);
const ADDRESS = 'PUT /shipping/orders/o1/address';
const IS_PRESENT = /This order is a present/;
const draft = (extra: object = {}) => app.setDraft({ method: 'courier', email: 'ann@example.com', typed: { ...home, label: '' }, address: home, ...extra });
const typed = { on: true, message: GIFT.message, day: DAY, hidePrices: true };

async function order(name: string | RegExp = 'Order with obligation to pay') {
  const button = () => main().findByRole<HTMLButtonElement>('button', { name }, LONG);
  await waitFor(async () => expect((await button()).disabled).toBe(false), LONG);
  fireEvent.click(await button());
}
/** An order already made and addressed, seen on its page. */
function placed(extra: Partial<Order> = {}) {
  shop.orders = [{ id: 'o1', key: 'k', method: 'courier', state: 'pending', address: home, ...extra }];
  return open('/orders/o1');
}

describe('a present in the checkout', () => {
  it.each([
    ['en', IS_PRESENT, 'Message for the recipient', 'Wished day of delivery', 'Review the order', /^Wished day: .*It is a wish, not a promise\.$/, 'No prices in the parcel.', 'Order with obligation to pay'],
    ['pl', /To zamówienie jest prezentem/, 'Wiadomość dla osoby obdarowanej', 'Życzony dzień dostawy', 'Przejdź do podsumowania', /^Życzony dzień: .*To życzenie, nie obietnica\.$/, 'Bez cen w paczce.', 'Zamawiam z obowiązkiem zapłaty'],
  ] as const)('is said with the address, shown on the review and sent with the order (%s)', async (lang, itIs, message, day, review, wish, noPrices, press) => {
    app.useSettings.setState({ lang });
    draft({ address: undefined });
    const router = open('/checkout/address');
    await click('checkbox', itIs);
    await type(message, ` ${GIFT.message}\n`);
    await type(day, DAY);
    await click('button', review);
    await at(router, '/checkout/review');
    for (const text of [GIFT.message, wish, noPrices]) expect(await says(text)).toBeTruthy();
    await order(press);
    await gone();
    expect(shop.made(ADDRESS)).toEqual([{ address: home, email: 'ann@example.com', language: lang, present: GIFT }]);
    expect(app.useDraft.getState().present).toBeUndefined();
    expect(sessionStorage.getItem(app.DRAFT_KEY)).not.toMatch(/birthday/);
  });

  it('sends nothing about one when nothing was said', async () => {
    draft();
    open('/checkout/review');
    await says('This order is not marked as a present.');
    await order();
    await gone();
    expect(shop.made(ADDRESS)[0]).not.toHaveProperty('present');
  });

  it('is not sent on empty, too long or with a day that is no wish', async () => {
    draft({ address: undefined });
    const router = open('/checkout/address');
    await click('checkbox', IS_PRESENT);
    await click('checkbox', 'No prices in the parcel');
    await click('button', 'Review the order');
    await says(/^Write a message, pick a day/);
    await type('Message for the recipient', 'ż'.repeat(301));
    await click('button', 'Review the order');
    await says('The message is too long. Shorten it.');
    // Seen as one emoji, it holds a zero-width joiner, which the server refuses.
    await type('Message for the recipient', 'For the \u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}');
    await click('button', 'Review the order');
    await says(/^The message has a character that cannot be seen/);
    await type('Message for the recipient', `${'ż'.repeat(296)}\n\t\u{1f467}ż`);
    for (const day of [inDays(0), inDays(61)]) {
      await type('Wished day of delivery', day);
      await click('button', 'Review the order');
      await says(/^Pick a day from tomorrow/);
    }
    expect(router.state.location.pathname).toBe('/checkout/address');
    await type('Wished day of delivery', inDays(60));
    await click('button', 'Review the order');
    await at(router, '/checkout/review');
  });

  it.each([
    ['present_message_refused', 'The shop did not take the message', 'To the address'],
    ['present_day_refused', 'The wished day cannot be taken', 'To the address'],
    ['present_fixed', 'The present can no longer be changed', 'To the order'],
  ])('refused with %s keeps what was said, opens no payment and goes on with the same order', async (word, title, way) => {
    draft({ present: typed });
    shop.word = word;
    open('/checkout/review');
    await order();
    await says(title);
    expect(main().getByRole('link', { name: way })).toBeTruthy();
    expect(left).not.toHaveBeenCalled();
    expect(app.useDraft.getState().present).toEqual(typed);
    shop.word = undefined;
    await order();
    await gone();
    expect(shop.orders).toHaveLength(1);
    expect(shop.orders[0]!.present).toEqual(GIFT);
  });

  it.each([
    ['en', 'The shop did not keep the present', 'Order with obligation to pay'],
    ['pl', 'Sklep nie zapisał prezentu', 'Zamawiam z obowiązkiem zapłaty'],
  ] as const)('that an older shipping does not keep is told before the payment, which the next press opens (%s)', async (lang, title, press) => {
    app.useSettings.setState({ lang });
    shop.old = true;
    draft({ present: typed });
    open('/checkout/review');
    await order(press);
    await says(title);
    expect(left).not.toHaveBeenCalled();
    await order(press);
    await gone();
    expect(shop.orders).toHaveLength(1);
    expect(shop.made(ADDRESS)).toHaveLength(1);
  });

  it('is not sent with an order for a company', async () => {
    draft({ present: typed });
    const outcome = await app.placeOrder({ lines: [{ product_id: 'a', quantity: 1 }], method: 'courier', total: 2500, currency: 'EUR', way: { provider: 'stripe' }, companyId: 'c1' });
    expect(outcome.kind).toBe('leave');
    expect(shop.made(ADDRESS)[0]).not.toHaveProperty('present');
  });

  it('of the order already made is shown again with the address step and sent on with another address', async () => {
    draft({ present: typed });
    open('/checkout/review');
    await order();
    await gone();
    const router = open('/checkout/address');
    expect((await main().findByLabelText<HTMLTextAreaElement>('Message for the recipient', undefined, LONG)).value).toBe(GIFT.message);
    for (const [name, value] of [['Recipient', 'Cid Smith'], ['Street and number', 'Krzywa 2'], ['Postal code', '00-002'], ['City', 'Warsaw'], ['Country code', 'PL']] as const) await type(name, value);
    await click('button', 'Review the order');
    await at(router, '/checkout/review');
    await order();
    await gone(2);
    expect(shop.orders).toHaveLength(1);
    expect(shop.made(ADDRESS)[1]).toMatchObject({ address: { recipient: 'Cid Smith' }, present: GIFT });
  });
});

describe('a present of the order already made that cannot be read', () => {
  it.each([
    ['en', /it keeps what it has, but a new order that replaces it is not a present\./],
    ['pl', /zachowa to, co ma, ale nowe zamówienie, które je zastąpi, nie będzie prezentem\./],
  ] as const)('is not promised to a new order (%s)', async (lang, unread) => {
    app.useSettings.setState({ lang });
    draft({ present: typed });
    await app.placeOrder({ lines: [{ product_id: 'a', quantity: 1 }], method: 'courier', total: 2500, currency: 'EUR', way: { provider: 'stripe' } });
    shop.down = true;
    draft();
    open('/checkout/address');
    await says(unread);
    // The price of the delivery changed: the first order is cancelled and the new one says nothing of a present.
    await app.placeOrder({ lines: [{ product_id: 'a', quantity: 1 }], method: 'courier', total: 2400, currency: 'EUR', way: { provider: 'stripe' } });
    expect(shop.orders.map(({ state, present }) => [state, present])).toEqual([['cancelled', GIFT], ['pending', undefined]]);
  });
});

describe('a locker refused in the checkout and chosen on the order page', () => {
  const contact = { recipient: 'Bea Smith', line1: '', line2: '', postal_code: '', city: '', country: '', phone: '600100200' };

  it.each([
    [false, GIFT.message],
    [true, 'The shop did not keep the present'],
  ])('sends the present along; an older shipping: %s', async (old, shown) => {
    draft({ method: 'box', toLocker: true, locker: LOCKER, address: contact, typed: undefined, present: typed });
    shop.word = 'no_locker_answer';
    open('/checkout/review');
    await order();
    await says('The parcel locker could not be checked now');
    shop.word = undefined;
    shop.old = old;
    open('/orders/o1');
    expect((await main().findByLabelText<HTMLTextAreaElement>('Message for the recipient', undefined, LONG)).value).toBe(GIFT.message);
    await type('Town, postal code or locker code', 'Warszawa');
    await click('button', 'Search');
    await click('radio', /WAW01/);
    await click('button', 'Save the parcel locker');
    await says('Code: WAW01');
    expect(await says(shown)).toBeTruthy();
    expect(shop.made(ADDRESS).at(-1)).toEqual({ address: contact, email: 'ann@example.com', language: 'en', locker_code: 'WAW01', present: GIFT });
    expect(await main().findByRole('button', { name: 'Pay again' })).toBeTruthy();
  });
});

describe('a present on the order page', () => {
  it('is changed alone, with the address the order has by then', async () => {
    placed({ present: GIFT });
    await says(GIFT.message);
    await click('button', 'Change the present');
    await type('Message for the recipient', 'With love');
    const moved = { ...home, line1: 'Krzywa 2' };
    shop.orders[0]!.address = moved;
    await waitFor(async () => expect((await main().findByLabelText<HTMLInputElement>('Email')).value).toBe('ann@example.com'));
    await click('button', 'Save the present');
    await main().findByRole('button', { name: 'Change the present' }, LONG);
    await says('With love');
    expect(shop.made(ADDRESS)).toEqual([{ address: moved, email: 'ann@example.com', language: 'en', present: { ...GIFT, message: 'With love' } }]);
  });

  it('of an order to a locker is sent with that locker', async () => {
    placed({ method: 'box', present: GIFT, locker: { carrier: 'fake', code: 'WAW01', name: LOCKER.name } });
    await click('button', 'Change the present');
    await type('Email', 'ann@example.com');
    await click('checkbox', IS_PRESENT);
    await click('button', 'Save the present');
    await says('This order is not marked as a present.');
    expect(shop.made(ADDRESS)).toEqual([{ address: { ...home, line1: '', postal_code: '', city: '', country: '' }, email: 'ann@example.com', language: 'en', locker_code: 'WAW01', present: { message: '', hide_prices: false } }]);
  });

  it.each([
    ['en', 'Make it a present', 'Message for the recipient', 'Email', 'Save the present', 'The shop did not keep the present'],
    ['pl', 'Oznacz jako prezent', 'Wiadomość dla osoby obdarowanej', 'E-mail', 'Zapisz prezent', 'Sklep nie zapisał prezentu'],
  ] as const)('is said to be lost when an older shipping does not keep it (%s)', async (lang, start, message, email, save, lost) => {
    app.useSettings.setState({ lang });
    shop.old = true;
    placed();
    await click('button', start);
    await type(message, 'With love');
    await type(email, 'ann@example.com');
    await click('button', save);
    await says(lost);
  });

  it.each([
    ['en', 'Make it a present', 'Not now', /what makes it a present, and did not send it/, 'Finish the change', 'Pay again'],
    ['pl', 'Oznacz jako prezent', 'Nie teraz', /prezentu w tym zamówieniu została rozpoczęta i nie wysłana/, 'Dokończ zmianę', 'Zapłać ponownie'],
  ] as const)('begun and not sent is told beside the payment, which still goes on (%s)', async (lang, start, close, unsent, finish, pay) => {
    app.useSettings.setState({ lang });
    placed();
    await main().findByRole('button', { name: pay }, LONG);
    expect(main().queryByText(unsent)).toBeNull();
    await click('button', start);
    await says(unsent);
    await click('button', finish);
    expect(document.activeElement?.contains(main().getByRole('textbox', { name: /e-?mail/i }))).toBe(true);
    await click('button', close);
    await waitFor(() => expect(main().queryByText(unsent)).toBeNull());
    await click('button', start);
    await click('button', pay);
    await gone();
    expect(shop.made(ADDRESS)).toEqual([]);
  });

  it('opened and not changed is nothing to finish', async () => {
    placed({ present: GIFT });
    await click('button', 'Change the present');
    await main().findByRole('button', { name: 'Save the present' }, LONG);
    expect(main().queryByRole('button', { name: 'Finish the change' })).toBeNull();
    await type('Message for the recipient', 'With love');
    expect(await main().findByRole('button', { name: 'Finish the change' }, LONG)).toBeTruthy();
    await type('Message for the recipient', GIFT.message);
    await waitFor(() => expect(main().queryByRole('button', { name: 'Finish the change' })).toBeNull());
  });

  it.each([
    ['no_locker_answer', /^The parcel locker of this order could not be checked now, so nothing was saved\./],
    ['no_locker_provider', /^This shop cannot send to parcel lockers now, so nothing was saved\./],
    ['unknown_locker', /can no longer be used, so nothing was saved\. Cancel this order and order again/],
    ['locker_fixed', 'The order stands differently than this page shows. Check it again.'],
  ])('refused with %s says what is wrong with the locker and keeps what was typed', async (word, told) => {
    placed({ method: 'box', present: GIFT, locker: { carrier: 'fake', code: 'WAW01', name: LOCKER.name } });
    await click('button', 'Change the present');
    await type('Email', 'ann@example.com');
    await type('Message for the recipient', 'With love');
    shop.word = word;
    await click('button', 'Save the present');
    await says(told);
    expect(main().queryByText(/may or may not/)).toBeNull();
    expect(main().queryByText(/Check the email/)).toBeNull();
    shop.word = undefined;
    await click('button', 'Save the present');
    await main().findByRole('button', { name: 'Change the present' }, LONG);
    expect(shop.orders[0]!.present?.message).toBe('With love');
  });

  it('of an order this browser made sends to another locker when the shop no longer knows this one', async () => {
    app.writeAttempt({ key: 'k', userId: 'ann', lines: [{ product_id: 'a', quantity: 1 }], method: 'box', at: 1, orderId: 'o1', addressed: true });
    placed({ method: 'box', present: GIFT, locker: { carrier: 'fake', code: 'WAW01', name: LOCKER.name } });
    await click('button', 'Change the present');
    await type('Email', 'ann@example.com');
    shop.word = 'unknown_locker';
    await click('button', 'Save the present');
    await says(/Choose another one, then save the present\./);
    expect(main().getByRole('link', { name: 'Change the delivery or the parcel locker' }).getAttribute('href')).toBe('/checkout/delivery');
  });

  it('refused as fixed is read again', async () => {
    placed({ present: GIFT });
    await click('button', 'Change the present');
    await type('Email', 'ann@example.com');
    await type('Message for the recipient', 'With love');
    shop.orders[0]!.state = 'paid';
    await click('button', 'Save the present');
    await says('The order stands differently than this page shows. Check it again.');
    await click('button', 'Check again');
    await says('The order is paid, so this can no longer be changed.');
    expect(main().getByText(GIFT.message)).toBeTruthy();
    expect(main().queryByRole('button', { name: 'Change the present' })).toBeNull();
  });

  it('is neither read nor offered for a company', async () => {
    placed({ company: { id: 'c1', name: 'Acme', tax_number: '1', address: home } });
    await main().findByRole('button', { name: 'Cancel the order' }, LONG);
    expect(shop.made('GET /shipping/orders/o1/shipment')).toEqual([]);
    expect(main().queryByRole('button', { name: 'Make it a present' })).toBeNull();
  });
});

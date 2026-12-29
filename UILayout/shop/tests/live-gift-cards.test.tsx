import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { createMemoryRouter, RouterProvider } from 'react-router';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { json, refuse } from './live-fixtures';

const left = vi.hoisted(() => vi.fn());
vi.mock('../src/live/checkout/leave', () => ({ leave: left }));

const home = { recipient: 'Ann Smith', line1: 'Prosta 1', line2: '', postal_code: '00-001', city: 'Warsaw', country: 'PL', phone: '' };
const gift = (id: string, balance: number, extra: object = {}) => ({ id, number: `GC-${id}`, currency: 'EUR', value: 5000, balance, held: 0, state: 'active', since: '2026-12-01T00:00:00Z', ...extra });
const TOTAL = 2500;

/** A store with one product and one order, and the gift cards of its customer. */
class Shop {
  guest = false;
  /** What the gift cards answer: the list, null when switched off, a status when away. */
  cards: ReturnType<typeof gift>[] | null | number = [gift('1', 1000)];
  codes: Record<string, ReturnType<typeof gift>> = {};
  /** Told beside the cards; an older server leaves it out. */
  money?: boolean;
  /** The pages of a card's history by their cursor. */
  history: Record<string, object> = {};
  /** The most the store holds on a card, below what the page counted. */
  holdsAtMost = Infinity;
  /** Answered to the next call with this ending instead of carrying it out; 0 loses the answer. The last does what the store did. */
  refusals: Record<string, [number, string, (() => void)?]> = {};
  /** The reads of the order get no answer. */
  away = false;
  order?: { state: string; card?: Record<string, unknown>; more?: object };
  calls: { route: string; body: Record<string, unknown> }[] = [];

  made = (route: string) => this.calls.filter((call) => call.route === `POST ${route}`).map((call) => call.body);

  hold(id: string) {
    const card = (this.cards as ReturnType<typeof gift>[]).find((one) => one.id === id)!;
    const amount = Math.min(card.balance, TOTAL, this.holdsAtMost);
    this.order!.card = { card_id: id, number: card.number, state: 'on', amount, left_to_pay: TOTAL - amount };
  }

  view() {
    const { state, card, more } = this.order!;
    return {
      id: 'o1',
      number: 'N-1',
      state,
      total: TOTAL,
      currency: 'EUR',
      lines: [{ index: 0, product_id: 'a', quantity: 1, title: 'Knife a', unit_price: 1000 }],
      lines_total: 1000,
      delivery: { key: 'courier', names: { en: 'Courier' }, price: 1500 },
      created_at: '2026-12-20T10:00:00Z',
      ...(state === 'pending' && { payable_until: new Date(Date.now() + 30 * 60_000).toISOString() }),
      ...(state === 'paid' && { paid_at: '2026-12-20T10:01:00Z' }),
      ...(card && { card }),
      ...more,
    };
  }

  fetch = async (url: string, init: RequestInit = {}): Promise<Response> => {
    const method = init.method ?? 'GET';
    const body = (init.body ? JSON.parse(init.body as string) : {}) as Record<string, unknown>;
    this.calls.push({ route: `${method} ${url}`, body });
    if (url === 'config.json') return json({ api_key: 'browser-key' });
    if (url.startsWith('/accounts/session/')) return json({ user_id: 'ann', token: 'ann' });
    if (url === '/accounts/me') return json({ identities: [{ provider: this.guest ? 'guest' : 'password', subject: 'ann@example.com' }] });
    if (url === '/store/products/check') return json([{ product_id: 'a', price: 1000, currency: 'EUR', on_sale: true, available: 5 }]);
    if (url === '/store/delivery-methods') return json([{ key: 'courier', names: { en: 'Courier' }, price: 1500, currency: 'EUR', estimated_days: 2 }]);
    if (url === '/store/payment-providers') return json([{ provider: 'stripe', methods: [{ method: 'card' }, { method: 'blik', currency: 'EUR', min_total: 2000 }] }]);
    if (url === '/giftcards/mine' && method === 'GET') return typeof this.cards === 'number' ? refuse(this.cards) : json({ cards: this.cards, ...(this.money !== undefined && { money_on_cards: this.money }) });
    if (url.startsWith('/giftcards/') && url.endsWith('/history')) return json(this.history[body.cursor as string] ?? { items: [], next_cursor: '' });
    if (url === '/giftcards/mine') {
      const card = this.codes[body.code as string];
      if (!card) return refuse(400, 'no_such_code: no card has this code');
      (this.cards as object[]).push(card);
      return json({ card, added: true });
    }
    const refusal = Object.keys(this.refusals).find((end) => url.endsWith(end));
    if (refusal && method !== 'GET') {
      const [status, words, done] = this.refusals[refusal]!;
      delete this.refusals[refusal];
      done?.();
      if (status === 0) throw new TypeError('network');
      return refuse(status, words);
    }
    if (url === '/store/checkout') {
      this.order ??= { state: 'pending' };
      return json(this.view(), 201);
    }
    if (!this.order) return refuse(404);
    switch (`${method} ${url}`) {
      case 'GET /store/orders/o1':
        if (this.away) throw new TypeError('network');
        return json(this.view());
      case 'PUT /shipping/orders/o1/address':
        return json({ order_id: 'o1', status: 'awaiting', tracking: '' });
      case 'POST /store/orders/o1/gift-card':
        this.hold(body.card_id as string);
        return json(this.view());
      case 'POST /store/orders/o1/gift-card/remove':
        delete this.order.card;
        return json(this.view());
      case 'POST /store/orders/o1/gift-card/pay':
        this.order.state = 'paid';
        return json(this.view());
      case 'POST /store/orders/o1/pay':
        return json({ order_id: 'o1', provider: 'stripe', method: body.method, redirect_url: '/store/pay/fake/o1', expires_at: '' });
      default:
        return refuse(404);
    }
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
  const lines = [{ productId: 'a', familyId: 'f', name: 'Knife a', names: {}, axes: [], price: 1000, currency: 'EUR', source: 'fake', quantity: 1 }];
  localStorage.setItem(app.CART_KEY, JSON.stringify({ version: 1, lines }));
  app.useCart.setState({ lines });
  app.setDraft({ email: 'ann@example.com', address: home, method: 'courier' });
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
  const router = createMemoryRouter(app.routes, { initialEntries: [path] });
  render(<RouterProvider router={router} />);
  return router;
}
const review = () => open('/checkout/review');
const order = (state = 'pending', card?: Record<string, unknown>, more?: object) => {
  shop.order = { state, card, more };
  return open('/orders/o1');
};
const main = () => within(screen.getByRole('main'));
const button = (name: string) => main().findByRole<HTMLButtonElement>('button', { name });
async function press(name: string) {
  await waitFor(async () => expect((await button(name)).disabled).toBe(false));
  fireEvent.click(await button(name));
}
const pick = async (name: RegExp) => fireEvent.click(await main().findByRole('radio', { name }));
const says = (text: string | RegExp) => main().findByText(text);
const on = (amount: number, extra: object = {}) => ({ card_id: '1', number: 'GC-1', state: 'on', amount, left_to_pay: TOTAL - amount, ...extra });

describe('the review page', () => {
  it('pays a part with the card and offers only the methods that take the rest', async () => {
    review();
    expect(await main().findByRole('radio', { name: /BLIK/ })).toBeTruthy();
    await pick(/GC-1/);
    expect(await says('From the card GC-1: €10.00. Left to pay: €15.00.')).toBeTruthy();
    expect(main().queryByRole('radio', { name: /BLIK/ })).toBeNull();
    await press('Order with obligation to pay');
    await waitFor(() => expect(left).toHaveBeenCalledTimes(1));
    const sent = shop.calls.map(({ route }) => route).filter((route) => /checkout$|address$|gift-card$|pay$/.test(route));
    expect(sent).toEqual(['POST /store/checkout', 'PUT /shipping/orders/o1/address', 'POST /store/orders/o1/gift-card', 'POST /store/orders/o1/pay']);
    expect(shop.made('/store/checkout')[0]!.shown_total).toBe(TOTAL);
    expect(shop.made('/store/orders/o1/gift-card')).toEqual([{ card_id: '1' }]);
    expect(app.readAttempt()?.opened).toBe(true);
  });

  it('asks for no other payment when the card pays for all of it', async () => {
    shop.cards = [gift('1', 5000)];
    const router = review();
    await pick(/GC-1/);
    expect(await says('The card GC-1 pays for all of it: €25.00.')).toBeTruthy();
    expect(main().queryByRole('region', { name: 'Payment' })).toBeNull();
    await press('Order and pay with the gift card');
    await waitFor(() => expect(router.state.location.pathname).toBe('/orders/o1'));
    expect(await says('Paid with the gift card GC-1')).toBeTruthy();
    expect(shop.made('/store/orders/o1/pay')).toHaveLength(0);
    expect(left).not.toHaveBeenCalled();
    await waitFor(() => expect(app.useCart.getState().lines).toHaveLength(0));
  });

  it('charges nothing when the store holds another amount than was shown', async () => {
    app.useSettings.setState({ lang: 'pl' });
    shop.holdsAtMost = 800;
    const router = review();
    await pick(/GC-1/);
    await press('Zamawiam z obowiązkiem zapłaty');
    await waitFor(() => expect(router.state.location.pathname).toBe('/orders/o1'));
    expect(await says(/^Karta opłaca inną kwotę, niż było widać wcześniej/)).toBeTruthy();
    expect(await says(/^Z karty GC-1: 8,00.€\. Do zapłaty zostaje: 17,00.€\.$/)).toBeTruthy();
    expect(shop.made('/store/orders/o1/pay')).toHaveLength(0);
  });

  it('adds a card by its code, and says why a code opens none', async () => {
    shop.cards = [gift('1', 0), gift('2', 900, { state: 'blocked' })];
    shop.codes = { GOOD: gift('3', 700) };
    review();
    const field = await main().findByLabelText<HTMLInputElement>('Code of a gift card');
    for (const name of [/GC-1.*Nothing is left/, /GC-2.*Blocked/]) expect(main().getByRole<HTMLInputElement>('radio', { name }).disabled).toBe(true);
    fireEvent.change(field, { target: { value: 'BAD' } });
    await press('Add the card');
    expect(await says('This code opens no card. Check it and type it again.')).toBeTruthy();
    fireEvent.change(field, { target: { value: 'GOOD' } });
    await press('Add the card');
    expect(await says('From the card GC-3: €7.00. Left to pay: €18.00.')).toBeTruthy();
    expect(field.value).toBe('');
  });

  it.each([404, 503, null])('orders without a word about gift cards while they answer %s', async (answer) => {
    shop.cards = answer;
    review();
    expect(await main().findByRole('radio', { name: /BLIK/ })).toBeTruthy();
    expect(main().queryByRole('region', { name: 'Gift card' })).toBeNull();
    await pick(/BLIK/);
    await press('Order with obligation to pay');
    await waitFor(() => expect(left).toHaveBeenCalledTimes(1));
  });

  it('tells a guest that a gift card needs an account', async () => {
    shop.guest = true;
    shop.cards = [];
    review();
    expect(await says('To pay with a gift card you need an account.')).toBeTruthy();
    expect(main().queryByLabelText('Code of a gift card')).toBeNull();
  });
});

describe("the order's page", () => {
  it('keeps the card after a refused payment and lets it be taken off', async () => {
    shop.refusals = { '/pay': [503, 'words'] };
    app.writeAttempt({ key: 'k', userId: 'ann', lines: [{ product_id: 'a', quantity: 1 }], method: 'courier', at: Date.now(), orderId: 'o1', addressed: true, provider: 'stripe', opened: true });
    order('pending', on(1000));
    expect(await says('From the card GC-1: €10.00. Left to pay: €15.00.')).toBeTruthy();
    await press('Pay again');
    expect(await says('The payment page did not open')).toBeTruthy();
    expect(main().queryByRole('radio', { name: /BLIK/ })).toBeNull();
    await press('Take the card off');
    expect(await main().findByRole('radio', { name: /BLIK/ })).toBeTruthy();
    expect(shop.made('/store/orders/o1/gift-card/remove')).toHaveLength(1);
    expect(app.readAttempt()?.opened, 'the store closed the open payment page').toBe(false);
    await pick(/GC-1/);
    await press('Use this card');
    expect(await says('From the card GC-1: €10.00. Left to pay: €15.00.')).toBeTruthy();
  });

  it.each([
    ['the store refuses the payment with', true],
    ['the order read before the payment says', false],
  ])('charges nothing when %s that the card is being changed', async (_, told) => {
    order('pending', on(1000));
    await button('Pay again');
    const adding = () => void (shop.order!.card = { card_id: '1', state: 'adding', left_to_pay: TOTAL });
    if (told) shop.refusals = { '/pay': [409, 'gift_card_changing: words', adding] };
    else adding();
    await press('Pay again');
    expect(await says(/^The card is just being put on or taken off/)).toBeTruthy();
    expect(shop.made('/store/orders/o1/pay')).toHaveLength(told ? 1 : 0);
    expect(await says(/^The gift card is being put on the order/)).toBeTruthy();
    expect(main().queryByRole('button', { name: 'Pay again' })).toBeNull();
    await press('Try again');
    expect(await button('Pay again')).toBeTruthy();
    expect(shop.made('/store/orders/o1/gift-card')).toEqual([{ card_id: '1' }]);
  });

  it.each([
    ['its take-off lost the answer', true],
    ['another tab took it off', false],
  ])('opens no payment for another amount than it shows after %s', async (_, here) => {
    order('pending', on(1000));
    expect(await says('From the card GC-1: €10.00. Left to pay: €15.00.')).toBeTruthy();
    shop.away = true;
    const off = () => void delete shop.order!.card;
    if (here) {
      shop.refusals = { '/gift-card/remove': [0, '', off] };
      await press('Take the card off');
      expect(await says(/^We do not know whether the card was changed/)).toBeTruthy();
    } else off();
    expect(main().getByText('From the card GC-1: €10.00. Left to pay: €15.00.')).toBeTruthy();
    shop.away = false;
    await press('Pay again');
    expect(await says(/^The card pays a different amount than was shown before/)).toBeTruthy();
    expect(await main().findByRole('radio', { name: /BLIK/ })).toBeTruthy();
    expect(shop.made('/store/orders/o1/pay')).toHaveLength(0);
    expect(left).not.toHaveBeenCalled();
  });

  it('shows what is left as the take-off answered it, and pays only once the order can be read', async () => {
    order('pending', on(1000));
    await button('Take the card off');
    shop.away = true;
    await press('Take the card off');
    await pick(/BLIK/);
    expect(main().queryByText(/Left to pay: €15.00/)).toBeNull();
    await press('Pay again');
    await waitFor(() => expect(shop.calls.filter(({ route }) => route === 'GET /store/payment-providers')).toHaveLength(2));
    expect(await says('The shop gave no usable answer')).toBeTruthy();
    expect(shop.made('/store/orders/o1/pay')).toHaveLength(0);
    shop.away = false;
    await press('Pay again');
    await waitFor(() => expect(left).toHaveBeenCalledTimes(1));
    expect(shop.made('/store/orders/o1/pay')).toHaveLength(1);
  });

  it.each([
    ['putting it on', 0, /^We do not know whether the card was changed/],
    ['putting it on', 503, /^We got no answer about the card/],
    ['taking it off', 0, /^We do not know whether the card was changed/],
    ['taking it off', 409, /^The card was not changed: the payment provider did not say/],
  ] as const)('says so and shows the order as it is when %s answers %s', async (what, status, words) => {
    const puts = what === 'putting it on';
    order('pending', puts ? undefined : on(1000));
    // A lost answer hides a change that was made, the store's own 503 one that is under way.
    // A take-off the provider gave no answer for leaves the card on.
    const done = () => {
      if (status === 409) return;
      if (status) shop.order!.card = { card_id: '1', number: 'GC-1', state: puts ? 'adding' : 'removing', left_to_pay: TOTAL };
      else if (puts) shop.hold('1');
      else delete shop.order!.card;
    };
    shop.refusals = { [puts ? '/gift-card' : '/gift-card/remove']: [status, status === 409 ? 'session_no_answer: words' : 'gift_card_no_answer: words', done] };
    if (puts) await pick(/GC-1/);
    await press(puts ? 'Use this card' : 'Take the card off');
    expect(await says(words)).toBeTruthy();
    if (status === 409) expect(await button('Pay again')).toBeTruthy();
    else if (status) await waitFor(() => expect(main().queryByRole('button', { name: 'Pay again' })).toBeNull());
    else if (puts) expect(await says('From the card GC-1: €10.00. Left to pay: €15.00.')).toBeTruthy();
    else expect(await main().findByRole('radio', { name: /BLIK/ })).toBeTruthy();
  });

  it('offers the rest another way when the card no longer pays for all of it', async () => {
    order('pending', on(TOTAL));
    shop.refusals = { '/gift-card/pay': [409, 'gift_card_not_enough: words', () => (shop.order!.card = on(1000))] };
    await press('Pay with the gift card');
    expect(await says(/^The card does not pay for all of it/)).toBeTruthy();
    expect(await button('Pay again')).toBeTruthy();
  });

  it.each([true, false])('shows what the order says when the answer of paying with the card is lost (paid: %s)', async (paid) => {
    order('pending', on(TOTAL));
    shop.refusals = { '/gift-card/pay': [0, '', () => paid && (shop.order!.state = 'paid')] };
    await press('Pay with the gift card');
    expect(await says(paid ? 'Paid with the gift card GC-1' : /^We do not know whether the card was changed/)).toBeTruthy();
    if (!paid) expect((await button('Pay with the gift card')).disabled).toBe(false);
  });

  it('shows and pays with the card of the order while the gift cards are away', async () => {
    shop.cards = 503;
    order('pending', on(TOTAL));
    await press('Pay with the gift card');
    expect(await says('Paid with the gift card GC-1')).toBeTruthy();
    expect(shop.made('/store/orders/o1/pay')).toHaveLength(0);
  });

  it.each([
    ['en', 'paid', { refunded_in_parts: 1700 }, 200, ['Refunded from this order: €17.00', 'To the gift card: €2.00', 'To the payment method: €15.00']],
    ['pl', 'refunded', {}, undefined, [/^Na kartę podarunkową: 10,00.€$/, /^Na metodę płatności: 15,00.€$/]],
  ] as const)('tells in %s where the money of a %s order went', async (lang, state, more, refunded, lines) => {
    app.useSettings.setState({ lang });
    order(state, on(1000, { refunded_in_parts: refunded }), { ...more, paid_provider: 'stripe', paid_at: '2026-12-20T10:01:00Z' });
    for (const line of lines) expect(await says(line)).toBeTruthy();
    expect(main().getByText(lang === 'en' ? 'Paid with the gift card GC-1 and Stripe' : 'Opłacono przez: karta podarunkowa GC-1 i Stripe')).toBeTruthy();
  });

  it('tells only the sum where an older store does not say what of it went to the card', async () => {
    order('paid', on(1000), { refunded_in_parts: 1700 });
    expect(await says('Refunded from this order: €17.00')).toBeTruthy();
    expect(main().queryByText(/^To the gift card/)).toBeNull();
  });
});

describe("the account's page", () => {
  const page = () => open('/account/gift-cards');
  const menu = () => screen.queryByRole('link', { name: 'Gift cards' });
  const move = (id: string, kind: string, amount: number, order_id?: string) => ({ id, at: '2026-12-20T10:00:00Z', kind, amount, ...(order_id && { order_id }) });

  it('shows the cards with what is left and held, and their history page by page', async () => {
    shop.cards = [gift('1', 1000, { held: 500 }), gift('2', 0), gift('3', 0, { state: 'closed' })];
    shop.history = {
      '': { items: [move('9', 'paid', -500, 'o1'), move('8', 'something_new', 100)], next_cursor: '8' },
      '8': { items: [move('1', 'loaded', 5000)], next_cursor: '' },
    };
    page();
    expect(await says('€10.00 left, the card was made with €50.00')).toBeTruthy();
    expect(main().getByText('€5.00 is held for orders that are not paid yet.')).toBeTruthy();
    expect(main().getByText('Spent')).toBeTruthy();
    expect(main().getByText('This card is closed for good.')).toBeTruthy();
    expect(menu()).toBeTruthy();
    fireEvent.click(main().getAllByRole('button', { name: 'Show history' })[0]!);
    expect(await says('For an order')).toBeTruthy();
    expect(main().getByText('Change of the balance')).toBeTruthy();
    expect(main().getByText('−€5.00')).toBeTruthy();
    expect(main().getByRole('link', { name: /See the order/ }).getAttribute('href')).toBe('/orders/o1');
    await press('Show more');
    expect(await says('The value of the card')).toBeTruthy();
    expect(shop.made('/giftcards/1/history').map(({ cursor }) => cursor)).toEqual(['', '8']);
  });

  it('adds a card by a code typed by hand and keeps the code nowhere', async () => {
    shop.cards = [];
    shop.codes = { 'GOOD-CODE': gift('3', 700) };
    const router = open('/account/gift-cards?code=GOOD-CODE');
    const field = await main().findByLabelText<HTMLInputElement>('Code of a gift card');
    expect(field.value).toBe('');
    expect(main().getByText('You have no gift cards yet.')).toBeTruthy();
    fireEvent.change(field, { target: { value: 'BAD-CODE' } });
    await press('Add the card');
    expect(await says('This code opens no card. Check it and type it again.')).toBeTruthy();
    fireEvent.change(field, { target: { value: 'GOOD-CODE' } });
    await press('Add the card');
    expect(await says('The card GC-3 is on your account.')).toBeTruthy();
    expect(main().getByText('€7.00 left, the card was made with €50.00')).toBeTruthy();
    expect(field.value).toBe('');
    expect(shop.made('/giftcards/mine')).toEqual([{ code: 'BAD-CODE' }, { code: 'GOOD-CODE' }]);
    expect(JSON.stringify([{ ...localStorage }, { ...sessionStorage }, router.state.location.state])).not.toContain('CODE');
    expect(shop.calls.filter(({ route }) => route.includes('-CODE'))).toHaveLength(0);
  });

  it.each([
    ['switched off', null, 'Gift cards cannot be used now'],
    ['away', 503, 'We could not read your gift cards'],
  ])('has no menu entry and never says there are no cards while they are %s', async (_, answer, words) => {
    shop.cards = answer;
    page();
    expect(await says(words)).toBeTruthy();
    expect(menu()).toBeNull();
    expect(main().queryByText('You have no gift cards yet.')).toBeNull();
    if (answer === null) return;
    shop.cards = [gift('1', 1000)];
    await press('Try again');
    expect(await says('€10.00 left, the card was made with €50.00')).toBeTruthy();
    expect(menu(), 'the entry comes with the first answer').toBeTruthy();
  });

  it('asks a guest for an account instead of a code', async () => {
    shop.guest = true;
    shop.cards = [];
    page();
    expect(await says('To add a gift card you need an account.')).toBeTruthy();
    expect(main().queryByLabelText('Code of a gift card')).toBeNull();
  });

  it.each([
    ['what is left and held on open cards', [gift('1', 1000, { held: 500 }), gift('2', 250, { state: 'blocked' }), gift('3', 0, { state: 'closed' })], undefined, /^You have €17\.50 on your gift cards\./],
    ['that there is money while they are switched off', null, true, /^There is money on your gift cards\./],
    ['that an older server does not tell while they are switched off', null, undefined, /^We could not check your gift cards\./],
    ['that they could not be checked', 503, undefined, /^We could not check your gift cards\./],
  ])('warns before the account is deleted: %s', async (_, cards, money, words) => {
    shop.cards = cards;
    shop.money = money;
    open('/account/delete');
    expect(await says(words)).toBeTruthy();
    expect((await button('Delete my account')).disabled).toBe(false);
  });

  it('does not let the deletion start before the cards are checked', async () => {
    let answer = () => {};
    const real = shop.fetch;
    const waits = new Promise<void>((done) => (answer = done));
    vi.stubGlobal('fetch', async (url: string, init?: RequestInit) => {
      if (url === '/giftcards/mine') await waits;
      return real(url, init);
    });
    open('/account/delete');
    expect(await says('Checking whether you have money on gift cards.')).toBeTruthy();
    expect((await button('Delete my account')).disabled).toBe(true);
    answer();
    expect(await says(/^You have €10\.00/)).toBeTruthy();
    expect((await button('Delete my account')).disabled).toBe(false);
  });

  it.each([
    [404, undefined],
    [null, false],
    [[], false],
  ])('adds nothing about gift cards to the deletion when they answer %j', async (cards, money) => {
    shop.cards = cards as Shop['cards'];
    shop.money = money;
    open('/account/delete');
    await waitFor(async () => expect((await button('Delete my account')).disabled).toBe(false));
    expect(shop.calls.some(({ route }) => route === 'GET /giftcards/mine')).toBe(true);
    expect(main().queryByText(/gift cards/)).toBeNull();
  });
});

import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { createMemoryRouter, RouterProvider } from 'react-router';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { Session } from '../src/live/account/session';
import { json } from './live-fixtures';

type Body = Record<string, unknown>;

const order = (more: Body = {}): Body => ({
  id: 'o1',
  number: 'N-o1',
  state: 'paid',
  currency: 'EUR',
  total: 5500,
  lines: [{ index: 0, product_id: 'a', title: 'Knife', quantity: 1, unit_price: 5500 }],
  attention: [],
  created_at: '2026-12-01T10:00:00Z',
  ...more,
});
const marked = (...reasons: string[]) => ({ attention: reasons.map((reason) => ({ reason, since: '2026-12-02T10:00:00Z' })) });
const short = (more: Body = {}) => order({ ...marked('out_of_stock'), open_stock_choices: ['wait', 'refund'], ...more });
const chose = (decision: string) => ({ stock_choice: { decision, chosen_at: '2026-12-02T11:00:00Z', revision: 1 }, open_stock_choices: decision === 'wait' ? ['refund'] : [] });
const refundAsked = { ...chose('refund'), refund_requested_at: '2026-12-02T11:00:00Z' };
const payment = (state: string, amount = 5000, currency = 'EUR') => ({ amount, currency, state });
const unpaid = (more: Body = {}) => order({ state: 'cancelled', ...marked('payment_mismatch'), mismatched_payments: [payment('held')], ...more });

function shop(first: Body, shipment?: string) {
  const server = {
    order: first,
    /** What a taken choice makes of the order. */
    next: undefined as Body | undefined,
    shipment,
    user: 'ann',
    /** The status the next choice is answered with; 0 is a lost answer. */
    fail: undefined as number | undefined,
    words: '',
    /** A failed choice was carried out all the same. */
    carried: false,
    hold: undefined as Promise<unknown> | undefined,
    calls: [] as { route: string; body: Body }[],
    made: (route: string) => server.calls.filter((call) => call.route === route),
  };
  vi.stubGlobal('fetch', async (url: string, request: RequestInit = {}) => {
    if (url === 'config.json') return json({ api_key: 'browser-key' });
    if (url.startsWith('/accounts/session/')) return json({ user_id: server.user, token: server.user });
    if (url === '/accounts/me') return json({ identities: [{ provider: 'password', subject: 'ann' }] });
    if (url === '/store/payment-providers') return json([{ provider: 'stripe' }]);
    server.calls.push({ route: `${request.method ?? 'GET'} ${url}`, body: request.body ? (JSON.parse(request.body as string) as Body) : {} });
    if (url === '/store/orders/o1') return (request.headers as Record<string, string>).Authorization === 'Bearer ann' ? json(server.order) : json({}, 404);
    if (url === '/shipping/orders/o1/shipment' && server.shipment) return json({ order_id: 'o1', status: server.shipment, tracking: '', address: {} });
    if (url === '/shipping/orders/o1/problem-choice') {
      await server.hold;
      const { fail } = server;
      server.fail = undefined;
      if ((fail === undefined || server.carried) && server.next) server.order = server.next;
      if (fail === 0) throw new TypeError('network');
      return fail === undefined ? new Response(null, { status: 204 }) : json({ err: server.words }, fail);
    }
    return json({}, 404);
  });
  return server;
}
type Server = ReturnType<typeof shop>;

const tabs: Session[] = [];
async function open(lang: 'en' | 'pl' = 'en') {
  vi.resetModules();
  const { routes } = await import('../src/live/routes');
  const { session } = await import('../src/live/account/session');
  const { useSettings } = await import('../src/state/settings');
  useSettings.setState({ lang });
  tabs.push(session);
  render(<RouterProvider router={createMemoryRouter(routes, { initialEntries: ['/orders/o1'] })} />);
  await screen.findByRole('heading', { level: 1, name: /N-o1/ });
  await settle();
  return session;
}
const settle = () => act(() => new Promise((resolve) => setTimeout(resolve, 30)));
const main = () => within(screen.getByRole('main'));
const page = () => screen.getByRole('main').textContent!;
const press = (name: string) => fireEvent.click(screen.getByRole('button', { name }));
const has = (name: string) => screen.queryByRole('button', { name }) !== null;
const choices = (server: Server) => server.made('POST /shipping/orders/o1/problem-choice').map((call) => call.body.choice);

const WAIT = 'I will wait';
const REFUND = 'Take the money back';
const RETURN = 'Ask for this payment back';
const DELAYED = 'This order may be delayed';

beforeEach(() => localStorage.clear());
afterEach(() => {
  cleanup();
  for (const t of tabs.splice(0)) t.close();
  vi.unstubAllGlobals();
});

describe('an order short of stock', () => {
  it('takes the wait, and then still offers the money back', async () => {
    const server = shop(short(), 'awaiting');
    server.next = short(chose('wait'));
    await open();
    expect(main().getByRole('heading', { name: DELAYED })).toBeTruthy();
    expect(page()).not.toMatch(/contact you|Knife.*short/);
    press(WAIT);
    expect(await main().findByRole('heading', { name: 'You chose to wait' })).toBeTruthy();
    expect(choices(server)).toEqual(['wait']);
    expect(has(WAIT)).toBe(false);
    expect(has(REFUND)).toBe(true);
  });

  it('asks before the money back, naming the whole amount paid, and sends nothing until confirmed', async () => {
    const server = shop(short(), 'awaiting');
    server.next = short(refundAsked);
    await open();
    press(REFUND);
    const question = within(screen.getByRole('dialog'));
    expect(question.getByText(/whole order: €55\.00/)).toBeTruthy();
    expect(question.getByText(/This is final/)).toBeTruthy();
    fireEvent.click(question.getByRole('button', { name: 'Not now' }));
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
    expect(choices(server)).toEqual([]);

    press(REFUND);
    fireEvent.click(within(screen.getByRole('dialog')).getByRole('button', { name: 'Take back €55.00' }));
    expect(await main().findByRole('heading', { name: 'You asked for the money back' })).toBeTruthy();
    expect(choices(server)).toEqual(['refund']);
    expect(has(WAIT) || has(REFUND)).toBe(false);
    expect(main().queryByRole('heading', { name: DELAYED })).toBeNull();
  });

  it.each([
    ['absent', undefined],
    ['empty', []],
    ['of an unknown kind', ['swap']],
  ])('offers no button when the open choices are %s', async (_, open_stock_choices) => {
    shop(short({ open_stock_choices }), 'awaiting');
    await open();
    expect(main().getByRole('heading', { name: DELAYED })).toBeTruthy();
    expect(has(WAIT) || has(REFUND)).toBe(false);
  });

  it.each(['shipped', 'delivered'])('says nothing of a delay once the parcel is %s', async (status) => {
    shop(short(), status);
    await open();
    expect(page()).not.toContain('may be delayed');
    expect(has(WAIT) || has(REFUND)).toBe(false);
  });

  it.each(['cancelled', undefined])('keeps the choice when the shipment is %s', async (status) => {
    shop(short(), status);
    await open();
    expect(has(WAIT) && has(REFUND)).toBe(true);
  });

  it.each([
    ['refunded', { state: 'refunded', ...chose('refund') }],
    ['refunding by the shop', { refund_requested_at: '2026-12-02T11:00:00Z', open_stock_choices: [] }],
    ['charged back', { state: 'chargeback' }],
    ['fulfilled', { state: 'fulfilled' }],
  ])('says nothing of a delay when %s', async (_, more) => {
    shop(short(more), 'awaiting');
    await open();
    expect(page()).not.toContain('may be delayed');
    expect(has(WAIT) || has(REFUND)).toBe(false);
  });

  it('is told in Polish too', async () => {
    shop(short(), 'awaiting');
    await open('pl');
    expect(main().getByRole('heading', { name: 'To zamówienie może się opóźnić' })).toBeTruthy();
    expect(has('Poczekam') && has('Chcę zwrotu pieniędzy')).toBe(true);
  });
});

describe('a choice that is not taken', () => {
  it('after a 409 reads the order and the shipment again, and says what changed', async () => {
    const server = shop(short(), 'awaiting');
    await open();
    server.fail = 409;
    server.words = 'already_sent: the parcel is on its way';
    server.shipment = 'shipped';
    const before = [server.made('GET /store/orders/o1').length, server.made('GET /shipping/orders/o1/shipment').length];
    press(WAIT);
    expect(await main().findByText(/The parcel has already been sent/)).toBeTruthy();
    await waitFor(() => expect(main().queryByRole('heading', { name: DELAYED })).toBeNull());
    expect(server.made('GET /store/orders/o1').length).toBeGreaterThan(before[0]!);
    expect(server.made('GET /shipping/orders/o1/shipment').length).toBeGreaterThan(before[1]!);
    expect(page()).toContain('The order has changed');
  });

  it.each(['new_word: something', 'constructor: x', ''])('after a 409 of %j says that a refund may be recorded', async (words) => {
    const server = shop(short(), 'awaiting');
    await open();
    server.fail = 409;
    server.words = words;
    press(WAIT);
    expect(await main().findByText(/A refund may already be recorded/)).toBeTruthy();
    expect(page()).not.toMatch(/refused/i);
  });

  it.each([503, 500, 404, 403, 0])('after %s says to try later, and the same choice can be sent again', async (status) => {
    const server = shop(short(), 'awaiting');
    await open();
    server.fail = status;
    press(WAIT);
    expect(await main().findByText('Try again later')).toBeTruthy();
    await settle();
    server.next = short(chose('wait'));
    press(WAIT);
    expect(await main().findByRole('heading', { name: 'You chose to wait' })).toBeTruthy();
    expect(choices(server)).toEqual(['wait', 'wait']);
    expect(page()).not.toContain('Try again later');
  });

  it('does not say to try later once the order shows that the choice was taken', async () => {
    const server = shop(short(), 'awaiting');
    await open();
    Object.assign(server, { fail: 0, carried: true, next: short(chose('wait')) });
    press(WAIT);
    expect(await main().findByRole('heading', { name: 'You chose to wait' })).toBeTruthy();
    expect(page()).not.toContain('Try again later');
  });
});

describe('one press at a time', () => {
  it('sends one choice of two presses', async () => {
    const server = shop(short(), 'awaiting');
    await open();
    let answer!: () => void;
    server.hold = new Promise<void>((resolve) => (answer = resolve));
    const [wait, refund] = [WAIT, REFUND].map((name) => screen.getByRole<HTMLButtonElement>('button', { name }));
    act(() => {
      wait!.click();
      wait!.click();
    });
    await settle();
    expect(refund!.disabled).toBe(true);
    expect(choices(server)).toEqual(['wait']);
    await act(async () => answer());
  });

  it('changes nothing when the answer comes after another user signed in', async () => {
    const server = shop(short(), 'awaiting');
    const session = await open();
    let answer!: () => void;
    server.hold = new Promise<void>((resolve) => (answer = resolve));
    server.fail = 503;
    press(WAIT);
    await settle();
    server.user = 'bob';
    await act(() => session.signIn('login', {}));
    await screen.findByText('There is no such order here');
    const reads = server.made('GET /store/orders/o1').length;
    await act(async () => answer());
    await settle();
    expect(server.made('GET /store/orders/o1')).toHaveLength(reads);
    expect(page()).not.toContain('Try again later');
  });
});

describe('a payment that does not match', () => {
  it('is asked back, and stays shown as asked for without a date', async () => {
    const server = shop(unpaid());
    server.next = unpaid({ mismatched_payments: [payment('asked')] });
    await open();
    expect(page()).toContain('Held by the shop€50.00');
    press(RETURN);
    await waitFor(() => expect(page()).toContain('Return asked for€50.00'));
    expect(choices(server)).toEqual(['return_mismatched']);
    expect(has(RETURN)).toBe(false);
    expect(page()).not.toMatch(/days|contact you/i);
  });

  it('is shown each with its own amount, currency and state', async () => {
    shop(unpaid({ mismatched_payments: [payment('returned', 100), payment('held', 200, 'PLN'), payment('held', 300), payment('odd', 400)] }));
    await open();
    expect(page()).toMatch(/Returned to you€1\.00Held by the shopPLN\s2\.00Held by the shop€3\.00Received€4\.00/);
    expect(has('Ask for these payments back')).toBe(true);
  });

  it('can be asked back while the order can still be paid', async () => {
    shop(unpaid({ state: 'pending', payable_until: new Date(Date.now() + 60_000).toISOString() }));
    await open();
    expect(has(RETURN)).toBe(true);
    expect(page()).toContain('The order can still be paid after that.');
  });

  it.each(['paid', 'fulfilled', 'refunded'])('has no button on a %s order', async (state) => {
    shop(unpaid({ state }), 'awaiting');
    await open();
    expect(page()).toContain('Held by the shop€50.00');
    expect(has(RETURN)).toBe(false);
  });

  it('is told without a button when an older server lists no payment', async () => {
    shop(unpaid({ mismatched_payments: undefined }));
    await open();
    expect(page()).toContain('A payment arrived that does not match this order');
    expect(has(RETURN)).toBe(false);
  });
});

describe('a late payment', () => {
  const back = 'Your payment arrived late, and the order is back';

  it('is told without a button', async () => {
    shop(order(marked('paid_after_cancel')), 'awaiting');
    await open();
    expect(main().getByRole('heading', { name: back })).toBeTruthy();
    expect(has(WAIT) || has(REFUND)).toBe(false);
  });

  it('does not say that there is nothing to do when a product is short', async () => {
    shop(short(marked('paid_after_cancel', 'out_of_stock')), 'awaiting');
    await open();
    expect(main().queryByRole('heading', { name: back })).toBeNull();
    expect(has(WAIT)).toBe(true);
  });
});

it('an order without a problem says nothing of one', async () => {
  shop(order(), 'awaiting');
  await open();
  expect(page()).not.toMatch(/delayed|does not match|arrived late|contact you/);
});

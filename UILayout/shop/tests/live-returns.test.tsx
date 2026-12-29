import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { createMemoryRouter, RouterProvider } from 'react-router';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { Session } from '../src/live/account/session';
import { json, refuse } from './live-fixtures';

type Body = Record<string, unknown>;

const order = (more: Body = {}) => ({
  id: 'o1',
  number: 'N-o1',
  state: 'fulfilled',
  currency: 'EUR',
  total: 5500,
  lines: [
    { index: 0, product_id: 'a', title: 'Knife', quantity: 2, unit_price: 2000 },
    { index: 1, product_id: 'b', title: 'Sheath', quantity: 1, unit_price: 500 },
  ],
  attention: [],
  created_at: '2026-12-01T10:00:00Z',
  ...more,
});

const made = (more: Body = {}) => ({
  id: 'r1',
  order_id: 'o1',
  state: 'requested',
  reason: 'too_small',
  lines: [{ index: 0, quantity: 1 }],
  changes: [{ state: 'requested', at: '2026-12-10T10:00:00Z' }],
  ...more,
});

const offer = (more: Body = {}) => ({ last_day: '2027-01-09', can_ask: true, held: [] as unknown[], returns: [] as unknown[], ...more });

function shop(init: { order?: Body; returns?: Body | null } = {}) {
  const server = {
    order: init.order ?? order(),
    /** Null: the operation is not there. */
    returns: init.returns === undefined ? offer() : init.returns,
    /** The status the next call of a kind answers instead; 0 is a lost answer. */
    fail: {} as { read?: number; ask?: number; withdraw?: number },
    words: '',
    /** The server's clock, as its answers say it; empty and they do not. */
    now: '2026-12-23T12:00:00Z',
    /** A withdrawal is carried out and its answer lost. */
    loseWithdrawal: false,
    /** Holds back the answers of one kind until called. */
    hold: {} as { read?: Promise<unknown>; ask?: Promise<unknown>; withdraw?: Promise<unknown> },
    calls: [] as { route: string; body: Body }[],
    made: (route: string) => server.calls.filter((call) => call.route === route),
  };
  const refusal = (kind: 'read' | 'ask' | 'withdraw') => {
    const status = server.fail[kind];
    if (status === undefined) return undefined;
    delete server.fail[kind];
    if (status === 0) throw new TypeError('network');
    return refuse(status, server.words);
  };
  vi.stubGlobal('fetch', async (url: string, request: RequestInit = {}) => {
    if (url === 'config.json') return json({ api_key: 'browser-key' });
    if (url.startsWith('/accounts/session/')) return json({ user_id: 'ann', token: 'access' });
    if (url === '/accounts/me') return json({ identities: [{ provider: 'password', subject: 'ann' }] });
    const method = request.method ?? 'GET';
    server.calls.push({ route: `${method} ${url}`, body: request.body ? (JSON.parse(request.body as string) as Body) : {} });
    if (url === '/store/orders/o1') return json(server.order);
    if (url === '/store/orders/list') return json({ items: [server.order], next_cursor: '' });
    if (url === '/shipping/orders/o1/returns' && method === 'GET') {
      // The answer is what the server held when it was asked, however late it arrives.
      const headers = server.now ? { date: new Date(server.now).toUTCString() } : undefined;
      const answer = refusal('read') ?? (server.returns ? new Response(JSON.stringify(server.returns), { headers }) : refuse(404));
      await server.hold.read;
      return answer;
    }
    if (url === '/shipping/orders/o1/returns') {
      await server.hold.ask;
      const refused = refusal('ask');
      if (refused) return refused;
      const asked = (server.calls.at(-1)!.body.request ?? {}) as Body;
      const created = made(asked);
      server.returns = offer({ can_ask: false, held: asked.lines as unknown[], returns: [created] });
      return json(created, 201);
    }
    if (url === '/shipping/returns/r1/withdraw') {
      await server.hold.withdraw;
      const refused = refusal('withdraw');
      if (refused) return refused;
      const gone = made({ state: 'withdrawn', changes: [...made().changes, { state: 'withdrawn', at: '2026-12-11T10:00:00Z' }] });
      server.returns = offer({ returns: [gone] });
      if (server.loseWithdrawal) throw new TypeError('network');
      return json(gone);
    }
    return refuse(404);
  });
  return server;
}

const gate = () => {
  let open!: () => void;
  const held = new Promise<void>((resolve) => (open = resolve));
  return { held, open: () => act(async () => open()) };
};

const tabs: Session[] = [];
async function open(path = '/orders/o1', lang: 'en' | 'pl' = 'en') {
  vi.resetModules();
  const { routes } = await import('../src/live/routes');
  const { session } = await import('../src/live/account/session');
  const { useSettings } = await import('../src/state/settings');
  useSettings.setState({ lang });
  tabs.push(session);
  render(<RouterProvider router={createMemoryRouter(routes, { initialEntries: [path] })} />);
}

const section = () => screen.findByRole('region', { name: 'Returns' });
const settled = async (server: ReturnType<typeof shop>) => {
  await screen.findByRole('heading', { level: 1, name: 'Order N-o1' });
  await waitFor(() => expect(server.made('GET /shipping/orders/o1/returns').length).toBeGreaterThan(0));
  await act(() => new Promise((resolve) => setTimeout(resolve, 20)));
};
const button = (name: string) => screen.getByRole<HTMLButtonElement>('button', { name });
const press = (name: string) => fireEvent.click(button(name));
const asks = (server: ReturnType<typeof shop>) => server.made('POST /shipping/orders/o1/returns');

async function fill(note = 'Too small for me') {
  fireEvent.click(await screen.findByRole('button', { name: 'Return products' }));
  fireEvent.click(screen.getByRole('checkbox', { name: /Knife/ }));
  press('One less');
  fireEvent.change(screen.getByLabelText('Reason'), { target: { value: 'too_small' } });
  fireEvent.change(screen.getByLabelText('Note for the shop'), { target: { value: note } });
}

beforeEach(() => localStorage.clear());
afterEach(() => {
  cleanup();
  for (const t of tabs.splice(0)) t.close();
  vi.unstubAllGlobals();
});

describe('asking for a return', () => {
  it('sends the chosen pieces, reason and note, and shows the return', async () => {
    const server = shop();
    await open();
    expect((await section()).textContent).toContain('until the end of 9 January 2027 (UTC)');
    await fill();
    press('Send the request');
    const shown = await screen.findByRole('article');
    expect(asks(server)[0]!.body).toEqual({ request: { lines: [{ index: 0, quantity: 1 }], reason: 'too_small', note: 'Too small for me' } });
    expect(shown.textContent).toContain('Waiting for the shop to answer');
    expect(shown.textContent).toContain('Knife × 1');
    expect(screen.queryByRole('button', { name: 'Return products' })).toBeNull();
    expect(screen.queryByRole('form')).toBeNull();
    expect(document.body.textContent).not.toMatch(/label|working days/i);
  });

  it('does not send without products and a reason', async () => {
    const server = shop();
    await open();
    fireEvent.click(await screen.findByRole('button', { name: 'Return products' }));
    press('Send the request');
    expect(screen.getByText('Choose at least one product.')).toBeTruthy();
    expect(screen.getByText('Choose a reason.')).toBeTruthy();
    expect(screen.getByText(/for the next one once this one is finished\. The last day to ask can pass in the meantime\./)).toBeTruthy();
    expect(asks(server)).toHaveLength(0);
  });

  it('does not send a note over the cap in bytes', async () => {
    const server = shop();
    await open();
    await fill('ą'.repeat(501));
    press('Send the request');
    expect(screen.getByText('The note is too long. Shorten it.')).toBeTruthy();
    expect(asks(server)).toHaveLength(0);
  });

  it.each([
    [503, '', 'could not check the order just now'],
    [0, '', 'No answer came'],
    [400, 'note', 'could not read the request'],
    [409, 'a return can be asked for 3 times in 24 hours, try again later', 'too many times in one day'],
    [409, 'more pieces than are left to return', 'Change the quantities'],
    [409, 'words', 'did not take this request'],
  ])('keeps what was typed after a %i answer %s', async (status, words, told) => {
    const server = shop();
    await open();
    await fill();
    server.fail.ask = status;
    server.words = words;
    press('Send the request');
    expect(await screen.findByText(new RegExp(told))).toBeTruthy();
    await waitFor(() => expect(server.made('GET /shipping/orders/o1/returns').length).toBeGreaterThan(1));
    expect(screen.getByLabelText<HTMLTextAreaElement>('Note for the shop').value).toBe('Too small for me');
    expect(screen.getByLabelText<HTMLSelectElement>('Reason').value).toBe('too_small');
    expect(screen.getByRole<HTMLInputElement>('checkbox', { name: /Knife/ }).checked).toBe(true);
  });

  it('shows the return that arrived although its answer was lost', async () => {
    const server = shop();
    await open();
    await fill();
    server.returns = offer({ can_ask: false, returns: [made()] });
    server.fail.ask = 0;
    press('Send the request');
    expect(await screen.findByRole('article')).toBeTruthy();
    expect(screen.queryByRole('form')).toBeNull();
  });

  it('does nothing on a second press while one runs', async () => {
    const server = shop();
    const wait = gate();
    server.hold.ask = wait.held;
    await open();
    await fill();
    press('Send the request');
    fireEvent.submit(screen.getByRole('form'));
    await wait.open();
    await screen.findByRole('article');
    expect(asks(server)).toHaveLength(1);
  });

  it('offers only the pieces no return holds', async () => {
    shop({ returns: offer({ held: [{ index: 0, quantity: 1 }, { index: 1, quantity: 1 }] }) });
    await open();
    fireEvent.click(await screen.findByRole('button', { name: 'Return products' }));
    expect(screen.getByRole<HTMLInputElement>('checkbox', { name: /Sheath/ }).disabled).toBe(true);
    expect(screen.getByRole('checkbox', { name: /Knife/ }).closest('label')!.textContent).toContain('Can still be returned: 1 of 2');
    expect(screen.queryByText(/The last day to ask can pass/)).toBeNull();
  });

  it.each([
    ['the server says no', order(), offer({ can_ask: false, last_day: undefined })],
    ['every piece is held', order(), offer({ held: [{ index: 0, quantity: 2 }, { index: 1, quantity: 1 }] })],
    ['the whole order is being refunded', order({ state: 'paid', refund_requested_at: '2026-12-20T10:00:00Z' }), offer()],
    ['everything was refunded in parts', order({ refunded_in_parts: 5500 }), offer()],
    ['the server does not name the lines', order({ lines: [{ product_id: 'a', title: 'Knife', quantity: 1, unit_price: 2000 }] }), offer()],
    ['the order was refunded', order({ state: 'refunded' }), offer()],
  ])('offers nothing when %s', async (_name, of, returns) => {
    const server = shop({ order: of, returns });
    await open();
    await settled(server);
    expect(screen.queryByRole('region', { name: 'Returns' })).toBeNull();
  });

  it.each([
    ["the server's clock", '2026-12-16T00:00:00Z', '2026-12-15', '15 December 2026'],
    ["the browser's, when the server says no time", '', '2000-01-02', '2 January 2000'],
  ])('says when the last day has passed, by %s', async (_name, now, lastDay, told) => {
    const server = shop({ returns: offer({ can_ask: false, last_day: lastDay }) });
    server.now = now;
    await open();
    expect((await section()).textContent).toContain(`The last day to ask for a return was ${told}.`);
    expect(screen.queryByRole('button', { name: 'Return products' })).toBeNull();
  });

  it.each([
    ['the day is still running', '2026-12-15T23:59:00Z', '2026-12-15'],
    ['the server says no time and the day is ahead', '', '2999-01-01'],
  ])('does not call the last day passed while %s', async (_name, now, lastDay) => {
    const server = shop({ returns: offer({ can_ask: false, last_day: lastDay }) });
    server.now = now;
    await open();
    await settled(server);
    expect(screen.queryByRole('region', { name: 'Returns' })).toBeNull();
  });

  it('asks nothing about an unpaid order', async () => {
    const server = shop({ order: order({ state: 'cancelled' }) });
    await open();
    await screen.findByRole('heading', { level: 1, name: 'Order N-o1' });
    expect(server.made('GET /shipping/orders/o1/returns')).toHaveLength(0);
  });

  it('hides the part on a server without returns', async () => {
    const server = shop({ returns: null });
    await open();
    await settled(server);
    expect(screen.queryByRole('region', { name: 'Returns' })).toBeNull();
    expect(screen.queryByText('The returns did not load')).toBeNull();
  });

  it('offers to read again after a failed read', async () => {
    const server = shop();
    server.fail.read = 503;
    await open();
    await screen.findByText('The returns did not load');
    press('Try again');
    expect(await screen.findByRole('button', { name: 'Return products' })).toBeTruthy();
  });
});

describe('a return', () => {
  const entry = (state: string, text?: string) => ({ state, at: '2026-12-10T10:00:00Z', ...(text && { text }) });
  const shown = async (more: Body, lang: 'en' | 'pl' = 'en') => {
    shop({ returns: offer({ can_ask: false, returns: [made(more)] }) });
    await open('/orders/o1', lang);
    return screen.findByRole('article');
  };

  it.each([
    ['requested', 'Waiting for the shop to answer', 'Czeka na odpowiedź sklepu', true],
    ['accepted', 'Accepted: you can send the parcel', 'Przyjęty: możesz wysłać paczkę', false],
    ['received', 'The shop has the parcel', 'Sklep ma paczkę', false],
    ['refund_asked', 'Refund asked for, not confirmed yet', 'Zlecono zwrot pieniędzy, nie jest jeszcze potwierdzony', false],
    ['refunded', 'Refunded', 'Zwrócono pieniądze', false],
    ['rejected', 'Rejected', 'Odrzucony', false],
    ['withdrawn', 'Withdrawn', 'Wycofany', false],
    ['closed', 'Closed without a refund', 'Zamknięty bez zwrotu pieniędzy', false],
    ['stopped', 'Stopped: the order was refunded or charged back', 'Wstrzymany: pieniądze za zamówienie zwrócono lub płatność cofnięto', false],
  ])('tells the state %s in words, in both languages', async (state, en, pl, withdrawable) => {
    expect((await shown({ state, changes: [entry(state)] })).textContent).toContain(en);
    expect(screen.queryByRole('button', { name: 'Withdraw the request' }) !== null).toBe(withdrawable);
    cleanup();
    expect((await shown({ state, changes: [entry(state)] }, 'pl')).textContent).toContain(pl);
  });

  it('shows the history with the texts as plain text with their line breaks', async () => {
    const article = await shown({
      state: 'accepted',
      changes: [entry('requested', 'My note'), entry('accepted', 'Send it to:\n<b>Prosta 1</b>')],
    });
    const steps = within(within(article).getByRole('list', { name: 'History of the return' })).getAllByRole('listitem');
    expect(steps).toHaveLength(2);
    expect(steps[0]!.textContent).toContain('Your note:My note');
    const text = within(steps[1]!).getByText(/Send it to/);
    expect(text.textContent).toBe('Send it to:\n<b>Prosta 1</b>');
    expect(text.className).toContain('whitespace-pre-line');
    expect(steps[1]!.textContent).toContain('From the shop:');
    expect(article.querySelector('b')).toBeNull();
  });

  it('says that the shop opened it, and that the note is from the shop', async () => {
    const article = await shown({ opened_by_shop: true, changes: [entry('requested', 'By phone')] });
    expect(article.textContent).toContain('Opened by the shop');
    expect(article.textContent).toContain('From the shop:By phone');
    expect(article.textContent).not.toContain('Your note');
  });

  it('gives an amount only when the server does', async () => {
    const article = await shown({ state: 'refunded', refunded: 1800, changes: [entry('refunded')] });
    expect(article.textContent).toContain('Refunded for this return: €18.00');
    cleanup();
    expect((await shown({ state: 'refunded', changes: [entry('refunded')] })).textContent).not.toContain('for this return');
  });

  it('tells that a refund did not go through', async () => {
    const article = await shown({ state: 'received', changes: [entry('received'), entry('refund_asked'), entry('received')] });
    expect(article.textContent).toContain('The refund did not go through');
  });

  it('is withdrawn once, whatever is pressed, and another can then be asked for', async () => {
    const server = shop({ returns: offer({ can_ask: false, returns: [made()] }) });
    const wait = gate();
    server.hold.withdraw = wait.held;
    await open();
    await screen.findByRole('article');
    const withdraw = button('Withdraw the request');
    fireEvent.click(withdraw);
    fireEvent.click(withdraw);
    await wait.open();
    await waitFor(() => expect(screen.getByRole('article').textContent).toContain('Withdrawn'));
    expect(server.made('POST /shipping/returns/r1/withdraw')).toHaveLength(1);
    expect(await screen.findByRole('button', { name: 'Return products' })).toBeTruthy();
  });

  it.each([
    [409, 'It can no longer be withdrawn.'],
    [503, 'No answer came. Try again in a moment.'],
  ])('tells a withdrawal refused with %i', async (status, told) => {
    const server = shop({ returns: offer({ can_ask: false, returns: [made()] }) });
    await open();
    await screen.findByRole('article');
    server.fail.withdraw = status;
    press('Withdraw the request');
    expect(await screen.findByText(told)).toBeTruthy();
    await waitFor(() => expect(server.made('GET /shipping/orders/o1/returns').length).toBeGreaterThan(1));
    expect(screen.getByRole('article').textContent).toContain('Waiting for the shop to answer');
  });

  it.each(['held back', 'failing'])('says nothing about the last day after a withdrawal with the reread %s', async (reread) => {
    const server = shop({ returns: offer({ can_ask: false, held: [{ index: 0, quantity: 1 }], returns: [made()] }) });
    await open();
    await screen.findByRole('article');
    const wait = gate();
    if (reread === 'failing') server.fail.read = 503;
    else server.hold.read = wait.held;
    // The order's own read comes after the withdrawal and would read the returns once more.
    const reads = () => server.made('GET /store/orders/o1').length;
    const before = reads();
    const answer = vi.mocked(fetch);
    vi.stubGlobal('fetch', (url: string, init?: RequestInit) => (url === '/store/orders/o1' ? new Promise<Response>(() => {}) : answer(url, init)));
    press('Withdraw the request');
    await waitFor(() => expect(screen.getByRole('article').textContent).toContain('Withdrawn'));
    await act(() => new Promise((resolve) => setTimeout(resolve, 20)));
    expect(reads()).toBe(before);
    expect(document.body.textContent).not.toContain('The last day to ask');
    expect(screen.queryByText('The returns did not load') !== null).toBe(reread === 'failing');
    await wait.open();
  });

  it('tells no failure once the return shows the withdrawal whose answer was lost', async () => {
    const server = shop({ returns: offer({ can_ask: false, returns: [made()] }) });
    server.loseWithdrawal = true;
    await open();
    await screen.findByRole('article');
    press('Withdraw the request');
    await waitFor(() => expect(screen.getByRole('article').textContent).toContain('Withdrawn'));
    expect(screen.queryByRole('alert')).toBeNull();
    expect(screen.queryByText(/was not withdrawn|No answer/)).toBeNull();
  });

  it('claims no outcome while a lost withdrawal cannot be read', async () => {
    const server = shop({ returns: offer({ can_ask: false, returns: [made()] }) });
    server.loseWithdrawal = true;
    await open();
    await screen.findByRole('article');
    server.fail.read = 503;
    press('Withdraw the request');
    expect(await screen.findByText('No answer from the shop')).toBeTruthy();
    expect(screen.queryByText('The return was not withdrawn')).toBeNull();
  });

  it('claims no outcome of a request nobody answered', async () => {
    const server = shop();
    await open();
    await fill();
    server.fail.ask = 0;
    press('Send the request');
    expect(await screen.findByText('No answer from the shop')).toBeTruthy();
    expect(screen.queryByText('The request was not taken')).toBeNull();
  });

  it('reads the order again after a move, so that the sums agree', async () => {
    const server = shop({ returns: offer({ can_ask: false, returns: [made()] }) });
    await open();
    await screen.findByRole('article');
    server.order = order({ refunded_in_parts: 1800 });
    press('Withdraw the request');
    expect(await screen.findByText('Refunded from this order: €18.00')).toBeTruthy();
  });

  it('shows a state it does not know as in progress', async () => {
    const article = await shown({ state: 'in_transit', changes: [entry('requested'), entry('in_transit')] });
    expect(article.textContent).toContain('In progress');
    expect(screen.queryByText('The returns did not load')).toBeNull();
    expect(screen.queryByRole('button', { name: 'Withdraw the request' })).toBeNull();
  });

  it('is not replaced by an answer read before the withdrawal', async () => {
    const server = shop({ returns: offer({ can_ask: false, returns: [made()] }) });
    await open();
    await screen.findByRole('article');
    const wait = gate();
    server.hold.read = wait.held;
    // The page reads the order again, and with it the returns: that answer is still on its way.
    act(() => void document.dispatchEvent(new Event('visibilitychange')));
    await waitFor(() => expect(server.made('GET /shipping/orders/o1/returns')).toHaveLength(2));
    server.hold.read = undefined;
    press('Withdraw the request');
    await waitFor(() => expect(screen.getByRole('article').textContent).toContain('Withdrawn'));
    await wait.open();
    await act(() => new Promise((resolve) => setTimeout(resolve, 20)));
    expect(screen.getByRole('article').textContent).toContain('Withdrawn');
    expect(screen.queryByRole('button', { name: 'Withdraw the request' })).toBeNull();
  });
});

describe('what was refunded in parts', () => {
  it.each([
    ['/orders/o1', 'en', 'Refunded from this order: €18.00'],
    ['/account/orders', 'en', 'Refunded from this order: €18.00'],
    ['/account/orders', 'pl', 'Zwrócono z tego zamówienia: 18,00 €'],
  ] as const)('is told on %s in %s', async (path, lang, told) => {
    shop({ order: order({ refunded_in_parts: 1800 }) });
    await open(path, lang);
    await waitFor(() => expect(document.body.textContent?.replace(/\s/g, ' ')).toContain(told));
  });

  it('is not told when there is none', async () => {
    const server = shop();
    await open();
    await settled(server);
    expect(document.body.textContent).not.toContain('Refunded from this order');
  });
});

describe('an order with a promo code', () => {
  const coded = () =>
    order({
      total: 5300,
      lines_total: 4350,
      code: { code: 'SPRING10', percent: 10, taken_off: 450 },
      lines: [
        { index: 0, product_id: 'a', title: 'Knife', quantity: 2, unit_price: 1800, list_price: 2000 },
        { index: 1, product_id: 'b', title: 'Sheath', quantity: 1, unit_price: 450, list_price: 500 },
        { index: 2, product_id: 'c', title: 'Oil', quantity: 1, unit_price: 300, list_price: 300 },
      ],
      delivery: { key: 'courier', names: { en: 'Courier' }, price: 950 },
    });
  const text = () => document.body.textContent!.replace(/\s/g, ' ');
  const products = async () => (await screen.findByRole('region', { name: /^(Products|Produkty)$/ })).textContent!.replace(/\s/g, ' ');

  it('shows list prices, one row for the code and the price paid for a lowered piece', async () => {
    shop({ order: coded() });
    await open();
    const shown = await products();
    expect(shown).toContain('Knife × 2With the code: €18.00 a piece€40.00');
    expect(shown).toContain('Sheath × 1With the code: €4.50 a piece€5.00');
    // The code took nothing off this line: it has one price.
    expect(shown).toContain('Oil × 1€3.00');
    expect(shown).toContain('Sum of products€48.00');
    expect(shown).toContain('Code SPRING10: 10% off the products−€4.50');
    expect(shown).toContain('€9.50');
    expect(shown).toContain('Total€53.00');
    expect(await screen.findByText('A returned piece counts at the price you paid for it, with the code.')).toBeTruthy();
  });

  it.each([
    ['en', 'Code SPRING10: −€4.50'],
    ['pl', 'Kod SPRING10: −4,50 €'],
  ] as const)('names the code in the list of orders in %s', async (lang, told) => {
    shop({ order: coded() });
    await open('/account/orders', lang);
    await waitFor(() => expect(text()).toContain(told));
  });

  it('says nothing of a code for an order without one', async () => {
    const server = shop();
    await open();
    const shown = await products();
    expect(shown).toContain('Knife × 2€40.00');
    await settled(server);
    expect(text()).not.toMatch(/code/i);
  });
});

describe('a line split by a product set', () => {
  const split = order({
    total: 3800,
    sets: [{ id: 's1', name: { en: 'Pair' }, percent: 10, times: 1, taken_off: 200 }],
    lines: [
      { index: 0, product_id: 'a', title: 'Knife', quantity: 1, unit_price: 1800, set: 's1', price_before_set: 2000 },
      { index: 1, product_id: 'a', title: 'Knife', quantity: 1, unit_price: 2000 },
    ],
  });

  it('shows the price of each line, and returns the one picked', async () => {
    const server = shop({ order: split });
    await open();
    const part = await section();
    fireEvent.click(await within(part).findByRole('button', { name: 'Return products' }));
    expect(part.textContent).toContain('with its discounts');
    expect(within(part).getByRole('checkbox', { name: /Knife, €18.00/ })).toBeTruthy();
    fireEvent.click(within(part).getByRole('checkbox', { name: /Knife, €20.00/ }));
    expect(part.textContent).toContain('€18.00 a piece');
    fireEvent.change(within(part).getByLabelText('Reason'), { target: { value: 'too_small' } });
    await act(async () => void fireEvent.click(within(part).getByRole('button', { name: 'Send the request' })));
    await waitFor(() => expect(server.made('POST /shipping/orders/o1/returns')).toHaveLength(1));
    expect(server.made('POST /shipping/orders/o1/returns')[0]!.body).toMatchObject({ request: { lines: [{ index: 1, quantity: 1 }] } });
  });

  it('is one product on the list of orders, with what the sets took off', async () => {
    shop({ order: split });
    await open('/account/orders');
    await screen.findByText('Knife × 2');
    expect(screen.getByText('Set discount: −€2.00')).toBeTruthy();
  });
});

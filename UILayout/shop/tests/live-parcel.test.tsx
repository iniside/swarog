import { act, cleanup, fireEvent, render, screen, within } from '@testing-library/react';
import { createMemoryRouter, RouterProvider } from 'react-router';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { Session } from '../src/live/account/session';
import { json, refuse } from './live-fixtures';

type Body = Record<string, unknown>;

const NOW = Date.parse('2026-12-22T12:00:00Z');
const event = (state: string, at: string, place = '') => ({ state, place, at: `2026-12-22T${at}:00Z` });
const parcelOf = (more: Body = {}): Body => ({ carrier: 'Test Express', number: 'PL123', state: 'in_transit', answered_at: '2026-12-22T11:59:50Z', events: [], ...more });

function shop(parcel: Body | undefined = parcelOf()) {
  const server = {
    order: {
      id: 'o1',
      number: 'N-o1',
      state: 'paid',
      currency: 'EUR',
      total: 5500,
      lines: [{ index: 0, product_id: 'a', title: 'Knife', quantity: 1, unit_price: 5500 }],
      delivery: { key: 'courier', names: { en: 'Courier' }, price: 0 },
      attention: [],
      created_at: '2026-12-20T10:00:00Z',
      paid_at: '2026-12-20T10:05:00Z',
    } as Body,
    shipment: { status: 'shipped', shipped_at: '2026-12-21T10:00:00Z', parcel } as Body,
    /** The status the shipment is refused with; 0 is a lost answer. */
    fail: undefined as number | undefined,
    /** Holds back the answers of the shipment. */
    hold: undefined as Promise<unknown> | undefined,
    reads: 0,
    orderReads: 0,
  };
  vi.stubGlobal('fetch', async (url: string, request: RequestInit = {}) => {
    if (url === 'config.json') return json({ api_key: 'browser-key' });
    if (url === '/accounts/session/logout') return new Response(null, { status: 204 });
    if (url.startsWith('/accounts/session/')) return json({ user_id: 'ann', token: 'ann' });
    if (url === '/accounts/me') return json({ identities: [{ provider: 'password', subject: 'ann' }] });
    if ((request.headers as Record<string, string>)?.Authorization !== 'Bearer ann') return refuse(404);
    if (url === '/store/orders/o1') {
      server.orderReads += 1;
      return json(server.order);
    }
    if (url === '/shipping/orders/o1/shipment') {
      server.reads += 1;
      await server.hold;
      if (server.fail === 0) throw new TypeError('network');
      if (server.fail) return refuse(server.fail);
      return json({ order_id: 'o1', tracking: 'PL123', address: { recipient: 'Ann', line1: 'Prosta 1' }, ...server.shipment });
    }
    return refuse(404);
  });
  return server;
}

let session: Session;
async function open(lang: 'en' | 'pl' = 'en') {
  vi.resetModules();
  const { routes } = await import('../src/live/routes');
  ({ session } = await import('../src/live/account/session'));
  const { useSettings } = await import('../src/state/settings');
  useSettings.setState({ lang });
  render(<RouterProvider router={createMemoryRouter(routes, { initialEntries: ['/orders/o1'] })} />);
  await screen.findByRole('heading', { level: 1, name: /N-o1/ });
  await screen.findByRole('region', { name: lang === 'en' ? 'Shipment' : 'Przesyłka' });
}
const pass = (ms: number) => act(() => vi.advanceTimersByTimeAsync(ms));
const STEP = 20_000;
/** One pause after another, each with its answer. */
const steps = async (count: number) => {
  for (let i = 0; i < count; i += 1) await pass(STEP + 50);
};
const page = () => screen.getByRole('main').textContent!;
const way = () => within(screen.getByRole('list', { name: /way of the parcel|Droga paczki/ })).getAllByRole('listitem').map((item) => item.textContent!);
const goOn = () => screen.queryByRole('button', { name: 'Keep checking' });

let visibility: DocumentVisibilityState;
const turn = (to: DocumentVisibilityState) => {
  visibility = to;
  return act(() => void document.dispatchEvent(new Event('visibilitychange')));
};

beforeEach(() => {
  localStorage.clear();
  visibility = 'visible';
  vi.spyOn(document, 'visibilityState', 'get').mockImplementation(() => visibility);
  vi.useFakeTimers({ shouldAdvanceTime: true, now: NOW });
});
afterEach(() => {
  cleanup();
  session.close();
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

describe('what is told of a parcel', () => {
  it.each([
    [undefined, 'On its way', 'W drodze'],
    ['swallowed_by_a_whale', 'On its way', 'W drodze'],
    ['registered', 'Waiting for the carrier to take it', 'Czeka na odbiór przez przewoźnika'],
    ['accepted', 'The carrier has it', 'Przewoźnik ma paczkę'],
    ['in_transit', 'On its way', 'W drodze'],
    ['out_for_delivery', 'Out for delivery', 'Wydana do doręczenia'],
    ['ready_to_collect', /Ready to collect.*Collect the parcel/, /Gotowa do odbioru.*Odbierz paczkę/],
    ['delivered', 'The carrier says it was delivered', 'Przewoźnik podaje, że paczka jest doręczona'],
    ['attempt_failed', /The delivery did not succeed.*Look for a message/, /Nie udało się doręczyć paczki.*Poszukaj wiadomości/],
    ['returning', /On its way back to us.*You do not have to do anything/, /Wraca do nas.*Nie musisz nic robić/],
    ['returned', /Back with us.*You do not have to do anything/, /Wróciła do nas.*Nie musisz nic robić/],
  ])('%s, in both languages', async (state, en, pl) => {
    shop(parcelOf({ state }));
    await open();
    expect(page()).toMatch(en);
    cleanup();
    session.close();
    await open('pl');
    expect(page()).toMatch(pl);
  });

  it('is its carrier, its way with the newest first, the last answer and the page of the carrier', async () => {
    shop(parcelOf({ page_url: 'https://carrier.example/PL123', events: [event('in_transit', '11:00', 'Stryków'), event('teleported', '10:30'), event('accepted', '10:00', 'Poznań'), event('registered', '09:00')] }));
    await open();
    expect(page()).toContain('Test Express');
    expect(page()).toContain('PL123');
    expect(way()).toEqual([expect.stringMatching(/^On its way.*Stryków$/), expect.stringMatching(/^Taken by the carrier.*Poznań$/), expect.stringMatching(/^Announced to the carrier/)]);
    expect(page()).toContain('Last answer from the carrier: 22 Dec 2026');
    expect(screen.getByRole('link', { name: "The parcel on the carrier's page" }).getAttribute('href')).toBe('https://carrier.example/PL123');
  });

  it('makes no link of an address that is no https page', async () => {
    shop(parcelOf({ page_url: 'javascript:alert(1)' }));
    await open();
    expect(screen.queryByRole('link', { name: "The parcel on the carrier's page" })).toBeNull();
  });

  it('says of an old state that it may be out of date', async () => {
    shop(parcelOf({ answered_at: '2026-12-20T12:00:00Z' }));
    await open();
    expect(page()).toMatch(/The carrier last answered on 20 Dec 2026.*may be out of date/);
  });

  it('says that the carrier has told nothing yet', async () => {
    shop(parcelOf({ state: undefined, answered_at: undefined }));
    await open();
    expect(page()).toContain('The carrier has not told us anything about it yet.');
  });

  it.each([
    ['the carrier told', { estimated_at: '2026-12-24T12:00:00Z' }, 9, 'Expected about 24 December 2026'],
    ['counted from the payment', {}, 3, 'Expected about 23 December 2026'],
    ['already past', {}, 1, 'It was expected about 21 December 2026'],
    ['of today', {}, 2, 'Expected about 22 December 2026'],
  ])('tells the day %s', async (_, more, estimated_days, told) => {
    const server = shop(parcelOf(more));
    server.order.delivery = { ...(server.order.delivery as Body), estimated_days };
    await open();
    expect(page()).toContain(told);
  });

  it.each([
    ['an older order', {}, undefined],
    ['a parcel ready to collect', { state: 'ready_to_collect' }, 3],
    ['a parcel on its way back', { state: 'returning', estimated_at: '2026-12-24T12:00:00Z' }, 3],
  ])('tells no day for %s', async (_, more, estimated_days) => {
    const server = shop(parcelOf(more));
    server.order.delivery = { ...(server.order.delivery as Body), estimated_days };
    await open();
    expect(page()).not.toMatch(/expected about/i);
  });

  it('gives way to the shipment, delivered by hand, and is read no more', async () => {
    const server = shop(parcelOf({ events: [event('in_transit', '11:00')] }));
    server.shipment = { ...server.shipment, status: 'delivered', delivered_at: '2026-12-22T11:30:00Z' };
    server.order.state = 'fulfilled';
    await open();
    const shipment = within(screen.getByRole('region', { name: 'Shipment' }));
    expect(shipment.getByText('Delivered')).toBeTruthy();
    expect(page()).not.toContain('Last answer from the carrier');
    expect(way()).toHaveLength(1);
    const before = server.reads;
    await steps(3);
    expect(server.reads).toBe(before);
  });

  it('promises no decision about money that was already given back, and is read no more', async () => {
    const server = shop(parcelOf({ state: 'returning' }));
    server.order.state = 'refunded';
    await open();
    expect(page()).toContain('On its way back to us');
    expect(page()).not.toContain('we decide about returning your money');
    const before = server.reads;
    await steps(3);
    expect(server.reads).toBe(before);
  });
});

describe('an older service', () => {
  it('shows the shipment as before and is not asked again', async () => {
    const server = shop();
    server.shipment.parcel = undefined;
    server.order.delivery = { ...(server.order.delivery as Body), estimated_days: 5 };
    await open();
    expect(within(screen.getByRole('region', { name: 'Shipment' })).getByText('On its way')).toBeTruthy();
    expect(page()).not.toMatch(/carrier|expected about/i);
    const before = server.reads;
    await steps(3);
    expect(server.reads).toBe(before);
  });
});

describe('a parcel on its way', () => {
  it('is read again until it is delivered, and then the order until it says so', async () => {
    const server = shop();
    await open();
    server.shipment.parcel = parcelOf({ state: 'out_for_delivery' });
    await steps(1);
    expect(page()).toContain('Out for delivery');
    // The answers of the store and of the shipping agree a little later.
    server.shipment = { ...server.shipment, status: 'delivered', delivered_at: '2026-12-22T12:00:30Z', parcel: parcelOf({ state: 'delivered' }) };
    await steps(1);
    expect(within(screen.getByRole('region', { name: 'Shipment' })).getByText('Delivered')).toBeTruthy();
    const { orderReads } = server;
    await pass(1_100);
    expect(server.orderReads).toBe(orderReads + 1);
    server.order.state = 'fulfilled';
    await pass(4_100);
    expect(page()).toContain('Completed');
    const { reads, orderReads: asked } = server;
    await steps(5);
    expect([server.reads, server.orderReads]).toEqual([reads, asked]);
  });

  it('asks an order that never says so three times and no more', async () => {
    const server = shop();
    await open();
    server.shipment.status = 'delivered';
    await steps(1);
    const { orderReads } = server;
    await steps(10);
    expect(server.orderReads).toBe(orderReads + 3);
  });

  it('is read on while the carrier calls it delivered and the shipment does not', async () => {
    const server = shop(parcelOf({ state: 'delivered' }));
    await open();
    const before = server.reads;
    await steps(2);
    expect(server.reads).toBe(before + 2);
  });

  it('is read while it comes back, and no more once it is back', async () => {
    const server = shop(parcelOf({ state: 'returning' }));
    await open();
    server.shipment.parcel = parcelOf({ state: 'returned' });
    await steps(1);
    expect(page()).toContain('Back with us');
    const before = server.reads;
    await steps(3);
    expect(server.reads).toBe(before);
    expect(goOn()).toBeNull();
  });

  it('is not read while the tab is hidden, and is once it is seen again', async () => {
    const server = shop();
    await open();
    await turn('hidden');
    const before = server.reads;
    await steps(5);
    expect(server.reads).toBe(before);
    server.shipment.parcel = parcelOf({ state: 'out_for_delivery' });
    await turn('visible');
    await pass(50);
    expect(page()).toContain('Out for delivery');
    const seen = server.reads;
    await steps(2);
    expect(server.reads).toBe(seen + 2);
  });

  it('is read no more by an answer that comes to a hidden tab', async () => {
    const server = shop();
    await open();
    let answer = () => {};
    server.hold = new Promise<void>((done) => (answer = done));
    await steps(1);
    await turn('hidden');
    answer();
    server.hold = undefined;
    await pass(50);
    const before = server.reads;
    await steps(3);
    expect(server.reads).toBe(before);
  });

  it.each([503, 0])('is left after three answers of %s in a row, and followed again on demand', async (status) => {
    const server = shop();
    await open();
    server.fail = status;
    await steps(2);
    expect(goOn()).toBeNull();
    // An answer between them starts the count anew.
    server.fail = undefined;
    await steps(1);
    server.fail = status;
    await steps(2);
    expect(goOn()).toBeNull();
    await steps(1);
    expect(page()).toContain('The last checks got no answer.');
    expect(page()).toContain('Test Express');
    const before = server.reads;
    await steps(5);
    expect(server.reads).toBe(before);

    server.fail = undefined;
    server.shipment.parcel = parcelOf({ state: 'out_for_delivery' });
    fireEvent.click(goOn()!);
    await pass(50);
    expect(page()).toContain('Out for delivery');
    expect(goOn()).toBeNull();
    const seen = server.reads;
    await steps(1);
    expect(server.reads).toBe(seen + 1);
  });

  it('is left after half an hour without news, which a fresh answer of the carrier is', async () => {
    const server = shop();
    await open();
    await steps(80);
    server.shipment.parcel = parcelOf({ answered_at: '2026-12-22T12:20:00Z' });
    await steps(80);
    expect(goOn()).toBeNull();
    await steps(15);
    expect(page()).toContain('this page stopped checking');
    const before = server.reads;
    await steps(5);
    expect(server.reads).toBe(before);
    fireEvent.click(goOn()!);
    await steps(2);
    expect(server.reads).toBe(before + 3);
  });

  it('is read and shown no more after a sign-out, also by an answer on its way', async () => {
    const server = shop();
    await open();
    let answer = () => {};
    server.hold = new Promise<void>((done) => (answer = done));
    await steps(1);
    const before = server.reads;
    await act(() => session.signOut());
    answer();
    await steps(5);
    expect(server.reads).toBe(before);
    expect(page()).not.toContain('Test Express');
    expect(page()).toContain('Sign in to see this order');
  });
});

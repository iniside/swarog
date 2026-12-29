import { act, cleanup, render, screen, waitFor } from '@testing-library/react';
import { createMemoryRouter, RouterProvider } from 'react-router';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { json, refuse, refuseAt } from './live-fixtures';

const NOW = Date.parse('2026-12-29T12:00:00Z');
const brings = (extra: object = {}) => ({ points: 320, taken_back: 0, usable: false, days_after_delivery: 30, ...extra });

interface Server {
  provider: string;
  /** What the store says of the order beside the usual. */
  order: Record<string, unknown>;
  /** The answers about its points in turn, the last one for good: `null` tells nothing, a number is a refusal. */
  points: (object | null | number)[];
  asked: string[];
}

let app: Awaited<ReturnType<typeof modules>>;

async function modules() {
  return { ...(await import('../src/live/routes')), ...(await import('../src/live/account/session')), ...(await import('../src/live/useOrderPoints')), ...(await import('../src/state/settings')) };
}

function serve(points: Server['points'], extra: Partial<Server> = {}) {
  const server: Server = { provider: 'password', order: {}, points, asked: [], ...extra };
  vi.stubGlobal('fetch', async (url: string) => {
    if (url === 'config.json') return json({ api_key: 'browser-key' });
    if (url.startsWith('/accounts/session/')) return url.endsWith('/refresh') ? json({ user_id: 'ann', token: 't', access_expires_in_secs: 900 }) : refuseAt(url, 401);
    if (url === '/accounts/me') return json({ identities: [{ provider: server.provider, subject: 'ann' }] });
    if (url === '/store/orders/o1') {
      return json({
        id: 'o1',
        number: 'N-1',
        state: 'paid',
        total: 33500,
        currency: 'PLN',
        lines: [{ product_id: 'a', title: 'Knife', quantity: 1, unit_price: 32000 }],
        lines_total: 32000,
        created_at: '2026-12-29T11:58:00Z',
        paid_at: '2026-12-29T11:59:58Z',
        ...server.order,
      });
    }
    if (url.startsWith('/loyalty/orders/')) {
      server.asked.push(url);
      const said = server.points.length > 1 ? server.points.shift()! : server.points[0]!;
      return typeof said === 'number' ? refuse(said) : json({ points: said });
    }
    return refuse(404, 'unknown operation');
  });
  return server;
}

async function open(lang: 'en' | 'pl' = 'en') {
  vi.resetModules();
  app = await modules();
  app.useSettings.setState({ lang });
  render(<RouterProvider router={createMemoryRouter(app.routes, { initialEntries: ['/orders/o1'] })} />);
  await screen.findByText(lang === 'en' ? 'Order summary' : 'Podsumowanie zamówienia');
}

const pass = (ms: number) => act(() => vi.advanceTimersByTimeAsync(ms));
const appears = () => act(async () => void document.dispatchEvent(new Event('visibilitychange')));
/** Everything the page could say of points. */
const said = () => screen.queryByText(/\bpts?\b|points|punkt|pkt/i);

beforeEach(() => {
  vi.useFakeTimers({ shouldAdvanceTime: true, now: NOW });
});

afterEach(() => {
  cleanup();
  app.session.close();
  vi.useRealTimers();
  vi.unstubAllGlobals();
  localStorage.clear();
  sessionStorage.clear();
});

describe('what a paid order brings', () => {
  it.each([
    ['not delivered', {}, 'Points of an order can be used once 30 days have passed after the day of its delivery.'],
    ['not delivered, usable at once', { days_after_delivery: 0 }, 'Points of an order can be used once it is delivered.'],
    ['delivered', { usable_from: '2027-01-29' }, 'You can use them from 29 January 2027.'],
    ['usable', { usable: true, usable_from: '2026-12-01' }, 'You can use them now.'],
  ])('%s', async (_name, extra, when) => {
    const server = serve([brings(extra)]);
    await open();
    await screen.findByText('This order brings 320 pts.');
    expect(screen.getByText(when)).toBeTruthy();
    expect(screen.queryByText(/Taken back/)).toBeNull();
    expect(screen.queryByText(/You have no account, so these points/)).toBeNull();
    expect(server.asked).toEqual(['/loyalty/orders/o1']);
  });

  it('a refund of a part leaves the rest', async () => {
    serve([brings({ points: 1, taken_back: 319 })], { order: { refunded_in_parts: 31900 } });
    await open();
    await screen.findByText('This order brings 1 pt.');
    expect(screen.getByText('Taken back after money was returned to you: 319 pts.')).toBeTruthy();
  });

  it('a refunded order is asked about again until its points are taken back', async () => {
    serve([brings({ usable: true }), brings({ points: 0, taken_back: 320, usable: true })], { order: { state: 'refunded' } });
    await open();
    await screen.findByText('This order brings 320 pts.');
    await pass(app.AGAIN_MS[0]!);
    await screen.findByText('This order no longer brings points.');
    expect(screen.getByText('Taken back after money was returned to you: 320 pts.')).toBeTruthy();
    expect(screen.queryByText('You can use them now.')).toBeNull();
  });

  it('a refund of a part is asked about again until its points are taken back, and so is the next one', async () => {
    const taken = (n: number) => brings({ points: 320 - n, taken_back: n });
    const server = serve([brings(), taken(100)], { order: { refunded_in_parts: 10000 } });
    await open();
    await screen.findByText('This order brings 320 pts.');
    await pass(app.AGAIN_MS[0]!);
    await screen.findByText('This order brings 220 pts.');
    await pass(120_000);
    expect(server.asked).toHaveLength(2);
    server.order = { refunded_in_parts: 15000 };
    server.points = [taken(100), taken(150)];
    await appears();
    await pass(app.AGAIN_MS[1]!);
    await screen.findByText('This order brings 170 pts.');
    expect(screen.getByText('Taken back after money was returned to you: 150 pts.')).toBeTruthy();
    await pass(120_000);
    expect(server.asked).toHaveLength(4);
  });

  it('a refund of a part that takes no points is asked about a bounded number of times', async () => {
    const server = serve([brings()], { order: { refunded_in_parts: 50 } });
    await open();
    await pass(300_000);
    expect(server.asked).toHaveLength(1 + app.AGAIN_MS.length);
    expect(screen.getByText('This order brings 320 pts.')).toBeTruthy();
  });

  it('a completed order is asked about again until the day is known', async () => {
    serve([brings(), brings({ usable_from: '2027-01-29' })], { order: { state: 'fulfilled' } });
    await open();
    await screen.findByText(/once 30 days have passed/);
    await pass(app.AGAIN_MS[0]!);
    await screen.findByText('You can use them from 29 January 2027.');
  });

  it('a guest reads that they last as long as the visit, and that an account keeps them', async () => {
    serve([brings()], { provider: 'guest' });
    await open();
    await screen.findByText('You have no account, so these points are yours only while your visit lasts. Create an account and they stay yours.');
    expect(screen.getByText('Create an account now and your orders, their returns and your points stay with you.')).toBeTruthy();
  });

  it('speaks Polish', async () => {
    serve([brings({ points: 200, taken_back: 120, usable_from: '2027-01-29' })], { provider: 'guest' });
    await open('pl');
    await screen.findByText('To zamówienie daje 200 pkt.');
    for (const words of ['Odjęte po zwrocie pieniędzy: 120 pkt.', 'Możesz ich użyć od 29 stycznia 2027.', 'Nie masz konta, więc te punkty są twoje tylko do końca tej wizyty. Załóż konto, a zostaną z tobą.']) expect(screen.getByText(words)).toBeTruthy();
  });
});

describe('nothing is said', () => {
  it('until the payment is heard of; the asking goes on by itself', async () => {
    const server = serve([null, null, brings()]);
    await open();
    await waitFor(() => expect(server.asked).toHaveLength(1));
    expect(said()).toBeNull();
    await pass(app.AGAIN_MS[0]!);
    expect(said()).toBeNull();
    await pass(app.AGAIN_MS[1]!);
    await screen.findByText('This order brings 320 pts.');
    await pass(120_000);
    expect(server.asked).toHaveLength(3);
  });

  it.each([
    ['switched off or nothing earned', null],
    ['away', 503],
    ['an answer that is none', { points: 'many' }],
  ])('%s: asked a bounded number of times, without a notice', async (_name, answer) => {
    const server = serve([answer]);
    await open();
    await pass(300_000);
    expect(server.asked).toHaveLength(1 + app.AGAIN_MS.length);
    expect(said()).toBeNull();
    expect(screen.queryByRole('alert')).toBeNull();
    // The bound is the page's: a look at it later asks once.
    await appears();
    await pass(300_000);
    expect(server.asked).toHaveLength(2 + app.AGAIN_MS.length);
  });

  it.each([
    ['an older server', 404, {}],
    ['a key without the call', 403, {}],
    ['an order paid long ago that brings none', null, { paid_at: '2026-12-20T10:00:00Z' }],
  ])('%s: asked once', async (_name, answer, order) => {
    const server = serve([answer], { order });
    await open();
    await pass(300_000);
    expect(server.asked).toHaveLength(1);
    expect(said()).toBeNull();
  });

  it.each([
    ['a company', { company: { id: 'c1', name: 'Forge', tax_number: '1', address: {} } }],
    ['an order not paid', { state: 'cancelled', paid_at: undefined }],
  ])('%s: not asked', async (_name, order) => {
    const server = serve([brings()], { order });
    await open();
    await pass(60_000);
    expect(server.asked).toEqual([]);
    expect(said()).toBeNull();
  });
});

it('a later read without an answer keeps the points, and one that tells nothing takes them away', async () => {
  const server = serve([brings()]);
  await open();
  await screen.findByText('This order brings 320 pts.');
  server.points = [503];
  await appears();
  await waitFor(() => expect(server.asked.length).toBeGreaterThan(1));
  expect(screen.getByText('This order brings 320 pts.')).toBeTruthy();
  server.points = [null];
  await appears();
  await waitFor(() => expect(said()).toBeNull());
});

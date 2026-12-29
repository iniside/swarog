import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { createMemoryRouter, RouterProvider } from 'react-router';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { loyaltyText } from '../src/i18n/loyalty';
import { serverDay } from '../src/lib/points';
import { json, refuse, refuseAt } from './live-fixtures';

const LEVELS = [
  { name: { pl: 'Czeladnik', en: 'Apprentice' }, from_points: 0, points_per_100_zl: 100 },
  { name: { pl: 'Wędrowny kowal', en: 'Journeyman' }, from_points: 1000, points_per_100_zl: 125 },
  { name: { pl: 'Mistrz kowalski', en: 'Master smith' }, from_points: 3000, points_per_100_zl: 150 },
];
const standing = (extra: object = {}) => ({ balance: 0, waiting: [], days_after_delivery: 30, levels: LEVELS, level: 0, year_points: 0, to_next_level: 1000, ...extra });
const some = (extra: object = {}) => standing({ balance: 1200, waiting: [{ points: 300, usable_from: '2027-02-03' }, { points: 45 }], level: 1, year_points: 1545, to_next_level: 1455, ...extra });
const move = (id: number, kind = 'earned', points = 10, order_id?: string) => ({ id: String(id), at: '2026-12-28T23:30:00.000001Z', kind, points, ...(order_id && { order_id }) });

interface Server {
  /** Who the refresh cookie signs in; empty is nobody. */
  user: string;
  /** `null` is switched off, a number a refusal. */
  mine: object | null | number;
  /** The pages by cursor, a number is a refusal. */
  pages: Record<string, { items: object[]; next_cursor: string } | number>;
  /** An answer about the points waits for it. */
  held?: Promise<void>;
  calls: { url: string; method: string; body?: unknown }[];
}

let app: Awaited<ReturnType<typeof modules>>;

async function modules() {
  return { ...(await import('../src/live/routes')), ...(await import('../src/live/account/session')), ...(await import('../src/state/settings')) };
}

function serve(extra: Partial<Server> = {}) {
  const server: Server = { user: 'ann', mine: standing(), pages: { '': { items: [], next_cursor: '' } }, calls: [], ...extra };
  vi.stubGlobal('fetch', async (url: string, init: RequestInit = {}) => {
    const body = typeof init.body === 'string' ? (JSON.parse(init.body) as Record<string, unknown>) : undefined;
    server.calls.push({ url, method: init.method ?? 'GET', body });
    if (url === 'config.json') return json({ api_key: 'browser-key' });
    if (url === '/accounts/session/logout') {
      server.user = '';
      return new Response(null, { status: 204 });
    }
    if (url.startsWith('/accounts/session/')) return server.user ? json({ user_id: server.user, token: `t-${server.user}`, access_expires_in_secs: 900 }) : refuseAt(url, 401);
    if (url === '/loyalty/mine') {
      const { mine } = server;
      await server.held;
      return typeof mine === 'number' ? refuse(mine) : json({ standing: mine });
    }
    if (url === '/loyalty/mine/history') {
      const page = server.pages[body!.cursor as string] ?? 400;
      return typeof page === 'number' ? refuse(page) : json(page);
    }
    return refuse(404, 'unknown operation');
  });
  return server;
}

async function open(lang: 'en' | 'pl' = 'en', path = '/account/loyalty') {
  vi.resetModules();
  app = await modules();
  app.useSettings.setState({ lang });
  render(<RouterProvider router={createMemoryRouter(app.routes, { initialEntries: [path] })} />);
}

const press = (name: string) => act(async () => void fireEvent.click(screen.getByRole('button', { name })));
const appears = () => act(async () => void document.dispatchEvent(new Event('visibilitychange')));
const entry = (name = 'Points and levels') => screen.queryByRole('link', { name });
const asked = (server: Server, url: string) => server.calls.filter((call) => call.url === url);
const texts = (list: HTMLElement) => within(list).getAllByRole('listitem').map((row) => row.textContent);

afterEach(() => {
  cleanup();
  app.session.close();
  vi.unstubAllGlobals();
  localStorage.clear();
  sessionStorage.clear();
});

describe('when there is nothing to say', () => {
  it.each([
    ['switched off', null],
    ['an older server', 404],
    ['a key without the calls', 403],
  ])('%s: no entry and no such page', async (_name, mine) => {
    const server = serve({ mine });
    await open();
    await screen.findByText('My orders');
    await waitFor(() => expect(screen.queryByLabelText('Loading your points…')).toBeNull());
    expect(screen.queryByRole('heading', { name: 'Points and levels' })).toBeNull();
    expect(screen.queryByText('No points yet')).toBeNull();
    expect(entry()).toBeNull();
    expect(asked(server, '/loyalty/mine/history')).toEqual([]);
  });

  it.each([[503], [500]])('a server that is away (%i) is told as away, not as no points', async (status) => {
    const server = serve({ mine: status });
    await open();
    await screen.findByRole('button', { name: 'Try again' });
    expect(entry()).toBeNull();
    expect(screen.queryByText('No points yet')).toBeNull();
    server.mine = some();
    await press('Try again');
    await screen.findByText('1,200');
    expect(entry()).toBeTruthy();
  });

  it('an answer that is no standing is no answer', async () => {
    serve({ mine: standing({ level: 7 }) });
    await open();
    await screen.findByRole('button', { name: 'Try again' });
    expect(entry()).toBeNull();
  });

  it('a later read without an answer keeps what was known and says so, and one that says "off" takes it away', async () => {
    const server = serve({ mine: some() });
    await open();
    await screen.findByText('1,200');
    server.mine = 503;
    await appears();
    await screen.findByText(/could not check your points again/);
    expect(screen.getByText('1,200')).toBeTruthy();
    server.mine = null;
    await appears();
    await waitFor(() => expect(entry()).toBeNull());
    expect(screen.queryByText('1,200')).toBeNull();
  });
});

describe('the points', () => {
  it('none yet', async () => {
    serve();
    await open();
    await screen.findByText('No points yet');
    expect(entry()).toBeTruthy();
    expect(screen.getByText('No points wait now.')).toBeTruthy();
    expect(screen.getByText('Missing to the level Journeyman: 1,000')).toBeTruthy();
  });

  it('shows what can be used, what waits and until when, and the levels with their rates', async () => {
    serve({ mine: some() });
    await open();
    await screen.findByText('1,200');
    expect(texts(screen.getByRole('list', { name: 'Waiting points' }))).toEqual(['300 ptsfrom 3 February 2027', '45 ptsafter the delivery']);
    expect(screen.getByText(/once 30 days have passed after the day of its delivery/)).toBeTruthy();
    expect(screen.getByText('Missing to the level Master smith: 1,455')).toBeTruthy();
    expect(screen.getByRole('progressbar').getAttribute('aria-valuenow')).toBe('27');
    const levels = within(screen.getByRole('list', { name: 'Levels' }));
    for (const rate of ['1 pt for every 1 zł', '1.25 pts for every 1 zł', '1.5 pts for every 1 zł']) expect(levels.getByText(rate)).toBeTruthy();
    expect(levels.getByText('You are here').closest('li')!.textContent).toContain('Journeyman');
    expect(screen.queryByText(/More points were taken off/)).toBeNull();
  });

  it('below zero says why, and the highest level has no next one', async () => {
    serve({ mine: standing({ balance: -120, level: 2, year_points: 3100, to_next_level: undefined }) });
    await open();
    await screen.findByText('-120');
    expect(screen.getByText(/More points were taken off than you had to use/)).toBeTruthy();
    expect(screen.getByText('You are at the highest level.')).toBeTruthy();
  });

  it('speaks Polish', async () => {
    serve({ mine: some({ days_after_delivery: 2 }), pages: { '': { items: [move(1, 'taken_back', -5)], next_cursor: '' } } });
    await open('pl');
    await screen.findByText('Odjęte po zwrocie pieniędzy');
    expect(entry('Punkty i poziomy')).toBeTruthy();
    expect(texts(screen.getByRole('list', { name: 'Punkty, które czekają' }))).toEqual(['300 pktod 3 lutego 2027', '45 pktpo dostawie']);
    expect(screen.getByText('1,25 pkt za każdy 1 zł')).toBeTruthy();
    expect(screen.getByText(/gdy po dniu dostawy miną 2 dni\./)).toBeTruthy();
    expect(loyaltyText.pl.waitingLead(1)).toContain('minie 1 dzień.');
    expect(loyaltyText.pl.waitingLead(30)).toContain('minie 30 dni.');
    expect(loyaltyText.pl.waitingLead(0)).toContain('gdy zostanie dostarczone');
  });

  it('another person does not see them', async () => {
    const server = serve({ mine: some() });
    await open();
    await screen.findByText('1,200');
    await act(async () => void (await app.session.signOut()));
    await screen.findByLabelText('Password');
    server.user = 'bob';
    let release = () => {};
    server.held = new Promise((done) => (release = done));
    await act(async () => void (await app.session.retry()));
    expect(screen.queryByText('1,200')).toBeNull();
    expect(entry()).toBeNull();
    await act(async () => release());
  });
});

describe('the history', () => {
  it('has words for every kind, one for those it does not know, and a way to the order', async () => {
    const items = [move(8, 'gift_from_the_moon', 7), move(7, 'spending_returned', 500), move(6, 'spent', -500), move(5, 'correction', 50), move(4, 'given_back', 5), move(3, 'taken_back', -5, 'o 1'), move(2, 'earned', 1100, 'o 1')];
    serve({ mine: some(), pages: { '': { items, next_cursor: '' } } });
    await open();
    const list = await screen.findByRole('list', { name: 'What came and went, the newest first' });
    expect(texts(list)).toEqual([
      'A change of your points28 December 2026+7 pts',
      'Returned, because what they were used for was not made28 December 2026+500 pts',
      'Used28 December 2026-500 pts',
      'Corrected by the shop28 December 2026+50 pts',
      'Given back, because the refund was not made28 December 2026+5 pts',
      'Taken back after money was returned to you28 December 2026See the order-5 pts',
      'For an order28 December 2026See the order+1,100 pts',
    ]);
    expect(screen.getByRole('link', { name: 'See the order: For an order, 28 December 2026' }).getAttribute('href')).toBe('/orders/o%201');
  });

  it('comes in pages; one that fails is asked for again, and the last gives the focus to its first row', async () => {
    const server = serve({ mine: some(), pages: { '': { items: [move(3), move(2)], next_cursor: '2' }, 2: 503 } });
    await open();
    const more = await screen.findByRole('button', { name: 'Show more' });
    more.focus();
    await press('Show more');
    await screen.findByText('The older entries did not load');
    server.pages['2'] = { items: [move(1, 'correction', 9)], next_cursor: '' };
    await press('Show more');
    const row = (await screen.findByText('Corrected by the shop')).closest('li');
    expect(screen.queryByRole('button', { name: 'Show more' })).toBeNull();
    expect(document.activeElement).toBe(row);
    expect(asked(server, '/loyalty/mine/history').map(({ body }) => body)).toEqual([{ cursor: '', limit: 20 }, { cursor: '2', limit: 20 }, { cursor: '2', limit: 20 }]);
  });

  it('that did not load leaves the points, and is read again only when they changed', async () => {
    const server = serve({ mine: some(), pages: { '': 503 } });
    await open();
    await screen.findByText('The history of your points did not load');
    expect(screen.getByText('1,200')).toBeTruthy();
    await appears();
    expect(asked(server, '/loyalty/mine/history')).toHaveLength(1);
    server.pages[''] = { items: [move(1, 'correction', 1)], next_cursor: '' };
    server.mine = some({ balance: 1201 });
    await appears();
    await screen.findByText('Corrected by the shop');
    expect(asked(server, '/loyalty/mine/history')).toHaveLength(2);
  });

  it('that could not be read again beside a new balance says so, and is asked for on a press', async () => {
    const server = serve({ mine: some(), pages: { '': { items: [move(1, 'earned', 1)], next_cursor: '' } } });
    await open();
    await screen.findByText('+1 pt');
    server.mine = some({ balance: 1195 });
    server.pages[''] = 503;
    await appears();
    await screen.findByText('1,195');
    await screen.findByText(/What you see may be out of date/);
    expect(screen.getByText('+1 pt')).toBeTruthy();
    server.pages[''] = { items: [move(2, 'taken_back', -5), move(1, 'earned', 1)], next_cursor: '' };
    await press('Try again');
    await screen.findByText('-5 pts');
    expect(screen.queryByText(/What you see may be out of date/)).toBeNull();
  });

  it('that was empty and could not be read again says so too', async () => {
    const server = serve();
    await open();
    await screen.findByText('No points yet');
    server.mine = some();
    server.pages[''] = 503;
    await appears();
    await screen.findByText(/What you see may be out of date/);
  });
});

it.each(['America/Los_Angeles', 'Pacific/Auckland'])('names the day of the server in %s', (zone) => {
  const before = process.env.TZ;
  process.env.TZ = zone;
  try {
    // The zone has to hold, or the rest proves nothing.
    expect(new Date('2027-02-03T00:00:00Z').getDate() !== 3 || new Date('2027-02-03T23:30:00Z').getDate() !== 3).toBe(true);
    expect(serverDay('2027-02-03', 'en-GB')).toBe('3 February 2027');
    expect(serverDay('2027-02-03T23:30:00.000001Z', 'pl-PL')).toBe('3 lutego 2027');
  } finally {
    if (before === undefined) delete process.env.TZ;
    else process.env.TZ = before;
  }
});

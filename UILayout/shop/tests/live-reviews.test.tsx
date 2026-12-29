import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { createMemoryRouter, RouterProvider } from 'react-router';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { Session } from '../src/live/account/session';
import { family, json, refuse } from './live-fixtures';

type Body = Record<string, unknown>;

const review = (id: string, more: Body = {}) => ({
  id,
  product_id: 'a',
  stars: 4,
  text: 'Holds an edge.\nSecond line.',
  signature: `Sig ${id}`,
  language: 'en',
  sent_at: '2026-12-01T10:00:00Z',
  verified: true,
  ...more,
});

const totals = (more: Body = {}) => ({ count: 2, average_hundredths: 450, stars_1: 0, stars_2: 0, stars_3: 0, stars_4: 1, stars_5: 1, ...more });

const version = (more: Body = {}) => ({ version: 1, stars: 5, text: 'Mine', signature: 'Ann', language: 'en', sent_at: '2026-12-02T10:00:00Z', ...more });
const mine = (more: Body = {}) => ({ product_id: 'a', hidden: false, verified: true, ...more });
const waiting = (content: Body = {}) => ({ state: 'waiting', content: version(content) });

const order = (more: Body = {}) => ({
  id: 'o1',
  number: 'N-o1',
  state: 'fulfilled',
  currency: 'EUR',
  total: 2000,
  lines: [
    { index: 0, product_id: 'a', title: 'Knife', quantity: 1, unit_price: 1500 },
    { index: 1, product_id: 'z', title: 'Old sheath', quantity: 1, unit_price: 500 },
  ],
  attention: [],
  created_at: '2026-12-01T10:00:00Z',
  ...more,
});

function shop(init: { signedIn?: boolean; mine?: Body | null; pages?: Body; order?: Body; onSale?: string[] } = {}) {
  const server = {
    /** Keyed by sort and cursor; absent: the operation is not there. */
    pages: init.pages ?? ({ 'newest ': { totals: totals(), items: [review('r1', { reply: 'Thank you.' }), review('r2', { stars: 5, product_id: 'b', verified: false })], next_cursor: '' } } as Body),
    mine: { a: init.mine ?? null } as Record<string, Body | null>,
    listStatus: undefined as number | undefined,
    /** The status the next call of a kind answers instead; 0 is a lost answer. */
    fail: {} as { mine?: number; save?: number; delete?: number },
    words: '',
    /** A save is carried out and its answer lost. */
    loseSave: false,
    hold: undefined as Promise<unknown> | undefined,
    calls: [] as { route: string; body: Body }[],
    made: (route: string) => server.calls.filter((call) => call.route === route),
  };
  const refusal = (kind: 'mine' | 'save' | 'delete') => {
    const status = server.fail[kind];
    if (status === undefined) return undefined;
    delete server.fail[kind];
    if (status === 0) throw new TypeError('network');
    return refuse(status, server.words);
  };
  vi.stubGlobal('fetch', async (url: string, request: RequestInit = {}) => {
    if (url === 'config.json') return json({ api_key: 'browser-key' });
    if (url.startsWith('/accounts/session/')) return init.signedIn === false ? json({}, 401) : json({ user_id: 'ann', token: 'access' });
    if (url === '/accounts/me') return json({ identities: [{ provider: 'password', subject: 'ann' }] });
    const method = request.method ?? 'GET';
    const body = request.body ? (JSON.parse(request.body as string) as Body) : {};
    server.calls.push({ route: `${method} ${url}`, body });
    if (url === '/store/families/a' || url === '/store/families/b') return json(family('f', [{ id: 'a', axes: { size: '1' } }, { id: 'b', axes: { size: '2' } }]));
    if (url === '/store/orders/o1') return json(order(init.order));
    if (url === '/store/products/check') return json((init.onSale ?? ['a']).map((product_id) => ({ product_id, price: 1500, currency: 'EUR', on_sale: true, available: 3 })));
    const listed = /^\/opinions\/products\/([ab])\/list$/.exec(url);
    if (listed) {
      if (server.listStatus) return refuse(server.listStatus);
      const page = server.pages[`${body.sort} ${body.cursor}`];
      return page ? json(page) : refuse(404);
    }
    const own = /^\/opinions\/products\/([abz])\/mine$/.exec(url);
    if (own) {
      const id = own[1]!;
      if (method === 'GET') return refusal('mine') ?? json(server.mine[id] ?? null);
      if (method === 'DELETE') {
        const refused = refusal('delete');
        if (refused) return refused;
        server.mine[id] = null;
        return new Response(null, { status: 204 });
      }
      await server.hold;
      const refused = refusal('save');
      if (refused) return refused;
      const draft = body.review as Body;
      const content = version({ ...draft, version: 2 });
      server.mine[id] = mine({ ...server.mine[id], sent: { state: 'waiting', content } });
      if (server.loseSave) throw new TypeError('network');
      return json({ state: 'waiting', content });
    }
    return refuse(404);
  });
  return server;
}

const tabs: Session[] = [];
async function open(path = '/product/a', lang: 'en' | 'pl' = 'en') {
  vi.resetModules();
  const { routes } = await import('../src/live/routes');
  const { session } = await import('../src/live/account/session');
  const { useSettings } = await import('../src/state/settings');
  useSettings.setState({ lang });
  tabs.push(session);
  const router = createMemoryRouter(routes, { initialEntries: [path] });
  render(<RouterProvider router={router} />);
  return router;
}

const section = () => screen.findByRole('region', { name: 'Reviews' });
const press = (name: string | RegExp) => fireEvent.click(screen.getByRole('button', { name }));
const value = (label: string) => screen.getByLabelText<HTMLInputElement>(label).value;
const saves = (server: ReturnType<typeof shop>, id = 'a') => server.made(`PUT /opinions/products/${id}/mine`);

async function fill() {
  fireEvent.click(await screen.findByRole('button', { name: 'Write a review' }));
  fireEvent.click(screen.getByRole('radio', { name: '5 stars' }));
  fireEvent.change(screen.getByLabelText('Your words'), { target: { value: 'Great.\nReally.' } });
  fireEvent.change(screen.getByLabelText('Signature'), { target: { value: 'Ann' } });
}

beforeEach(() => localStorage.clear());
afterEach(() => {
  cleanup();
  for (const t of tabs.splice(0)) t.close();
  vi.unstubAllGlobals();
});

describe('the public reviews', () => {
  it('shows the average, the counts, the reply, the variant and the rules', async () => {
    shop({ signedIn: false });
    await open();
    const shown = await section();
    await within(shown).findByText('Sig r1');
    expect(within(shown).getByRole('img', { name: 'Average 4.5 out of 5, 2 reviews' })).toBeTruthy();
    expect(shown.textContent).toContain('5 stars: 1 review, 50 percent');
    expect(shown.textContent).toContain('The shop reads each review before showing it, good and bad alike');
    expect(shown.textContent).toContain('Thank you.');
    expect(shown.textContent).toContain('Variant: 2 en');
    expect(within(shown).getAllByText('Verified purchase')).toHaveLength(1);
    const text = within(shown).getAllByText(/Holds an edge/)[0]!;
    expect(text.textContent).toBe('Holds an edge.\nSecond line.');
    expect(text.className).toContain('whitespace-pre-line');
    expect(text.className).toContain('wrap-anywhere');
    expect(within(shown).getByRole('link', { name: 'Sign in to write a review' })).toBeTruthy();
    // The file's first test also loads the app, which can pass the default limit beside the other files.
  }, 20_000);

  it('says in Polish how many reviews there are', async () => {
    shop({ signedIn: false, pages: { 'newest ': { totals: totals({ count: 22 }), items: [], next_cursor: '' } } });
    await open('/product/a', 'pl');
    const average = await screen.findByRole('img', { name: 'Średnia 4,5 na 5, 22 opinie' });
    expect(average.textContent).toBe('4,5 (22)');
  });

  it('reads further pages once each and starts over for another order', async () => {
    const server = shop({
      signedIn: false,
      pages: {
        'newest ': { totals: totals(), items: [review('r1')], next_cursor: 'c1' },
        'newest c1': { totals: totals(), items: [review('r1'), review('r2')], next_cursor: '' },
        'lowest ': { totals: totals(), items: [review('r9')], next_cursor: '' },
      },
    });
    await open();
    fireEvent.click(await screen.findByRole('button', { name: 'Show more reviews' }));
    await screen.findByText('Sig r2');
    expect(screen.getAllByText('Sig r1')).toHaveLength(1);
    fireEvent.change(screen.getByLabelText('Sort reviews'), { target: { value: 'lowest' } });
    await screen.findByText('Sig r9');
    expect(screen.queryByText('Sig r1')).toBeNull();
    expect(server.made('POST /opinions/products/a/list').map((call) => call.body.sort)).toEqual(['newest', 'newest', 'lowest']);
  });

  it('keeps the list when another variant is chosen', async () => {
    const server = shop({ signedIn: false });
    const router = await open();
    await screen.findByText('Sig r1');
    await act(() => router.navigate('/product/b'));
    expect(screen.getByText('Sig r1')).toBeTruthy();
    expect(server.calls.filter((call) => /^POST \/opinions\/.*\/list$/.test(call.route))).toHaveLength(1);
  });

  it('never tells a failed read as no reviews, and reads again', async () => {
    const server = shop({ signedIn: false });
    server.listStatus = 503;
    await open();
    expect(await screen.findByText('The reviews could not be read')).toBeTruthy();
    expect(screen.queryByText('No reviews yet')).toBeNull();
    server.listStatus = undefined;
    press(/try again|retry/i);
    await screen.findByText('Sig r1');
  });

  it('shows no rows of another order after a failed change of order, and reads again', async () => {
    const server = shop({
      signedIn: false,
      pages: {
        'newest ': { totals: totals(), items: [review('r1')], next_cursor: 'c1' },
        'lowest ': { totals: totals(), items: [review('r9')], next_cursor: '' },
      },
    });
    await open();
    await screen.findByText('Sig r1');
    server.listStatus = 503;
    fireEvent.change(screen.getByLabelText('Sort reviews'), { target: { value: 'lowest' } });
    await screen.findByText('The reviews could not be read');
    expect(screen.queryByText('Sig r1')).toBeNull();
    expect(screen.queryByRole('button', { name: 'Show more reviews' })).toBeNull();
    server.listStatus = undefined;
    press(/try again|retry/i);
    await screen.findByText('Sig r9');
  });

  it('offers a retry when the read after a deletion fails, though there are more pages', async () => {
    const server = shop({ mine: mine({ published: version() }), pages: { 'newest ': { totals: totals(), items: [review('r1')], next_cursor: 'c1' } } });
    await open();
    await screen.findByText('Sig r1');
    await screen.findByRole('article', { name: 'Your review' });
    server.listStatus = 503;
    press('Delete my review');
    press('Yes, delete it');
    await screen.findByText('The reviews could not be read');
    expect(screen.getByRole('button', { name: /try again|retry/i })).toBeTruthy();
  });

  it('is absent where the server has no such operation', async () => {
    const server = shop({ signedIn: false, pages: {} });
    await open();
    await waitFor(() => expect(server.made('POST /opinions/products/a/list')).toHaveLength(1));
    await waitFor(() => expect(screen.queryByRole('region', { name: 'Reviews' })).toBeNull());
  });
});

describe('writing a review', () => {
  it('sends it once however often pressed, and shows it waiting', async () => {
    const server = shop();
    await open();
    await fill();
    let release!: () => void;
    server.hold = new Promise<void>((resolve) => (release = resolve));
    press('Send the review');
    press('Send the review');
    await act(async () => release());
    const shown = await screen.findByRole('article', { name: 'Your review' });
    expect(saves(server)).toHaveLength(1);
    expect(saves(server)[0]!.body).toEqual({ review: { stars: 5, text: 'Great.\nReally.', signature: 'Ann', language: 'en' } });
    expect(shown.textContent).toContain('Waiting: the shop reads it before it shows');
    expect(screen.queryByRole('form')).toBeNull();
  });

  it('asks for stars and a signature before sending', async () => {
    const server = shop();
    await open();
    fireEvent.click(await screen.findByRole('button', { name: 'Write a review' }));
    press('Send the review');
    expect(screen.getByText('Choose the stars.')).toBeTruthy();
    expect(screen.getByText('Sign your review.')).toBeTruthy();
    expect(saves(server)).toHaveLength(0);
  });

  it.each([
    [403, '', 'delivered to you and not refunded'],
    [409, '', 'too many times today'],
    [503, '', 'Nothing was saved'],
    [400, 'text must not contain a link, a web address or an email address', 'Links, web addresses'],
    [400, 'text must not contain control or invisible characters', 'a character that cannot be seen'],
    [0, '', 'If your review arrived'],
  ])('keeps what was typed after a %i answer %s', async (status, words, told) => {
    const server = shop();
    await open();
    await fill();
    server.fail.save = status;
    server.words = words;
    press('Send the review');
    expect(await screen.findByText(new RegExp(told))).toBeTruthy();
    await act(() => new Promise((resolve) => setTimeout(resolve, 20)));
    expect(value('Your words')).toBe('Great.\nReally.');
    expect(value('Signature')).toBe('Ann');
    expect(screen.getByRole<HTMLInputElement>('radio', { name: '5 stars' }).checked).toBe(true);
  });

  it('takes a lost answer for saved once the review holds what was sent', async () => {
    const server = shop();
    server.loseSave = true;
    await open();
    await fill();
    press('Send the review');
    const shown = await screen.findByRole('article', { name: 'Your review' });
    expect(shown.textContent).toContain('Waiting');
    await waitFor(() => expect(screen.queryByRole('form')).toBeNull());
    expect(saves(server)).toHaveLength(1);
  });

  it('says that the read after a lost save failed too', async () => {
    const server = shop();
    await open();
    await fill();
    server.fail.save = 0;
    server.fail.mine = 0;
    press('Send the review');
    expect(await screen.findByText('Your review did not load')).toBeTruthy();
    press(/try again|retry/i);
    await waitFor(() => expect(screen.queryByText('Your review did not load')).toBeNull());
    expect(value('Your words')).toBe('Great.\nReally.');
  });

  it('keeps what was typed after a lost answer, once the sent version is read', async () => {
    const server = shop();
    server.loseSave = true;
    await open();
    await fill();
    server.fail.mine = 0;
    press('Send the review');
    await screen.findByText('Your review did not load');
    fireEvent.change(screen.getByLabelText('Your words'), { target: { value: 'More to say' } });
    press(/try again|retry/i);
    await screen.findByRole('article', { name: 'Your review' });
    await waitFor(() => expect(screen.queryByText(/If your review arrived/)).toBeNull());
    expect(value('Your words')).toBe('More to say');
  });

  it('forgets the draft of a save that finishes after the page is left', async () => {
    const server = shop();
    const router = await open();
    await fill();
    let release!: () => void;
    server.hold = new Promise<void>((resolve) => (release = resolve));
    press('Send the review');
    await act(() => router.navigate('/product/b'));
    await act(async () => release());
    await act(() => new Promise((resolve) => setTimeout(resolve, 20)));
    await act(() => router.navigate('/product/a'));
    await screen.findByRole('article', { name: 'Your review' });
    expect(screen.queryByRole('form')).toBeNull();
  });

  it('keeps the typed text while another variant is looked at', async () => {
    shop();
    const router = await open();
    await fill();
    await act(() => router.navigate('/product/b'));
    await screen.findByRole('button', { name: 'Write a review' });
    await act(() => router.navigate('/product/a'));
    await screen.findByLabelText('Your words');
    expect(value('Your words')).toBe('Great.\nReally.');
  });
});

describe('my review', () => {
  it.each([
    [null, 'Write a review'],
    [mine({ published: version() }), 'Change my review'],
  ])('heads the form on the product page without the name (%#)', async (answer, title) => {
    shop({ mine: answer });
    await open();
    fireEvent.click(await screen.findByRole('button', { name: title }));
    expect(within(screen.getByRole('form', { name: title })).getByRole('heading', { name: title })).toBeTruthy();
  });

  it.each([
    [mine({ sent: { state: 'rejected', reason: 'Names a courier', content: version() } }), ['Not published', 'Reason: Names a courier']],
    [mine({ published: version(), hidden: true, hidden_reason: 'Rude words' }), ['Hidden by the shop', 'Reason: Rude words']],
    [mine({ published: version({ text: 'Older' }), sent: waiting({ version: 2, text: 'Newer' }) }), ['Waiting', 'Newer', 'Visitors still see', 'Older']],
    [mine({ published: version(), reply: 'We are glad' }), ['Published', 'We are glad']],
  ])('tells its state', async (answer, told) => {
    shop({ mine: answer });
    await open();
    const shown = await screen.findByRole('article', { name: 'Your review' });
    for (const words of told) expect(shown.textContent).toContain(words);
  });

  it.each([
    ['waiting', undefined, 'Your newer version is waiting'],
    ['rejected', 'Names a courier', 'Your newer version was not accepted'],
  ])('tells of a hidden review that the newer version is %s', async (state, reason, told) => {
    shop({ mine: mine({ published: version(), hidden: true, hidden_reason: 'Rude words', sent: { state, ...(reason && { reason }), content: version({ version: 2 }) } }) });
    await open();
    const shown = await screen.findByRole('article', { name: 'Your review' });
    expect(shown.textContent).toContain('Hidden by the shop');
    expect(shown.textContent).toContain('Reason: Rude words');
    expect(shown.textContent).toContain(told);
    if (reason) expect(shown.textContent).toContain('Reason: Names a courier');
  });

  it.each([
    [undefined, 'Your newer version is waiting'],
    [403, 'delivered to you and not refunded'],
  ])('lets the server decide on a change after a refund (%s)', async (status, told) => {
    const server = shop({ mine: mine({ published: version(), hidden: true, verified: false }) });
    await open();
    const shown = await screen.findByRole('article', { name: 'Your review' });
    expect(shown.textContent).toContain('This purchase was refunded.');
    server.fail.save = status;
    press('Change my review');
    press('Send the review');
    await waitFor(() => expect(document.body.textContent).toContain(told));
    expect(saves(server)).toHaveLength(1);
  });

  it('deletes a review', async () => {
    const server = shop({ mine: mine({ published: version() }) });
    await open();
    await screen.findByRole('article', { name: 'Your review' });
    press('Delete my review');
    press('Yes, delete it');
    await waitFor(() => expect(screen.queryByRole('article', { name: 'Your review' })).toBeNull());
    expect(server.made('DELETE /opinions/products/a/mine')).toHaveLength(1);
    await waitFor(() => expect(server.made('POST /opinions/products/a/list')).toHaveLength(2));
  });

  it('keeps the review and says so when the deletion got no answer', async () => {
    const server = shop({ mine: mine({ published: version() }) });
    await open();
    await screen.findByRole('article', { name: 'Your review' });
    server.fail.delete = 0;
    press('Delete my review');
    press('Yes, delete it');
    expect(await screen.findByText(/No answer that the review was deleted/)).toBeTruthy();
    expect(screen.getByRole('article', { name: 'Your review' })).toBeTruthy();
  });

  it('does not tell a refused deletion as no answer', async () => {
    const server = shop({ mine: mine({ published: version() }) });
    await open();
    await screen.findByRole('article', { name: 'Your review' });
    server.fail.delete = 403;
    press('Delete my review');
    press('Yes, delete it');
    expect(await screen.findByText('The shop did not delete the review.')).toBeTruthy();
    expect(screen.queryByText(/No answer/)).toBeNull();
  });

  it('starts a change from the newest version', async () => {
    const server = shop({ mine: mine({ sent: waiting({ text: 'Typed before' }) }) });
    await open();
    fireEvent.click(await screen.findByRole('button', { name: 'Change my review' }));
    expect(value('Your words')).toBe('Typed before');
    press('Send the review');
    await waitFor(() => expect(saves(server)).toHaveLength(1));
  });
});

describe('a delivered order', () => {
  it('writes for what is still sold and offers nothing for what is not', async () => {
    const server = shop();
    await open('/orders/o1');
    fireEvent.click(await screen.findByRole('button', { name: 'Write a review of Knife' }));
    expect(screen.getByRole('form', { name: 'Write a review of Knife' })).toBeTruthy();
    expect(screen.queryByRole('button', { name: 'Write a review of Old sheath' })).toBeNull();
    expect(server.made('GET /opinions/products/z/mine')).toHaveLength(1);
  });

  const two = {
    onSale: ['a', 'b'],
    order: {
      lines: [
        { index: 0, product_id: 'a', title: 'Knife', quantity: 1, unit_price: 1500 },
        { index: 1, product_id: 'b', title: 'Sheath', quantity: 1, unit_price: 500 },
      ],
    },
  };

  it.each([
    ['en', 'Write a review of Knife', 'Write a review of Sheath', 'Change my review', 'Change my review of Knife'],
    ['pl', 'Napisz opinię o: Knife', 'Napisz opinię o: Sheath', 'Zmień moją opinię', 'Zmień moją opinię o: Knife'],
  ] as const)('heads each open form with its product (%s)', async (lang, first, second, change, changing) => {
    const server = shop(two);
    server.mine.a = mine({ published: version() });
    await open('/orders/o1', lang);
    fireEvent.click(await screen.findByRole('button', { name: change }));
    fireEvent.click(await screen.findByRole('button', { name: second }));
    for (const title of [changing, second]) {
      const form = screen.getByRole('form', { name: title });
      expect(within(form).getByRole('heading', { name: title })).toBeTruthy();
    }
    expect(screen.queryByRole('form', { name: first })).toBeNull();
    server.mine.a = null;
    cleanup();
    await open('/orders/o1', lang);
    fireEvent.click(await screen.findByRole('button', { name: first }));
    expect(within(screen.getByRole('form', { name: first })).getByRole('heading', { name: first })).toBeTruthy();
  });

  it('shows the review of a product no longer sold', async () => {
    const server = shop();
    server.mine.z = mine({ product_id: 'z', published: version() });
    await open('/orders/o1');
    const shown = await screen.findByRole('article', { name: 'Your review of Old sheath' });
    expect(within(shown).queryByRole('button', { name: 'Change my review' })).toBeNull();
    expect(within(shown).getByRole('button', { name: 'Delete my review' })).toBeTruthy();
  });
});

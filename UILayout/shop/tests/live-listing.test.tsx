import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { createMemoryRouter, RouterProvider } from 'react-router';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { routes } from '../src/live/routes';
import { TYPING_PAUSE_MS } from '../src/live/SearchBox';
import { useSettings } from '../src/state/settings';
import { card, facets, json, serve } from './live-fixtures';

afterEach(() => {
  cleanup();
  vi.useRealTimers();
  vi.unstubAllGlobals();
  useSettings.setState({ lang: 'en' });
});

const open = (path: string) => {
  const router = createMemoryRouter(routes, { initialEntries: [path] });
  render(<RouterProvider router={router} />);
  return router;
};
const woods = facets({
  total: 2,
  categories: [{ source: 'fake', reference: 'knives', name: { en: 'Knives' }, families: 2 }],
  axes: [{ axis: 'wood', label: { en: 'Handle wood' }, values: [{ value: 'oak', label: { en: 'Oak' }, families: 2 }, { value: 'ash', label: { en: 'Ash' }, families: 1 }] }],
  prices: [{ currency: 'EUR', min: 1000, max: 9000 }],
});
const page = (ids: string[], extra: object = {}) => json({ items: ids.map((id) => card(id)), next_cursor: '', facets: woods, ...extra });
const names = () => screen.queryAllByRole('article').map((a) => within(a).getByRole('heading').textContent);
const shows = (...ids: string[]) => waitFor(() => expect(names()).toEqual(ids.map((id) => `Name ${id}`)));
const bodies = (calls: { url: string; init: RequestInit }[]) => calls.filter((c) => c.url === '/store/families/list').map((c) => JSON.parse(c.init.body as string) as Record<string, unknown>);
const search = () => screen.getByRole<HTMLInputElement>('searchbox', { name: 'Search products' });
const click = (role: 'radio' | 'button' | 'checkbox', name: string | RegExp) => act(async () => fireEvent.click(screen.getAllByRole(role, { name })[0]!));
const type = (value: string) => act(async () => void fireEvent.change(search(), { target: { value } }));
const pause = () => act(() => vi.advanceTimersByTimeAsync(TYPING_PAUSE_MS));

describe('the filtered listing', () => {
  it('restores a copied address: the question asked, the controls, the chips and the card links', async () => {
    const calls = serve({ page: () => page(['a']) });
    open('/products?q=oak&a.wood=oak&cur=EUR&min=1050&stock=1&sort=price_desc');
    await shows('a');
    expect(bodies(calls)[0]).toEqual({
      cursor: '',
      limit: 24,
      facets: true,
      query: 'oak',
      sort: 'price_desc',
      filter: { currency: 'EUR', price_min: 1050, in_stock: true, axes: [{ axis: 'wood', values: ['oak'] }] },
    });
    expect(search().value).toBe('oak');
    expect(screen.getAllByRole<HTMLInputElement>('radio', { name: 'Oak (2)' })[0]!.checked).toBe(true);
    expect(screen.getByRole<HTMLInputElement>('textbox', { name: 'From' }).value).toBe('10.50');
    expect(screen.getByRole<HTMLSelectElement>('combobox', { name: 'Sort' }).value).toBe('price_desc');
    expect(screen.getByRole('button', { name: 'Remove filter: Handle wood: Oak' })).toBeTruthy();
    expect(screen.getByText('2 products').getAttribute('aria-live')).toBe('polite');
    expect(within(screen.getByRole('article')).getByRole('link').getAttribute('href')).toBe('/product/a?q=oak&a.wood=oak&cur=EUR&min=1050&stock=1&sort=price_desc');
  });

  it('asks without a crash when the address is garbage', async () => {
    const calls = serve({ page: () => page(['a']) });
    open('/products?cat=%E0%A4%A&min=1&sort=x&a.wood=&q=');
    await shows('a');
    expect(bodies(calls)).toEqual([{ cursor: '', limit: 24, facets: true }]);
  });

  it('undoes one filter on back', async () => {
    const calls = serve({ page: (_, body) => page(body.filter ? ['a'] : ['a', 'b']) });
    const router = open('/products');
    await shows('a', 'b');
    await click('radio', 'Oak (2)');
    await click('checkbox', /^In stock only/);
    await shows('a');
    await act(() => router.navigate(-1));
    expect(router.state.location.search).toBe('?a.wood=oak');
    await act(() => router.navigate(-1));
    await shows('a', 'b');
    expect(bodies(calls).at(-1)).not.toHaveProperty('filter');
  });

  it('waits for a pause in typing, and keeps what was typed in one history entry', async () => {
    const calls = serve({ page: () => page(['a']) });
    const router = open('/products?stock=1');
    await shows('a');
    vi.useFakeTimers();
    for (const value of ['o', 'oa', 'oak']) {
      await type(value);
      await act(() => vi.advanceTimersByTimeAsync(TYPING_PAUSE_MS - 1));
    }
    expect(bodies(calls)).toHaveLength(1);
    await pause();
    expect(router.state.location.search).toBe('?q=oak&stock=1');
    expect(router.state.historyAction).toBe('PUSH');
    await type('oak ');
    await pause();
    await type('oak k');
    await pause();
    expect(router.state.historyAction).toBe('REPLACE');
    expect(search().value).toBe('oak k');
    await act(() => router.navigate(-1));
    expect(router.state.location.search).toBe('?stock=1');
    expect(search().value).toBe('');
  });

  it('never lets an older answer replace a newer one', async () => {
    let late!: (response: Response) => void;
    serve({ page: (_, body) => (body.query === 'slow' ? new Promise<Response>((done) => (late = done)) : page(body.query ? ['new'] : ['a'])) });
    const router = open('/products');
    await shows('a');
    await act(() => router.navigate('/products?q=slow'));
    await act(() => router.navigate('/products?q=fast'));
    await shows('new');
    await act(async () => late(page(['old'])));
    expect(names()).toEqual(['Name new']);
  });

  it.each([429, 503])('keeps what is shown when a question is refused with %i, and retries it', async (status) => {
    let down = true;
    serve({ page: (_, body) => (body.query && down ? json({}, status) : page(body.query ? ['b'] : ['a'])) });
    const router = open('/products');
    await shows('a');
    await act(() => router.navigate('/products?q=oak'));
    expect(await screen.findByText('The list could not be updated')).toBeTruthy();
    expect(names()).toEqual(['Name a']);
    down = false;
    await click('button', 'Try again');
    await shows('b');
  });

  it('loads more without repeating a card or asking for facets again', async () => {
    const calls = serve({ page: (cursor) => (cursor === '' ? page(['a', 'b'], { next_cursor: 'c1' }) : json({ items: [card('b'), card('c')], next_cursor: '' })) });
    open('/products');
    await shows('a', 'b');
    await click('button', 'Show more');
    await shows('a', 'b', 'c');
    expect(bodies(calls)[1]).toEqual({ cursor: 'c1', limit: 24 });
    expect(screen.getAllByRole('radio', { name: 'Oak (2)' }).length).toBeGreaterThan(0);
    expect(screen.queryByRole('button', { name: 'Show more' })).toBeNull();
  });

  it('starts again from the first page when the cursor is refused', async () => {
    let first = 0;
    const calls = serve({ page: (cursor) => (cursor === '' ? page((first += 1) === 1 ? ['a'] : ['z'], { next_cursor: first === 1 ? 'old' : '' }) : json({}, 400)) });
    open('/products');
    await shows('a');
    await click('button', 'Show more');
    await shows('z');
    expect(bodies(calls).map((b) => b.cursor)).toEqual(['', 'old', '']);
  });

  it('does not ask again and again when the first page is refused', async () => {
    const calls = serve({ page: () => json({}, 400) });
    open('/products');
    expect(await screen.findByText('The list could not be updated')).toBeTruthy();
    await act(async () => {});
    expect(bodies(calls)).toHaveLength(1);
  });

  it('offers the suggestion and clearing the filters when nothing matches', async () => {
    const nothing = (extra: object) => page([], { facets: facets({ total: 0 }), ...extra });
    const calls = serve({ page: (_, body) => (body.query === 'oka' ? nothing({ suggestion: 'oak' }) : body.query === 'oka kinfe' ? nothing({}) : page(['a'])) });
    const router = open('/products?q=oka&stock=1&sort=price_asc');
    expect(await screen.findByText('Nothing matches')).toBeTruthy();
    expect(screen.getByRole('button', { name: 'Clear filters' })).toBeTruthy();
    await act(async () => fireEvent.click(screen.getByRole('link', { name: 'oak' })));
    await shows('a');
    expect(router.state.location.search).toBe('?q=oak&sort=price_asc');
    expect(search().value).toBe('oak');
    expect(bodies(calls)).toHaveLength(2);
    // Without a suggestion there is still a way out.
    await act(() => router.navigate('/products?q=oka+kinfe'));
    expect(await screen.findByRole('button', { name: 'Clear search' })).toBeTruthy();
    expect(screen.queryByText(/Did you mean/)).toBeNull();
    await click('button', 'Clear search');
    await shows('a');
  });

  it('sends a typed price range in minor units, and says what it cannot read', async () => {
    const calls = serve({ page: () => page(['a']) });
    const router = open('/products');
    await shows('a');
    const field = (name: string) => screen.getAllByRole('textbox', { name })[0]!;
    fireEvent.change(field('From'), { target: { value: '12,5' } });
    fireEvent.change(field('To'), { target: { value: '12' } });
    await click('button', 'Apply price');
    expect(screen.getByText('The lower price is above the higher one.')).toBeTruthy();
    fireEvent.change(field('To'), { target: { value: '90.99' } });
    await click('button', 'Apply price');
    expect(router.state.location.search).toBe('?cur=EUR&min=1250&max=9099');
    expect(bodies(calls).at(-1)).toMatchObject({ filter: { currency: 'EUR', price_min: 1250, price_max: 9099 } });
  });
});

describe('the listing by stars', () => {
  const rated = (id: string, average: number, count = 2) => card(id, [{ id }], { rating: { count, average_hundredths: average } });
  const starred = facets({ total: 2, stars: [{ stars: 4, families: 1 }, { stars: 2, families: 2 }] });
  const items = (list: object[], extra: object = {}) => json({ items: list, next_cursor: '', facets: starred, ...extra });
  const sort = () => screen.getByRole<HTMLSelectElement>('combobox', { name: 'Sort' });
  const orders = () => [...sort().options].map((o) => o.value);

  it('shows the average and the count of a reviewed family, and nothing without a review', async () => {
    serve({ page: () => items([rated('a', 450), card('b'), rated('c', 0, 0)]) });
    open('/products');
    await shows('a', 'b', 'c');
    const [a, b, c] = screen.getAllByRole('article');
    const stars = within(a!).getByRole('img', { name: 'Average 4.5 out of 5, 2 reviews' });
    expect(stars.textContent).toBe('4.5 (2)');
    expect(within(b!).queryByRole('img', { name: /out of 5/ })).toBeNull();
    expect(within(c!).queryByRole('img', { name: /out of 5/ })).toBeNull();
    await act(async () => useSettings.setState({ lang: 'pl' }));
    expect(within(a!).getByRole('img', { name: 'Średnia 4,5 na 5, 2 opinie' }).textContent).toBe('4,5 (2)');
  });

  it('filters from a number of stars and orders by rating, both kept in the address', async () => {
    const calls = serve({ page: () => items([rated('a', 450)]) });
    const router = open('/products');
    await shows('a');
    await click('radio', '4 and up (1)');
    expect(router.state.location.search).toBe('?stars=4');
    expect(bodies(calls).at(-1)).toMatchObject({ filter: { stars_min: 4 } });
    await act(async () => void fireEvent.change(sort(), { target: { value: 'rating' } }));
    expect(router.state.location.search).toBe('?stars=4&sort=rating');
    expect(bodies(calls).at(-1)).toMatchObject({ filter: { stars_min: 4 }, sort: 'rating' });
    expect(screen.getByRole('button', { name: 'Filters (1)' })).toBeTruthy();
    await click('button', 'Remove filter: Rating: 4 and up');
    expect(router.state.location.search).toBe('?sort=rating');
    expect(bodies(calls).at(-1)).not.toHaveProperty('filter');
  });

  it('offers neither without the count of stars, and ignores stars that are none', async () => {
    const calls = serve({ page: () => page(['a']) });
    open('/products?stars=6');
    await shows('a');
    expect(bodies(calls)[0]).not.toHaveProperty('filter');
    expect(orders()).toEqual(['default', 'price_asc', 'price_desc']);
    expect(screen.queryByRole('group', { name: 'Rating' })).toBeNull();
  });

  it('falls back to the default order when an older server refuses the bookmarked rating', async () => {
    const calls = serve({ page: (_, body) => (body.sort === 'rating' ? json({}, 400) : page(['a'])) });
    const router = open('/products?stock=1&stars=4&sort=rating');
    await shows('a');
    expect(router.state.location.search).toBe('?stock=1');
    expect(router.state.historyAction).toBe('REPLACE');
    expect(sort().value).toBe('default');
    expect(screen.queryByText('The list could not be updated')).toBeNull();
    expect(bodies(calls)).toHaveLength(2);
  });

  it('drops the stars an older server did not filter by', async () => {
    serve({ page: () => page(['a']) });
    const router = open('/products?stars=4');
    await waitFor(() => expect(router.state.location.search).toBe(''));
    await shows('a');
    expect(screen.queryByRole('button', { name: /^Remove filter/ })).toBeNull();
  });

  it('keeps the stars and the order when no family of the question is rated', async () => {
    serve({ page: () => json({ items: [], next_cursor: '', facets: facets({ total: 0 }) }) });
    const router = open('/products?stars=4&sort=rating');
    expect(await screen.findByText('Nothing matches')).toBeTruthy();
    expect(router.state.location.search).toBe('?stars=4&sort=rating');
    expect(sort().value).toBe('rating');
    expect(screen.getByRole<HTMLInputElement>('radio', { name: '4 and up (0)' }).checked).toBe(true);
  });

  it('asks for the rating again after another question was refused', async () => {
    const calls = serve({ page: (_, body) => (body.query === 'bad' ? json({}, 400) : items([rated('a', 450)])) });
    const router = open('/products?q=bad');
    expect(await screen.findByText('The list could not be updated')).toBeTruthy();
    await act(() => router.navigate('/products?sort=rating'));
    await shows('a');
    expect(router.state.location.search).toBe('?sort=rating');
    expect(bodies(calls).at(-1)).toMatchObject({ sort: 'rating' });
  });
});

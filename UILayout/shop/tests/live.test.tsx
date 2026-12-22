import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { createMemoryRouter, RouterProvider } from 'react-router';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { getProduct, listProducts, MAX_PAGES, onSale, toProduct } from '../src/live/catalog';
import { priceSteps, refine, singleCurrency, summary } from '../src/live/refine';
import { routes } from '../src/live/routes';

const view = (id: string, price = 1000, currency = 'EUR', available = 2) => ({
  product: { id, source: 'fake', external_ref: id, kind: 'good', title: `Title ${id}`, description: 'About it' },
  offer: { price, price_source: 'fiat', currency, available_from: null, available_until: null, active: true },
  stock: { available },
});

const json = (body: unknown, status = 200) => new Response(JSON.stringify(body), { status });

/** A server with a config and a list that answers each cursor with `page`. */
function serve(page: (cursor: string) => Response | Promise<Response>, config: () => Response = () => json({ api_key: 'browser-key' })) {
  const calls: { url: string; init: RequestInit }[] = [];
  vi.stubGlobal('fetch', async (url: string, init: RequestInit) => {
    calls.push({ url, init });
    if (url === 'config.json') return config();
    return page((JSON.parse(init.body as string) as { cursor: string }).cursor);
  });
  return calls;
}

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

describe('the live catalogue', () => {
  it('maps a ProductView', () => {
    expect(toProduct(view('a', 1299, 'HUF', 0))).toEqual({ id: 'a', title: 'Title a', description: 'About it', price: 1299, currency: 'HUF', available: 0, active: true, availableFrom: undefined, availableUntil: undefined });
    for (const bad of [null, {}, view('a', 1.5), view('a', 1, 'zł'), { ...view('a'), stock: {} }]) expect(() => toProduct(bad)).toThrow('not a catalogue');
  });

  it('reads pages until next_cursor is empty, with the key and no bearer', async () => {
    const calls = serve((cursor) => json(cursor === '' ? { items: [view('a')], next_cursor: 'p2' } : { items: [view('b')], next_cursor: '' }));
    expect((await listProducts()).map((p) => p.id)).toEqual(['a', 'b']);
    expect(calls.map((c) => c.url)).toEqual(['config.json', '/store/products/list', '/store/products/list']);
    expect(calls[2]!.init).toMatchObject({ method: 'POST', body: '{"cursor":"p2","limit":100}', credentials: 'omit' });
    expect(calls[2]!.init.headers).toEqual({ 'Content-Type': 'application/json', 'X-Api-Key': 'browser-key' });
  });

  it('stops on a repeated cursor and at the page cap', async () => {
    serve(() => json({ items: [], next_cursor: 'same' }));
    await expect(listProducts()).rejects.toThrow('repeated');
    let page = 0;
    const calls = serve(() => json({ items: [], next_cursor: String((page += 1)) }));
    await expect(listProducts()).rejects.toThrow('longer than');
    expect(calls).toHaveLength(MAX_PAGES + 1);
  });

  it.each([
    [401, 'Unavailable'],
    [403, 'Unavailable'],
    [429, 'Unavailable'],
    [503, 'Unavailable'],
    [400, 'Invalid'],
    [404, 'NotFound'],
  ])('maps status %i to %s', async (status, kind) => {
    serve(() => json({}, status));
    await expect(listProducts()).rejects.toMatchObject({ kind });
  });

  it('is unavailable without a config, a key, a network or JSON', async () => {
    const ok = () => json({ items: [], next_cursor: '' });
    for (const config of [() => json({}, 404), () => json({}), () => json({ api_key: '' }), () => new Response('<html>')]) {
      serve(ok, config);
      await expect(listProducts()).rejects.toMatchObject({ kind: 'Unavailable' });
    }
    serve(() => Promise.reject(new TypeError('offline')));
    await expect(listProducts()).rejects.toMatchObject({ kind: 'Unavailable' });
  });
});

describe('price, stock and sort', () => {
  const products = [view('a', 3000), view('b', 1000, 'EUR', 0), view('c', 2000), view('d', 90000)].map(toProduct);
  const ids = (list: { id: string }[]) => list.map((p) => p.id).join('');

  it('filters and sorts the whole list', () => {
    expect(ids(refine(products, { stock: false, sort: 'default' }))).toBe('abcd');
    expect(ids(refine(products, { max: 2000, stock: false, sort: 'price_desc' }))).toBe('cb');
    expect(ids(refine(products, { stock: true, sort: 'price_asc' }))).toBe('cad');
    expect(priceSteps(products)).toEqual([1000, 2000, 3000]);
  });

  it('cuts a long description between characters', () => {
    const fire = String.fromCodePoint(0x1f525);
    expect(summary(`${'x'.repeat(139)}${fire} and more`)).toBe(`${'x'.repeat(139)}${fire}…`);
    expect(summary('short')).toBe('short');
  });

  it('compares no amounts across currencies', () => {
    const mixed = [view('a', 3000, 'PLN'), view('b', 100, 'PLN'), view('c', 2000, 'EUR')].map(toProduct);
    expect(singleCurrency(mixed)).toBeUndefined();
    expect(ids(refine(mixed, { max: 500, stock: false, sort: 'price_asc' }))).toBe('cba');
  });
});

describe('the listing page', () => {
  const open = () => render(<RouterProvider router={createMemoryRouter(routes, { initialEntries: ['/'] })} />);

  it('shows an error with a retry, then the products in their own currency', async () => {
    let down = true;
    serve(() => (down ? json({}, 503) : json({ items: [view('a', 1299000, 'HUF')], next_cursor: '' })));
    open();
    const retry = await screen.findByRole('button', { name: 'Try again' });
    expect(screen.queryByRole('article')).toBeNull();
    down = false;
    fireEvent.click(retry);
    expect(await screen.findByRole('heading', { name: 'Title a' })).toBeTruthy();
    expect(screen.getByText(/HUF\s12,990/)).toBeTruthy();
    expect(screen.getAllByRole('article')).toHaveLength(1);
  });

  it('says so when nothing is on sale', async () => {
    serve(() => json({ items: [], next_cursor: '' }));
    open();
    expect(await screen.findByText('Nothing on sale yet')).toBeTruthy();
  });
});

describe('on sale', () => {
  const now = Date.parse('2026-12-22T12:00:00Z');
  const product = (offer: object) => toProduct({ ...view('a'), offer: { ...view('a').offer, ...offer } });

  it.each([
    ['open on both sides', {}, true],
    ['inactive', { active: false }, false],
    ['before the window', { available_from: '2026-12-22T12:00:00.001000Z' }, false],
    ['from exactly now', { available_from: '2026-12-22T12:00:00.000000Z' }, true],
    ['until exactly now', { available_until: '2026-12-22T12:00:00.000000Z' }, false],
    ['until just after now', { available_until: '2026-12-22T12:00:00.001000Z' }, true],
    ['after the window', { available_until: '2026-12-22T11:00:00Z' }, false],
    ['an offset compared as an instant', { available_from: '2026-12-22T13:00:00+02:00' }, true],
    ['an unreadable start', { available_from: 'soon' }, false],
    ['an unreadable end', { available_until: '2099' }, false],
  ])('%s', (_name, offer, expected) => {
    expect(onSale(product(offer), now)).toBe(expected);
  });
});

describe('the product page', () => {
  /** Answers each `GET /store/products/{id}` with what the test put under that id. */
  function store(answers: Record<string, () => Response | Promise<Response>>) {
    vi.stubGlobal('fetch', async (url: string, init: RequestInit) => {
      if (url === 'config.json') return json({ api_key: 'browser-key' });
      expect(init.headers).toEqual({ 'X-Api-Key': 'browser-key' });
      return (answers[url.replace('/store/products/', '')] ?? (() => json({}, 404)))();
    });
  }
  const open = (path: string) => {
    const router = createMemoryRouter(routes, { initialEntries: [path] });
    render(<RouterProvider router={router} />);
    return router;
  };

  it('shows the product, names it in the document title and keeps the filters on the way back', async () => {
    document.title = 'KOVAN';
    store({ a: () => json({ ...view('a', 54900, 'PLN', 0), product: { ...view('a').product, description: 'One\n<b>two</b>' } }) });
    open('/product/a?sort=price_asc&stock=1');
    expect(await screen.findByRole('heading', { level: 1, name: 'Title a' })).toBeTruthy();
    expect(screen.getByText('Sold out')).toBeTruthy();
    expect(screen.getByText(/<b>two<\/b>/).textContent).toBe('One\n<b>two</b>');
    expect(document.title).toBe('Title a · KOVAN');
    expect(screen.getAllByRole('link', { name: 'All products' }).map((link) => link.getAttribute('href'))).toContain('/products?sort=price_asc&stock=1');
    expect(screen.queryByRole('button', { name: /cart|buy/i })).toBeNull();
  });

  it('says not on sale, which is not sold out', async () => {
    store({ a: () => json({ ...view('a', 1000, 'PLN', 0), offer: { ...view('a').offer, active: false } }) });
    open('/product/a');
    expect(await screen.findByText('Not on sale')).toBeTruthy();
    expect(screen.queryByText('Sold out')).toBeNull();
  });

  it('is a 404 for an unknown id and an error with a retry for a failure', async () => {
    store({});
    await expect(getProduct('nope')).rejects.toMatchObject({ kind: 'NotFound' });
    open('/product/nope');
    expect(await screen.findByText('No such product')).toBeTruthy();
    expect(screen.queryByRole('button', { name: 'Try again' })).toBeNull();
    cleanup();

    let down = true;
    store({ a: () => (down ? json({}, 503) : json(view('a'))) });
    open('/product/a');
    const retry = await screen.findByRole('button', { name: 'Try again' });
    down = false;
    fireEvent.click(retry);
    expect(await screen.findByRole('heading', { level: 1, name: 'Title a' })).toBeTruthy();
  });

  it('never shows the product it came from', async () => {
    let answerB: (response: Response) => void = () => undefined;
    store({ a: () => json(view('a')), b: () => new Promise<Response>((resolve) => (answerB = resolve)) });
    const router = open('/product/a');
    await screen.findByRole('heading', { level: 1, name: 'Title a' });
    await act(() => router.navigate('/product/b'));
    expect(screen.queryByText('Title a')).toBeNull();
    await act(async () => answerB(json(view('b'))));
    expect(await screen.findByRole('heading', { level: 1, name: 'Title b' })).toBeTruthy();
  });
});

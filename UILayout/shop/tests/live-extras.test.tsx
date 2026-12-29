import { act, cleanup, fireEvent, render, screen, within } from '@testing-library/react';
import { createMemoryRouter, RouterProvider } from 'react-router';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { addToCart, applyCheck, CART_KEY, extraOf, lineKey, parseCart, removeExtra, shareStock, takeFromCart, useCart } from '../src/live/cart';
import type { CartExtra, CartLine } from '../src/live/cart';
import { sameLines } from '../src/live/checkout/attempt';
import { quoteCart, useQuoting } from '../src/live/quote';
import { routes } from '../src/live/routes';
import { useSettings } from '../src/state/settings';
import { family, json, refuse } from './live-fixtures';

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  localStorage.clear();
  useCart.setState({ lines: [], code: undefined });
  useQuoting.setState({ offered: undefined });
  useSettings.setState({ lang: 'en' });
});

const engraving = (text: string): CartExtra => ({ key: 'engraving', text, names: { en: 'Engraving', pl: 'Grawer' }, price: 500, noReturn: true });
const wrap: CartExtra = { key: 'wrap', names: { en: 'Gift wrap', pl: 'Pakowanie' }, price: 200 };
const line = (id: string, extra: Partial<CartLine> = {}): CartLine => ({ productId: id, familyId: 'f', name: `Knife ${id}`, names: {}, axes: [], price: 1000, currency: 'EUR', source: 'fake', quantity: 1, ...extra });
const held = () => useCart.getState().lines.map((l) => [l.productId, l.extras?.map((e) => e.text ?? e.key).join('+') ?? '', l.quantity]);

const offered = [
  { key: 'wrap', names: { en: 'Gift wrap', pl: 'Pakowanie' }, description: { en: 'Paper and a ribbon', pl: 'Papier i wstążka' }, price: 200, currency: 'EUR', vat_rate_bp: 2300, product_ids: ['a', 'b'] },
  { key: 'engraving', names: { en: 'Engraving', pl: 'Grawer' }, description: {}, price: 500, currency: 'EUR', vat_rate_bp: 2300, text_max: 10, no_return: true, product_ids: ['a'] },
];

interface AskedLine {
  product_id: string;
  quantity: number;
  extras?: { key: string; text?: string }[];
}
interface Shop {
  /** Keys of offers switched off since. */
  off?: string[];
  /** The store is older than extras. */
  old?: boolean;
  /** The store has no quote. */
  bare?: boolean;
  available?: number;
}

/** A store with the two offers above; a product costs 10.00. */
function serve({ off = [], old = false, bare = false, available = 9 }: Shop = {}) {
  const calls: { url: string; body: unknown }[] = [];
  vi.stubGlobal('fetch', async (url: string, init: RequestInit) => {
    if (url === 'config.json') return json({ api_key: 'browser-key' });
    const body = init.body ? JSON.parse(init.body as string) : undefined;
    calls.push({ url, body });
    if (url === '/store/products/check') return json((body.product_ids as string[]).map((id) => ({ product_id: id, title: id, source: 'fake', price: 1000, currency: 'EUR', on_sale: true, available })));
    if (url === '/store/cart/quote' && !bare) {
      const lines = (body.lines as AskedLine[]).map(({ product_id, quantity, extras = [] }) => {
        const has = extras.filter(({ key }) => !old && !off.includes(key)).map(({ key }) => {
          const { names, price } = offered.find((one) => one.key === key)!;
          return { key, names, price, total: price * quantity };
        });
        const refused = extras.filter(({ key }) => !old && off.includes(key)).map(({ key }) => ({ key, reason: 'extra_not_offered' }));
        return { product_id, quantity, list_price: 1000, unit_price: 1000, list_total: 1000 * quantity, total: 1000 * quantity, ...(has.length > 0 && { extras: has }), ...(refused.length > 0 && { refused_extras: refused }) };
      });
      const goods = lines.reduce((sum, l) => sum + l.total, 0);
      const extras = lines.reduce((sum, l) => sum + (l.extras ?? []).reduce((n, e) => n + e.total, 0), 0);
      return json({ currency: 'EUR', lines, left_out: [], list_total: goods, taken_off: 0, products_total: goods, ...(extras > 0 && { extras_total: extras }), total: goods + extras });
    }
    if (url.startsWith('/store/families/')) return json(family('f', [{ id: 'a', available, axes: { size: '20' } }, { id: 'b', available, axes: { size: '30' } }], old ? {} : { extras: offered }));
    return refuse(404);
  });
  return calls;
}

function open(path: string) {
  const router = createMemoryRouter(routes, { initialEntries: [path] });
  render(<RouterProvider router={router} />);
  return router;
}
const main = () => within(screen.getByRole('main'));
const press = (name: string | RegExp) => act(async () => void fireEvent.click(main().getByRole('button', { name })));
const summary = () => screen.getByRole('region', { name: /Order summary|Podsumowanie/ }).textContent;

describe('extras in the stored cart', () => {
  it('makes two lines of two texts, adds up the same ones and shares the stock between them', () => {
    const put = (extras: CartExtra[] | undefined, quantity = 1) => addToCart({ ...line('a'), ...(extras && { extras }) }, quantity, 5);
    put([engraving('Ala'), wrap]);
    expect(put([engraving('Ola')])).toEqual({ kind: 'added', quantity: 2, capped: false });
    put(undefined);
    put([wrap, engraving('Ala')]);
    expect(held()).toEqual([['a', 'wrap+Ala', 2], ['a', 'Ola', 1], ['a', '', 1]]);
    expect(put([engraving('Ola')], 3)).toEqual({ kind: 'added', quantity: 5, capped: true });
    expect(put(undefined)).toEqual({ kind: 'full', quantity: 5 });
  });

  it('counts a text without the spaces around it, and an accent typed apart as its letter', () => {
    const offer = { key: 'engraving', names: {}, description: {}, price: 500, currency: 'EUR', textMax: 10, noReturn: true, productIds: ['a'] };
    const apart = 'Zoé'.normalize('NFD');
    expect([...apart]).toHaveLength(4);
    expect(lineKey({ productId: 'a', extras: [extraOf(offer, ` ${apart} `)] })).toBe(lineKey({ productId: 'a', extras: [extraOf(offer, 'Zoé'.normalize('NFC'))] }));
  });

  it('opens an old cart and keeps its code, and reads broken extras as an empty one', () => {
    const old = JSON.stringify({ version: 1, lines: [line('a', { quantity: 2 }), line('b')], code: 'TEN' });
    act(() => void window.dispatchEvent(new StorageEvent('storage', { key: CART_KEY, newValue: old })));
    expect(held()).toEqual([['a', '', 2], ['b', '', 1]]);
    expect(useCart.getState().code).toBe('TEN');
    addToCart({ ...line('a'), extras: [engraving('Ala')] }, 1, 9);
    expect(JSON.parse(localStorage.getItem(CART_KEY)!)).toMatchObject({ version: 2, code: 'TEN' });
    expect(parseCart(localStorage.getItem(CART_KEY))).toHaveLength(3);
    const stored = (...lines: unknown[]) => parseCart(JSON.stringify({ version: 2, lines }));
    expect(stored(line('a', { extras: [wrap, engraving('Ala')] }), line('a', { extras: [wrap] }))).toHaveLength(2);
    for (const extras of [[], [wrap, wrap], [{ ...wrap, price: -1 }], [{ key: 'wrap' }], 'wrap']) expect(stored({ ...line('a'), extras })).toEqual([]);
    expect(stored(line('a', { extras: [wrap, engraving('Ala')] }), line('a', { extras: [engraving('Ala'), wrap] }))).toEqual([]);
  });

  it('leaves every line of a product a piece while there is one', () => {
    const lines = [line('a', { quantity: 3 }), line('a', { quantity: 2, extras: [wrap] }), line('b')];
    const share = (stock: number) => shareStock(lines, (id) => (id === 'a' ? stock : undefined));
    expect([share(9), share(4), share(2), share(1), share(0)]).toEqual([[3, 2, undefined], [3, 1, undefined], [1, 1, undefined], [1, 0, undefined], [0, 0, undefined]]);
    useCart.setState({ lines });
    const lowered = applyCheck([{ productId: 'a', price: 1000, currency: 'EUR', onSale: true, available: 4 }]);
    expect(lowered).toEqual({ [lineKey(lines[1]!)]: 1 });
    expect(held()).toEqual([['a', '', 3], ['a', 'wrap', 1], ['b', '', 1]]);
  });

  it('joins the lines that are the same once an extra is off, and takes out only what an order bought', () => {
    useCart.setState({ lines: [line('a', { quantity: 2 }), line('a', { quantity: 3, extras: [wrap] }), line('a', { extras: [wrap, engraving('Ala')] })] });
    removeExtra(lineKey(useCart.getState().lines[2]!), 'engraving');
    expect(held()).toEqual([['a', '', 2], ['a', 'wrap', 4]]);
    takeFromCart([{ product_id: 'a', quantity: 3, extras: [{ key: 'wrap' }] }]);
    expect(held()).toEqual([['a', '', 2], ['a', 'wrap', 1]]);
  });
});

it('an order sent with another text, or without one, is not for the same lines', () => {
  const sent = (text?: string) => [{ product_id: 'a', quantity: 1, ...(text !== undefined && { extras: [{ key: 'engraving', text }] }) }];
  const attempt = { key: 'k', userId: 'ann', method: null, at: 0, lines: sent('Ala') };
  expect([sent('Ala'), sent('Ola'), sent()].map((lines) => sameLines(attempt, lines))).toEqual([true, false, false]);
});

it('a quote tells the pieces in a set by line, also of two lines of one product', async () => {
  const pieces = (quantity: number, set?: string) => [{ quantity, list_price: 1000, set_price: set ? 900 : 1000, unit_price: set ? 900 : 1000, ...(set && { set }) }];
  const quoted = (quantity: number, set?: string) => ({ product_id: 'a', quantity, list_price: 1000, unit_price: 1000, list_total: quantity * 1000, total: quantity * (set ? 900 : 1000), pieces: pieces(quantity, set) });
  vi.stubGlobal('fetch', async (url: string) =>
    url === 'config.json'
      ? json({ api_key: 'browser-key' })
      : json({ currency: 'EUR', lines: [quoted(1, 's'), { ...quoted(2), extras: [{ key: 'wrap', names: {}, price: 0, total: 0 }] }], left_out: [], list_total: 3000, taken_off: 0, products_total: 2900, total: 2900, sets: [{ id: 's', name: {}, percent: 10, times: 1, taken_off: 100 }] }),
  );
  const answer = await quoteCart([{ product_id: 'a', quantity: 1, price: 1000 }, { product_id: 'a', quantity: 2, price: 1000, extras: [{ key: 'wrap' }] }], 'EUR');
  const price = answer?.kind === 'price' ? answer.price : undefined;
  expect(price?.inSets).toEqual({ a: [{ quantity: 1, price: 900, percent: 10 }] });
  expect(price?.extras).toEqual({ [lineKey(line('a', { extras: [wrap] }))]: { had: [{ key: 'wrap', price: 0, total: 0 }], refused: [] } });
  expect(price?.extrasTotal).toBeUndefined();
});

describe('extras on the product page', () => {
  it('asks for the text, counts its characters and puts each text on a line of its own', async () => {
    const calls = serve();
    const router = open('/product/a');
    await screen.findByRole('checkbox', { name: /Engraving, \+€5\.00 a piece/ });
    expect(screen.getByRole('checkbox', { name: /Gift wrap, \+€2\.00 a piece/ })).toBeTruthy();
    expect(main().getByText(/comes back only when it is damaged, wrong or not as described/)).toBeTruthy();
    fireEvent.click(screen.getByRole('checkbox', { name: /Engraving/ }));
    await press('Add to cart');
    expect(main().getByText('Write the text, or take this extra off.')).toBeTruthy();
    expect(useCart.getState().lines).toEqual([]);
    const field = screen.getByLabelText<HTMLInputElement>('Text: Engraving');
    expect(document.activeElement).toBe(field);
    fireEvent.change(field, { target: { value: 'Ala' } });
    expect(main().getByText(/^7 characters left\./)).toBeTruthy();
    await press('Add to cart');
    await press('Add to cart');
    fireEvent.change(field, { target: { value: 'Ola i Ala 2026' } });
    expect(field.value).toBe('Ola i Ala ');
    await press('Add to cart');
    expect(held()).toEqual([['a', 'Ala', 2], ['a', 'Ola i Ala', 1]]);
    expect(router.state.location.pathname + router.state.location.search).toBe('/product/a');
    expect(calls.map(({ url }) => url).join(' ')).not.toContain('Ala');
  });

  it('offers a variant only its own extras, and an older store none', async () => {
    serve();
    open('/product/b');
    await screen.findByRole('checkbox', { name: /Gift wrap/ });
    expect(screen.queryByRole('checkbox', { name: /Engraving/ })).toBeNull();
    cleanup();
    serve({ old: true });
    open('/product/a');
    await screen.findByRole('button', { name: 'Add to cart' });
    expect(screen.queryByRole('checkbox')).toBeNull();
  });

  it('speaks Polish', async () => {
    useSettings.setState({ lang: 'pl' });
    serve();
    open('/product/a');
    fireEvent.click(await screen.findByRole('checkbox', { name: /Grawer, \+5,00\s€ za sztukę/ }));
    expect(screen.getByLabelText('Tekst: Grawer')).toBeTruthy();
    expect(main().getByText(/^Pozostało znaków: 10\./)).toBeTruthy();
  });
});

describe('extras in the cart', () => {
  const two = () => useCart.setState({ lines: [line('a', { quantity: 2, extras: [engraving('Ala')] }), line('a', { extras: [engraving('Ola'), wrap] })] });

  it('asks about each line with its texts and shows what the extras cost beside the products', async () => {
    two();
    const calls = serve();
    open('/cart');
    await main().findByText('€5.00 × 2 = €10.00');
    expect(calls.find(({ url }) => url === '/store/products/check')!.body).toEqual({ product_ids: ['a'] });
    expect(calls.find(({ url }) => url === '/store/cart/quote')!.body).toEqual({
      lines: [
        { product_id: 'a', quantity: 2, extras: [{ key: 'engraving', text: 'Ala' }] },
        { product_id: 'a', quantity: 1, extras: [{ key: 'engraving', text: 'Ola' }, { key: 'wrap' }] },
      ],
    });
    expect(main().getByText('Engraving: “Ala”')).toBeTruthy();
    expect(main().getByText('Engraving: “Ola”')).toBeTruthy();
    // 30.00 of products, 10.00 + 5.00 + 2.00 of extras.
    expect(summary()).toMatch(/Sum of products€30\.00.*Extras€17\.00.*Sum with extras€47\.00/);
    expect(main().getByRole('link', { name: 'Go to checkout' })).toBeTruthy();
  });

  it('names an extra switched off since, counts the rest and goes on once it is taken off', async () => {
    two();
    serve({ off: ['engraving'] });
    open('/cart');
    expect(await main().findAllByText(/It is not offered any more\. Not counted in the sum\./)).toHaveLength(2);
    expect(summary()).toMatch(/Extras€2\.00.*Sum with extras€32\.00/);
    expect(main().getByRole<HTMLButtonElement>('button', { name: 'Go to checkout' }).disabled).toBe(true);
    await press('Remove from Knife a: Engraving: “Ala”');
    await press('Remove from Knife a: Engraving: “Ola”');
    expect(held()).toEqual([['a', '', 2], ['a', 'wrap', 1]]);
    expect(await main().findByRole('link', { name: 'Go to checkout' })).toBeTruthy();
  });

  it.each([['ignores them', { old: true }], ['has no quote', { bare: true }]])('does not go on with a store that %s', async (_, shop) => {
    two();
    serve(shop);
    open('/cart');
    expect(await main().findAllByText(/It is not offered any more/)).toHaveLength(3);
    expect(summary()).toContain('€30.00');
    expect(main().getByRole<HTMLButtonElement>('button', { name: 'Go to checkout' }).disabled).toBe(true);
  });

  it('says that a line has nothing left when another one has the last piece', async () => {
    two();
    serve({ available: 1 });
    open('/cart');
    await main().findByText(/All pieces in stock are on the other lines of this product/);
    expect(held()).toEqual([['a', 'Ala', 1], ['a', 'Ola+wrap', 1]]);
  });

  it('speaks Polish', async () => {
    useSettings.setState({ lang: 'pl' });
    two();
    serve({ off: ['wrap'] });
    open('/cart');
    await main().findByText(/Nie jest już w ofercie\. Nie liczymy go do sumy\./);
    expect(main().getByText('Grawer: „Ala”')).toBeTruthy();
    expect(summary()).toMatch(/Dodatki15,00\s€.*Suma z dodatkami45,00\s€/);
  });
});

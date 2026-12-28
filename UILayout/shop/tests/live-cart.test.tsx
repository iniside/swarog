import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { createMemoryRouter, RouterProvider } from 'react-router';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { addToCart, CART_KEY, MAX_LINES, parseCart, useCart } from '../src/live/cart';
import type { CartLine } from '../src/live/cart';
import { useQuoting } from '../src/live/quote';
import { routes } from '../src/live/routes';
import { useSettings } from '../src/state/settings';
import { family, json, refuse } from './live-fixtures';
import type { Spec } from './live-fixtures';

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
  localStorage.clear();
  useCart.setState({ lines: [] });
  useQuoting.setState({ offered: undefined });
  useSettings.setState({ lang: 'en' });
});

const line = (id: string, extra: Partial<CartLine> = {}): CartLine => ({
  productId: id,
  familyId: 'f',
  name: `Knife ${id}`,
  names: {},
  axes: [],
  price: 1000,
  currency: 'EUR',
  source: 'fake',
  quantity: 1,
  ...extra,
});
const hold = (...lines: CartLine[]) => useCart.setState({ lines });
const checked = (id: string, extra: object = {}) => ({ product_id: id, title: id, source: 'fake', price: 1000, currency: 'EUR', on_sale: true, available: 9, ...extra });

/** A server without a quote, with a config, one family and a product check that answers `answer`. */
function serve({ check = () => json([]), variants = [] as Spec[] }: { check?: () => Response; variants?: Spec[] } = {}) {
  const asked: unknown[] = [];
  vi.stubGlobal('fetch', async (url: string, init: RequestInit) => {
    if (url === 'config.json') return json({ api_key: 'browser-key' });
    if (url === '/store/products/check') {
      asked.push(JSON.parse(init.body as string));
      return check();
    }
    if (url === '/store/cart/quote') return refuse(404);
    return json(family('f', variants));
  });
  return asked;
}

const open = (path: string) => render(<RouterProvider router={createMemoryRouter(routes, { initialEntries: [path] })} />);
const item = (name: string) => screen.getByText(name).closest('li')!;
const summary = () => screen.getByRole('region', { name: 'Order summary' }).textContent;
/** The header has buttons of its own. */
const press = (name: string | RegExp) => act(async () => void fireEvent.click(within(screen.getByRole('main')).getByRole('button', { name })));

describe('the stored cart', () => {
  it('reads a broken, old or out-of-limits value as empty', () => {
    const value = (lines: unknown, version = 1) => JSON.stringify({ version, lines });
    expect(parseCart(value([line('a')]))).toHaveLength(1);
    for (const broken of [null, '{', 'null', '[]', value([line('a')], 0), value([{ productId: 'a' }]), value([line('a', { quantity: 1001 })]), value([line('a'), line('a')]), value(Array.from({ length: MAX_LINES + 1 }, (_, n) => line(`p${n}`)))]) {
      expect(parseCart(broken)).toEqual([]);
    }
  });

  it('refuses a product of another currency or source, a 51st line and more than the stock', () => {
    hold(line('a'));
    expect(addToCart(line('b', { currency: 'PLN' }), 1, 5)).toEqual({ kind: 'currency', held: 'EUR' });
    expect(addToCart(line('b', { source: 'odoo' }), 1, 5)).toEqual({ kind: 'source' });
    expect(addToCart(line('a'), 9, 3)).toEqual({ kind: 'added', quantity: 3, capped: true });
    expect(addToCart(line('a'), 1, 3)).toEqual({ kind: 'full', quantity: 3 });
    expect(useCart.getState().lines).toHaveLength(1);
    hold(...Array.from({ length: MAX_LINES }, (_, n) => line(`p${n}`)));
    expect(addToCart(line('b'), 1, 5)).toEqual({ kind: 'lines' });
    expect(addToCart(line('p0'), 5000, 5000)).toEqual({ kind: 'added', quantity: 1000, capped: true });
  });

  it('works in memory when the storage refuses, and follows another tab', () => {
    vi.spyOn(Storage.prototype, 'setItem').mockImplementation(() => {
      throw new Error('refused');
    });
    expect(addToCart(line('a'), 2, 5).kind).toBe('added');
    expect(useCart.getState().lines[0]!.quantity).toBe(2);
    const from = (newValue: string | null, key = CART_KEY) => act(() => void window.dispatchEvent(new StorageEvent('storage', { key, newValue })));
    from('x', 'kovan-settings');
    expect(useCart.getState().lines).toHaveLength(1);
    from(JSON.stringify({ version: 1, lines: [line('b')] }));
    expect(useCart.getState().lines.map((l) => l.productId)).toEqual(['b']);
    from('{');
    expect(useCart.getState().lines).toEqual([]);
  });
});

describe('adding to the cart', () => {
  it('adds the chosen quantity, and the header counts and announces it', async () => {
    serve({ variants: [{ id: 'a', available: 3 }] });
    open('/product/a');
    await screen.findByRole('heading', { level: 1, name: 'Name f' });
    const header = screen.getByRole('link', { name: 'Cart, empty' }).parentElement!;
    const announced = header.querySelector('[aria-live]')!;
    expect(announced.textContent).toBe('');
    await press('One more');
    await press('Add to cart');
    expect(screen.getByText('Added. In your cart: 2.')).toBeTruthy();
    expect(screen.getByRole('link', { name: 'Cart, 2 items' })).toBeTruthy();
    expect(announced.textContent).toBe('Cart, 2 items');
    expect(parseCart(localStorage.getItem(CART_KEY))).toMatchObject([{ productId: 'a', familyId: 'f', source: 'fake', price: 1000, currency: 'EUR', quantity: 2 }]);
  });

  it('says in words why a product of another currency does not go in', async () => {
    hold(line('z', { currency: 'PLN' }));
    serve({ variants: [{ id: 'a' }] });
    open('/product/a');
    await screen.findByRole('heading', { level: 1, name: 'Name f' });
    await press('Add to cart');
    expect(screen.getByText(/Your cart is in PLN and this product is priced in EUR/)).toBeTruthy();
    expect(useCart.getState().lines.map((l) => l.productId)).toEqual(['z']);
  });

  it('cannot add a sold-out variant', async () => {
    serve({ variants: [{ id: 'a', available: 0 }] });
    open('/product/a');
    await screen.findByRole('heading', { level: 1, name: 'Name f' });
    expect(screen.getByRole<HTMLButtonElement>('button', { name: 'Add to cart' }).disabled).toBe(true);
  });
});

describe('the cart page', () => {
  it('shows the server price, lowers a quantity and leaves gone and sold-out lines out of the sum', async () => {
    hold(line('a', { price: 900, quantity: 5 }), line('b'), line('c'), line('d'));
    const asked = serve({ check: () => json([checked('a', { price: 1100, available: 2 }), checked('c', { available: 0 }), checked('d', { on_sale: false })]) });
    open('/cart');
    await screen.findByText(/Some lines changed/);
    expect(asked).toEqual([{ product_ids: ['a', 'b', 'c', 'd'] }]);
    const a = within(item('Knife a'));
    expect(a.getByText('€22.00')).toBeTruthy();
    expect(a.getByText('The price changed. It was €9.00 for one.')).toBeTruthy();
    expect(a.getByText('Quantity lowered to 2, no more is in stock.')).toBeTruthy();
    for (const [name, note] of [['Knife b', /No longer on sale/], ['Knife c', /Sold out/], ['Knife d', /No longer on sale/]] as const) {
      const row = item(name);
      expect(within(row).getByText(note)).toBeTruthy();
      expect(within(row).queryByRole('group')).toBeNull();
    }
    expect(summary()).toContain('€22.00');
    expect(useCart.getState().lines.map((l) => [l.productId, l.price, l.quantity])).toEqual([['a', 1100, 2], ['b', 1000, 1], ['c', 1000, 1], ['d', 1000, 1]]);
  });

  it('draws the cart when the check fails, and asks again', async () => {
    let down = true;
    hold(line('a', { quantity: 2 }));
    // Known to have no quote, so the page adds the stored prices up itself.
    useQuoting.setState({ offered: false });
    serve({ check: () => (down ? refuse(503) : json([checked('a')])) });
    open('/cart');
    await screen.findByText(/could not be checked/);
    expect(summary()).toContain('€20.00');
    down = false;
    await press('Try again');
    await screen.findByText('Prices and stock are up to date.');
  });

  it('moves focus after a removal, to the next line and then to the heading', async () => {
    hold(line('a'), line('b'));
    serve({ check: () => json([checked('a'), checked('b')]) });
    open('/cart');
    await screen.findByText('Prices and stock are up to date.');
    await press('Remove Knife a');
    expect(document.activeElement).toBe(screen.getByRole('button', { name: 'Remove Knife b' }));
    await press('Remove Knife b');
    expect(document.activeElement).toBe(screen.getByRole('heading', { level: 1, name: 'Cart' }));
    await waitFor(() => expect(screen.getByText('Your cart is empty')).toBeTruthy());
    expect(parseCart(localStorage.getItem(CART_KEY))).toEqual([]);
  });
});

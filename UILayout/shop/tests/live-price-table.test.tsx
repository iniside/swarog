import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { createMemoryRouter, RouterProvider } from 'react-router';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { facets, json, refuse } from './live-fixtures';

interface Item {
  id: string;
  code?: string;
  title?: string;
  /** Labelled as `size`. */
  size?: string;
  available?: number;
  filteredOut?: boolean;
}
interface Family {
  id: string;
  image?: string;
  items: Item[];
}

const seat = { line1: 'Hutnicza 3', line2: '', postal_code: '40-241', city: 'Katowice', country: 'PL' };
const company = (id: string, name: string) => ({ id, name, tax_number: `52602502${id}`, address: seat });
const ACME = company('c1', 'Acme');
const BOLT = company('c2', 'Bolt');
const netOf = (gross: number) => Math.round(gross / 1.23);
const many = (prefix: string, count: number): Item[] => Array.from({ length: count }, (_, n) => ({ id: `${prefix}${n}` }));

/** The store and `companies` as far as the price table needs them. Acme pays 9.00 for a piece and from ten 8.00, Bolt 7.00. */
class Shop {
  user = 'ann';
  companies = [ACME, BOLT];
  role = 'buyer';
  /** The pages of the list; a cursor is the number of a page. */
  pages: Family[][] = [[{ id: 'f', items: [{ id: 'a', code: 'KN-1', title: 'Knife one', size: '21 cm' }] }]];
  /** What each code fits, by the code in upper case. */
  codes: Record<string, { items: Item[]; more?: boolean }> = {};
  noVat = new Set<string>();
  /** An older server tells no codes, titles or labels and has no lookup. */
  older = false;
  codesDown?: number;
  /** What the prices answer instead. */
  refusePrices?: () => Response;
  /** The prices of these companies are answered when it settles. */
  held: Record<string, Promise<void>> = {};
  calls: { route: string; body: Record<string, unknown> }[] = [];

  made = (route: string) => this.calls.filter((call) => call.route === route).map((call) => call.body);
  private variant = ({ id, code, title, size, available = 5, filteredOut }: Item) => ({
    product_id: id,
    ...(!this.older && { code: code ?? `CODE-${id}`, title: title ?? `Title ${id}`, titles: title === undefined ? undefined : { pl: `${title} pl` } }),
    ...(size && { axes: [{ axis: 'size', value: `raw ${size}`, ...(!this.older && { value_label: { en: size } }) }] }),
    price: 1000,
    currency: 'EUR',
    available,
    ...(filteredOut && { filtered_out: true }),
  });

  private prices({ company_id: id, product_ids: ids }: { company_id: string; product_ids: string[] }) {
    if (this.refusePrices) return this.refusePrices();
    if (!this.companies.some((one) => one.id === id)) return refuse(403, 'company_not_allowed: words');
    if (ids.length > 100) return refuse(400, 'at most 100 products per call');
    const breaks = id === 'c1' ? [[1, 900], [10, 800]] : [[1, 700]];
    return json(ids.map((product_id) => ({ product_id, currency: 'EUR', public_price: 1000, breaks: breaks.map(([least_quantity, price]) => ({ least_quantity, price, ...(!this.noVat.has(product_id) && { net_price: netOf(price!) }) })) })));
  }

  fetch = async (url: string, init: RequestInit = {}): Promise<Response> => {
    const body = (init.body ? JSON.parse(init.body as string) : {}) as Record<string, unknown>;
    this.calls.push({ route: `${init.method ?? 'GET'} ${url}`, body });
    if (url === 'config.json') return json({ api_key: 'browser-key' });
    if (url === '/accounts/session/logout') {
      this.user = '';
      return new Response(null, { status: 204 });
    }
    if (url.startsWith('/accounts/session/')) return this.user ? json({ user_id: this.user, token: this.user }) : json({}, 401);
    if (url === '/accounts/me') return this.user ? json({ identities: [{ provider: 'password', subject: `${this.user}@example.com` }] }) : refuse(401);
    if (url === '/accounts/customer-profile') return json({ contact_email: 'ann@example.com', first_name: 'Ann', last_name: '', phone: '', language: 'en' });
    if (url === '/companies/mine') return json({ items: this.role === 'accountant' ? [] : this.companies });
    if (url === '/companies/memberships') return json({ items: this.companies.map((one) => ({ company: one, role: this.role, order_limit: null })) });
    if (url === '/store/families/list') {
      const at = Number(body.cursor || 0);
      const items = this.pages[at]!.map(({ id, image, items: variants }) => ({ id, ...(image && { image: { path: image } }), source: 'fake', name: `Family ${id}`, variants: variants.map(this.variant) }));
      const categories = [{ source: 'fake', reference: 'knives', name: { en: 'Knives' }, families: 1 }];
      return json({ items, next_cursor: at + 1 < this.pages.length ? String(at + 1) : '', ...(at === 0 && { facets: facets({ categories }) }) });
    }
    if (url === '/store/products/by-code') {
      if (this.older || this.codesDown) return refuse(this.codesDown ?? 404);
      return json(
        (body.codes as string[]).map((code) => {
          const { items = [], more } = this.codes[code.toUpperCase()] ?? {};
          return { products: items.map((one) => ({ ...this.variant(one), source: 'fake', family_id: `f-${one.id}`, name: `Family f-${one.id}` })), ...(more && { more }) };
        }),
      );
    }
    if (url === '/store/families/cards') return json((body.product_ids as string[]).map((id) => ({ product_ids: [id], card: { id: `f-${id}`, source: 'fake', name: id, image: { path: `/media/${id}.webp` } } })));
    if (url === '/store/company/prices') {
      await this.held[body.company_id as string];
      return this.prices(body as Parameters<Shop['prices']>[0]);
    }
    return refuse(404);
  };
}

const PRICES = 'POST /store/company/prices';
const LIST = 'POST /store/families/list';
const PAGE = '/account/company/prices';
const loaded: { close: () => void }[] = [];
let shop: Shop;
let setLang: (lang: 'en' | 'pl') => void;

async function open(path = PAGE, chosen: string | null = 'c1') {
  vi.resetModules();
  if (chosen) localStorage.setItem('kovan-live-company', JSON.stringify({ userId: 'ann', companyId: chosen }));
  const { routes } = await import('../src/live/routes');
  const { session } = await import('../src/live/account/session');
  const { useSettings } = await import('../src/state/settings');
  useSettings.setState({ lang: 'en' });
  loaded.push(session);
  setLang = (lang) => useSettings.setState({ lang });
  const router = createMemoryRouter(routes, { initialEntries: [path] });
  render(<RouterProvider router={router} />);
  return router;
}

beforeEach(() => {
  shop = new Shop();
  vi.stubGlobal('fetch', shop.fetch);
});
afterEach(() => {
  cleanup();
  for (const session of loaded.splice(0)) session.close();
  vi.unstubAllGlobals();
  localStorage.clear();
  sessionStorage.clear();
});

const press = async (name: string) => {
  const button = await screen.findByRole('button', { name });
  await act(async () => void fireEvent.click(button));
};
const settle = () => act(() => new Promise((done) => setTimeout(done, 30)));
/** Without the quantity. */
const rows = () => screen.queryAllByRole('row').slice(1).map((row) => within(row).getAllByRole('cell').slice(0, 6).map((cell) => cell.textContent));
const priced = (count: number) => waitFor(() => expect(rows().filter((cells) => /net|gross/.test(cells[4]!))).toHaveLength(count), { timeout: 5000 });
const search = async (text: string) => {
  fireEvent.change(await screen.findByLabelText('Search by name or code'), { target: { value: text } });
  await press('Search');
};
const chooser = () => screen.findByLabelText<HTMLSelectElement>('You buy');
const entry = () => screen.queryByRole('link', { name: 'Price table' });

describe('the price table', () => {
  it('shows a row for each product with its code, stock, net price and breaks, and gross ones on a switch', async () => {
    shop.pages = [[{ id: 'f', items: [{ id: 'a', code: 'KN-1', title: 'Knife one', size: '21 cm' }, { id: 'b', code: 'KN-2', title: 'Knife two', available: 0 }] }]];
    await open();
    await priced(2);
    expect(rows()).toEqual([
      ['KN-1', 'Knife one pl', '21 cm', '5', '€7.32 net', 'From 10 pcs: €6.50 net'],
      ['KN-2', 'Knife two pl', 'Standard', 'Sold out', '€7.32 net', 'From 10 pcs: €6.50 net'],
    ]);
    fireEvent.click(screen.getByRole('switch', { name: 'Show gross prices' }));
    expect(rows()[0]!.slice(4)).toEqual(['€9.00 gross', 'From 10 pcs: €8.00 gross']);
    act(() => setLang('pl'));
    expect(screen.getByRole('heading', { level: 1, name: 'Tabela cen' })).toBeTruthy();
    expect(rows()[1]!.slice(2, 5)).toEqual(['Standard', 'Wyprzedane', expect.stringContaining('brutto')]);
  });

  it('reads further pages on demand and asks for prices 100 at a time, each product once', async () => {
    shop.pages = [
      [{ id: 'f', items: many('a', 80) }, { id: 'g', items: many('b', 70) }],
      [{ id: 'g', items: many('b', 70) }, { id: 'h', items: many('c', 10) }],
    ];
    await open();
    await priced(150);
    expect(shop.made(PRICES).map((body) => (body.product_ids as string[]).length)).toEqual([100, 50]);
    await press('Show more');
    await priced(160);
    expect(shop.made(PRICES).map((body) => (body.product_ids as string[]).length)).toEqual([100, 50, 10]);
    expect(new Set(shop.made(PRICES).flatMap((body) => body.product_ids as string[])).size).toBe(160);
    expect(screen.queryByRole('button', { name: 'Show more' })).toBeNull();
  }, 20_000);

  it('keeps the prices it has when a part fails, and asks again for the rest', async () => {
    shop.pages = [[{ id: 'f', items: many('a', 120) }]];
    const answer = shop.fetch;
    let parts = 0;
    vi.stubGlobal('fetch', (url: string, init: RequestInit) => (url === '/store/company/prices' && ++parts === 2 ? Promise.resolve(refuse(503, 'company_no_answer: words')) : answer(url, init)));
    await open();
    await screen.findByText('The company could not be checked', undefined, { timeout: 5000 });
    await priced(100);
    expect(rows()[119]![4]).toBe('No price now');
    await press('Try again');
    await priced(120);
    expect(screen.queryByText('The company could not be checked')).toBeNull();
  }, 20_000);

  it('asks for the category and the stock, and shows only the variants that match', async () => {
    shop.pages = [[{ id: 'f', items: [{ id: 'a' }, { id: 'b', filteredOut: true }] }]];
    const router = await open(`${PAGE}?stars=4&sort=rating`);
    await priced(1);
    expect(rows()[0]![0]).toBe('CODE-a');
    expect(shop.made(LIST).at(-1)).not.toHaveProperty('sort');
    fireEvent.change(screen.getByLabelText('Category'), { target: { value: 'fake/knives' } });
    await settle();
    fireEvent.click(screen.getByLabelText('In stock only'));
    await settle();
    expect(shop.made(LIST).at(-1)!.filter).toEqual({ categories: [{ source: 'fake', reference: 'knives' }], in_stock: true });
    expect(router.state.location.search).toBe('?cat=fake%2Fknives&stock=1');
  });

  it('puts what has the typed text as its code first and once, whatever the filters say', async () => {
    shop.codes = { 'KN-9': { items: [{ id: 'z', code: 'kn-9', available: 0 }, { id: 'a', code: 'KN-9' }], more: true } };
    shop.pages = [[{ id: 'f', items: [{ id: 'b' }, { id: 'a', code: 'KN-9' }] }]];
    await open(`${PAGE}?stock=1`);
    await priced(2);
    await search('KN-9');
    await priced(3);
    expect(rows().map((cells) => cells[0])).toEqual(['kn-9This code', 'KN-9This code', 'CODE-b']);
    expect(shop.made('POST /store/products/by-code')).toEqual([{ codes: ['KN-9'] }]);
    expect(screen.getByText('More products have this code than are shown here.')).toBeTruthy();
    await search('oak');
    await waitFor(() => expect(rows().map((cells) => cells[0])).toEqual(['CODE-b', 'KN-9']));
    expect(screen.queryByText('More products have this code than are shown here.')).toBeNull();
  });

  it('finds a product by its code when nothing has such a name, and says when neither does', async () => {
    shop.codes = { 'KN-9': { items: [{ id: 'z', code: 'KN-9' }] } };
    shop.pages = [[]];
    await open(`${PAGE}?q=KN-9`);
    await priced(1);
    expect(screen.queryByText('Nothing matches')).toBeNull();
    await search('nothing');
    await screen.findByText('Nothing matches');
    expect(rows()).toEqual([]);
  });

  it('says that the code was not checked, and checks it again', async () => {
    shop.codesDown = 503;
    shop.codes = { 'KN-9': { items: [{ id: 'z', code: 'KN-9' }] } };
    await open(`${PAGE}?q=KN-9`);
    await screen.findByText('We could not check whether this is a code');
    await priced(1);
    shop.codesDown = undefined;
    await press('Try again');
    await waitFor(() => expect(rows()[0]![0]).toBe('KN-9This code'));
  });

  it('says in its row that a product without a VAT rate cannot be ordered, and names its price gross', async () => {
    shop.noVat.add('b');
    shop.pages = [[{ id: 'f', items: [{ id: 'a' }, { id: 'b' }] }]];
    await open();
    await priced(2);
    expect(rows()[0]![4]).toBe('€7.32 net');
    expect(rows()[1]![4]).toBe('€9.00 grossCannot be ordered for a company: its VAT rate is not known.');
  });

  it('shows no code and the name of the family from an older server', async () => {
    shop.older = true;
    await open(`${PAGE}?q=knife`);
    await priced(1);
    expect(rows()[0]!.slice(0, 3)).toEqual(['', 'Family f', 'raw 21 cm']);
    expect(screen.queryByText('We could not check whether this is a code')).toBeNull();
  });

  it('says that the shop does not sell to companies when it has no such prices', async () => {
    shop.refusePrices = () => refuse(404);
    await open();
    await screen.findByText('This shop does not sell to companies now');
    expect(rows()[0]![4]).toBe('No price now');
  });
});

const field = (code: string) => screen.getByRole<HTMLInputElement>('textbox', { name: new RegExp(`^Quantity: ${code}( |$)`) });
const type = (code: string, quantity: string) => fireEvent.change(field(code), { target: { value: quantity } });
const inCart = () => ((JSON.parse(localStorage.getItem('kovan-live-cart') ?? '{}') as { lines?: Record<string, unknown>[] }).lines ?? []);
const pieces = () => Object.fromEntries(inCart().map((line) => [line.productId, line.quantity]));

describe('ordering from the price table', () => {
  it('shows the price of the break a quantity reaches, and offers none where nothing can be ordered', async () => {
    shop.noVat.add('c');
    shop.pages = [[{ id: 'f', items: [{ id: 'a', available: 50 }, { id: 'b', available: 0 }, { id: 'c' }] }]];
    await open();
    await priced(3);
    expect(screen.getAllByRole('textbox', { name: /^Quantity/ })).toHaveLength(1);
    type('CODE-a', '9');
    expect(rows()[0]![4]).toBe('€7.32 net');
    type('CODE-a', '10');
    expect(rows()[0]![4]).toBe('€6.50 netFrom 10 pcs');
    type('CODE-a', 'ten');
    expect(rows()[0]![4]).toBe('€7.32 net');
  });

  it('keeps the quantities over a search, a filter and a further page, counts them and clears them', async () => {
    shop.pages = [[{ id: 'f', items: [{ id: 'a' }, { id: 'b' }] }], [{ id: 'g', items: [{ id: 'c' }] }]];
    await open();
    await priced(2);
    type('CODE-a', '2');
    await press('Show more');
    await priced(3);
    type('CODE-c', '3');
    screen.getByText('Products with a quantity: 2.');
    shop.pages = [[{ id: 'g', items: [{ id: 'c' }] }]];
    await search('oak');
    await priced(1);
    expect(field('CODE-c').value).toBe('3');
    screen.getByText('Products with a quantity: 2. Not in the table now: 1.');
    fireEvent.click(screen.getByLabelText('In stock only'));
    await settle();
    screen.getByText('Products with a quantity: 2. Not in the table now: 1.');
    await press('Clear the quantities');
    screen.getByText('Products with a quantity: 0.');
    expect(field('CODE-c').value).toBe('');
    expect(screen.getByRole<HTMLButtonElement>('button', { name: 'Add to cart' }).disabled).toBe(true);
    expect(document.activeElement).not.toBe(document.body);
  });

  it('adds all of them, those not on screen too, as lines the cart can check', async () => {
    shop.codes = { 'KN-9': { items: [{ id: 'z', code: 'KN-9', size: '21 cm' }] } };
    shop.pages[0]![0]!.image = '/media/f.webp';
    await open();
    await priced(1);
    type('KN-1', '2');
    shop.pages = [[]];
    await search('KN-9');
    await priced(1);
    type('KN-9', '1');
    await press('Add to cart');
    await screen.findByText('Products added to the cart: 2');
    const common = { source: 'fake', price: 1000, currency: 'EUR' };
    expect(inCart()).toMatchObject([
      { ...common, productId: 'a', familyId: 'f', name: 'Family f', image: '/media/f.webp', quantity: 2 },
      { ...common, productId: 'z', familyId: 'f-z', name: 'Family f-z', image: '/media/z.webp', quantity: 1 },
    ]);
    screen.getByText('Products with a quantity: 0.');
    expect(field('KN-9').value).toBe('');
    expect(document.activeElement!.textContent).toContain('Products added to the cart: 2');
  });

  it('refuses each with its reason, keeps those quantities, and takes them once they fit', async () => {
    shop.pages = [[{ id: 'f', items: [{ id: 'a' }, { id: 'b' }, { id: 'c' }, { id: 'd' }] }]];
    await open();
    await priced(4);
    type('CODE-a', '4');
    await press('Add to cart');
    type('CODE-a', '2');
    type('CODE-b', '6');
    type('CODE-c', '1,5');
    type('CODE-d', '5');
    await press('Add to cart');
    await screen.findByText('Not added: 3. Their quantities stay, so you can change them.');
    screen.getByText('Products added to the cart: 1');
    screen.getByText('CODE-a · Title a: Your cart already holds 4, and only 1 more are in stock.');
    screen.getByText('CODE-b · Title b: Only 5 in stock.');
    screen.getByText('CODE-c · Title c: Write a whole number above zero.');
    expect(pieces()).toEqual({ a: 4, d: 5 });
    expect(['a', 'b', 'c', 'd'].map((id) => field(`CODE-${id}`).value)).toEqual(['2', '6', '1,5', '']);
    screen.getByText('Only 5 in stock.');
    type('CODE-b', '5');
    expect(screen.queryByText('Only 5 in stock.')).toBeNull();
    type('CODE-a', '1');
    type('CODE-c', '');
    await press('Add to cart');
    expect(pieces()).toEqual({ a: 5, d: 5, b: 5 });
  });

  it('judges a product by what the table shows of it now, and by the source the cart is of', async () => {
    shop.pages = [[{ id: 'f', items: [{ id: 'a' }, { id: 'b' }] }]];
    const line = { productId: 'x', familyId: 'x', name: 'Mug', names: {}, axes: [], price: 1, currency: 'EUR', source: 'partner', quantity: 1 };
    localStorage.setItem('kovan-live-cart', JSON.stringify({ version: 1, lines: [line] }));
    await open();
    await priced(2);
    type('CODE-a', '1');
    type('CODE-b', '1');
    shop.pages = [[{ id: 'f', items: [{ id: 'a', available: 0 }, { id: 'b' }] }]];
    await search('oak');
    await waitFor(() => expect(rows()[0]![3]).toBe('Sold out'));
    await press('Add to cart');
    await screen.findByText('Nothing was added');
    screen.getByText('CODE-a · Title a: It is sold out.');
    screen.getByText(/^CODE-b · Title b: This product comes from another supplier/);
    expect(pieces()).toEqual({ x: 1 });
  });

  it('adds nothing whose price did not come, and asks for the price of one that left the screen', async () => {
    let answer = () => {};
    shop.held.c1 = new Promise<void>((done) => (answer = done));
    shop.pages = [[{ id: 'f', items: many('a', 101) }]];
    await open();
    await waitFor(() => expect(rows()).toHaveLength(101), { timeout: 5000 });
    type('CODE-a100', '1');
    await press('Add to cart');
    await screen.findByText('CODE-a100 · Title a100: Its price for the company is not known now.');
    expect(inCart()).toEqual([]);
    shop.pages = [[{ id: 'g', items: [{ id: 'b' }] }]];
    await search('oak');
    await waitFor(() => expect(rows()).toHaveLength(1));
    await act(async () => answer());
    await priced(1);
    await settle();
    await press('Add to cart');
    expect(pieces()).toEqual({ a100: 1 });
  }, 20_000);

  it('asks for the prices of a later search after a part failed, and keeps the focus on every new try', async () => {
    shop.refusePrices = () => refuse(503, 'company_no_answer: words');
    shop.codesDown = 503;
    await open(`${PAGE}?q=KN-1`);
    await screen.findByText('The company could not be checked');
    expect(rows()[0]![4]).toBe('No price now');
    shop.refusePrices = undefined;
    shop.pages = [[{ id: 'g', items: [{ id: 'b' }] }]];
    await search('oak');
    await priced(1);
    expect(screen.queryByText('The company could not be checked')).toBeNull();
    const again = await screen.findByRole('button', { name: 'Try again' });
    again.focus();
    await press('Try again');
    expect(document.activeElement).toBe(screen.getByRole('table').closest('[tabindex="-1"]'));
  });

  it('forgets the quantities with a change of the company, and at the sign-out', async () => {
    await open();
    await priced(1);
    type('KN-1', '2');
    fireEvent.change(await chooser(), { target: { value: 'c2' } });
    await waitFor(() => expect(rows()[0]![4]).toBe('€5.69 net'));
    expect(field('KN-1').value).toBe('');
    screen.getByText('Products with a quantity: 0.');
    type('KN-1', '3');
    shop.user = '';
    const { session } = await import('../src/live/account/session');
    await act(async () => void (await session.signOut()));
    await waitFor(() => expect(screen.queryByRole('textbox', { name: /^Quantity/ })).toBeNull());
    expect(inCart()).toEqual([]);
  });

  it('counts what the own unpaid order holds as the customer\'s, until that order ends', async () => {
    // The store tells what is left beside the order: 8 of a, and all 3 of z, which is found by its code.
    shop.codes = { 'KN-9': { items: [{ id: 'z', code: 'KN-9', available: 0 }] } };
    shop.pages = [[{ id: 'f', items: [{ id: 'a', available: 2 }, { id: 'b', available: 2 }] }]];
    const attempt = { key: 'k', userId: 'ann', lines: [{ product_id: 'a', quantity: 8 }, { product_id: 'z', quantity: 3 }], method: null, at: Date.now() };
    localStorage.setItem('kovan-live-order', JSON.stringify(attempt));
    const line = { productId: 'a', familyId: 'f', name: 'Family f', names: {}, axes: [], price: 1000, currency: 'EUR', source: 'fake', quantity: 8 };
    localStorage.setItem('kovan-live-cart', JSON.stringify({ version: 1, lines: [line] }));
    await open(`${PAGE}?q=KN-9`);
    await priced(3);
    expect(rows().map((cells) => cells[3])).toEqual(['3', '10', '2']);
    type('KN-9', '3');
    type('CODE-a', '2');
    await press('Add to cart');
    await screen.findByText('Products added to the cart: 2');
    expect(pieces()).toEqual({ a: 10, z: 3 });
    localStorage.removeItem('kovan-live-order');
    act(() => void window.dispatchEvent(new StorageEvent('storage', { key: 'kovan-live-order', newValue: null })));
    await waitFor(() => expect(rows().map((cells) => cells[3])).toEqual(['Sold out', '2', '2']));
  });

  it('has Polish words', async () => {
    await open();
    await priced(1);
    type('KN-1', '9');
    act(() => setLang('pl'));
    await press('Dodaj do koszyka');
    await screen.findByText('Nic nie dodano');
    screen.getByText('Na stanie jest tylko 5.');
    screen.getByText('Produkty z podaną ilością: 1.');
  });
});

describe('for whom the price table is', () => {
  it('drops a late answer of the company chosen before', async () => {
    let answer = () => {};
    shop.held.c1 = new Promise<void>((done) => (answer = done));
    await open();
    await waitFor(() => expect(shop.made(PRICES)).toHaveLength(1));
    fireEvent.change(await chooser(), { target: { value: 'c2' } });
    await priced(1);
    expect(rows()[0]!.slice(4)).toEqual(['€5.69 net', '']);
    await act(async () => answer());
    await settle();
    expect(rows()[0]!.slice(4)).toEqual(['€5.69 net', '']);
  });

  it('shows nothing of the earlier company while the prices of the next are on their way', async () => {
    await open();
    await priced(1);
    shop.held.c2 = new Promise<void>(() => {});
    fireEvent.change(await chooser(), { target: { value: 'c2' } });
    await waitFor(() => expect(shop.made(PRICES).at(-1)!.company_id).toBe('c2'));
    expect(rows()[0]!.slice(4)).toEqual(['Loading', '']);
  });

  it('offers the companies to somebody who buys for themselves', async () => {
    await open(PAGE, null);
    await press('Buy for Bolt');
    await priced(1);
    expect(rows()[0]![4]).toBe('€5.69 net');
    expect((await chooser()).value).toBe('c2');
    expect(document.activeElement).toBe(screen.getByRole('heading', { level: 1, name: 'Price table' }));
    fireEvent.change(await chooser(), { target: { value: '' } });
    await screen.findByText('For which company?');
    expect(rows()).toEqual([]);
  });

  it('tells an accountant and a private customer what it is for, and shows them no way to it', async () => {
    shop.role = 'accountant';
    await open(PAGE, null);
    await screen.findByText('This page is for people who order for a company');
    await screen.findByText(/Your role in the company sees its orders/);
    expect(entry()).toBeNull();
    cleanup();
    shop.companies = [];
    await open(PAGE, null);
    await screen.findByText(/For yourself you buy in the shop/);
    expect(entry()).toBeNull();
    expect(shop.made(LIST)).toEqual([]);
  });

  it('is in the account menu of a buyer, and goes away with the sign-out', async () => {
    await open('/account');
    await waitFor(() => expect(entry()).toBeTruthy());
    await act(async () => void fireEvent.click(entry()!));
    await priced(1);
    shop.user = '';
    fireEvent.click(screen.getByRole('link', { name: 'Overview' }));
    const [out] = await screen.findAllByRole('button', { name: 'Sign out' });
    await act(async () => void fireEvent.click(out!));
    await waitFor(() => expect(screen.queryByRole('link', { name: 'Overview' })).toBeNull());
    expect(entry()).toBeNull();
    expect(rows()).toEqual([]);
  });
});

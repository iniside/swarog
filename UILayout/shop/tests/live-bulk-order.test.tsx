import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { createMemoryRouter, RouterProvider } from 'react-router';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { CartLine } from '../src/live/cart';
import { json, refuse } from './live-fixtures';

interface Item {
  id: string;
  code: string;
  source?: string;
  size?: string;
  price?: number;
  available?: number;
  /** Null is not known. */
  vat?: number | null;
}
type Lines = { product_id: string; quantity: number }[];

const company = (id: string, name: string) => ({ id, name, tax_number: `52602502${id}`, address: { line1: 'Hutnicza 3', line2: '', postal_code: '40-241', city: 'Katowice', country: 'PL' } });
const netOf = (gross: number) => Math.round(gross / 1.23);

/** The store and `companies` as far as the page needs them. Acme pays 9.00 for a piece and from ten 8.00, Bolt 7.00. */
class Shop {
  user = 'ann';
  companies = [company('c1', 'Acme'), company('c2', 'Bolt')];
  role = 'buyer';
  items: Item[] = [
    { id: 'a', code: 'KN-1', size: '21 cm' },
    { id: 'b', code: 'KN-2', available: 3 },
    { id: 'z', code: 'NV-1', vat: null },
  ];
  codesDown?: number;
  cardsDown = false;
  refuseQuote?: () => Response;
  limit?: { amount: number; currency: string };
  /** These run before an answer to a lookup of codes and to a quote. */
  beforeCodes?: (codes: string[]) => Promise<void> | void;
  beforeQuote?: (companyId: string) => Promise<void> | void;
  calls: { route: string; body: Record<string, unknown> }[] = [];

  made = (route: string) => this.calls.filter((call) => call.route === route).map((call) => call.body);
  private fits = (code: string) => this.items.filter((item) => item.code.toUpperCase() === code);
  private product = ({ id, code, source = 'erp', size, price = 1000, available = 50, vat = 2300 }: Item) => ({
    product_id: id,
    source,
    code,
    family_id: `f-${id}`,
    name: `Knife ${id}`,
    names: { pl: `Nóż ${id}`, en: `Knife ${id}` },
    title: `Knife ${id}`,
    price,
    currency: 'EUR',
    available,
    ...(size && { axes: [{ axis: 'size', value: size, axis_label: { en: 'Size', pl: 'Rozmiar' } }] }),
    ...(vat !== null && { vat_rate_bp: vat }),
  });

  private quote({ company_id: id, lines }: { company_id: string; lines: Lines }) {
    if (this.refuseQuote) return this.refuseQuote();
    const piece = (quantity: number) => (id === 'c2' ? 700 : quantity >= 10 ? 800 : 900);
    const total = lines.reduce((sum, l) => sum + l.quantity * piece(l.quantity), 0);
    const itemOf = (l: Lines[number]) => this.items.find((item) => item.id === l.product_id)!;
    const inWay = lines.flatMap((l, at) => (itemOf(l).vat === null ? [at] : []));
    const over = this.limit && netOf(total) > this.limit.amount;
    return json({
      currency: 'EUR',
      lines: lines.map((l) => {
        const price = piece(l.quantity);
        return { ...l, public_price: itemOf(l).price ?? 1000, unit_price: price, total: price * l.quantity, net_price: netOf(price), net_total: netOf(price * l.quantity) };
      }),
      left_out: [],
      products_total: total,
      total,
      ...(inWay.length > 0 ? { obstacle: { reason: 'company_vat_unknown', lines: inWay, delivery: false } } : over && { obstacle: { reason: 'company_over_limit', lines: [], delivery: false, limit: this.limit } }),
      vat: { net: netOf(total), vat: total - netOf(total), gross: total, rates: [] },
    });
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
    if (url === '/accounts/customer-profile') return json({ contact_email: 'ann@example.com', first_name: 'Ann', last_name: '', phone: '', language: 'en' });
    if (url === '/companies/mine') return json({ items: this.role === 'accountant' ? [] : this.companies });
    if (url === '/companies/memberships') return json({ items: this.companies.map((one) => ({ company: one, role: this.role, order_limit: null })) });
    if (url === '/store/products/by-code') {
      const codes = body.codes as string[];
      await this.beforeCodes?.(codes);
      return this.codesDown ? refuse(this.codesDown) : json(codes.map((code) => ({ products: this.fits(code).map(this.product) })));
    }
    if (url === '/store/families/cards') {
      return this.cardsDown ? refuse(503) : json((body.product_ids as string[]).map((id) => ({ product_ids: [id], card: { id: `f-${id}`, source: 'erp', name: id, image: { path: `/media/${id}.webp` } } })));
    }
    if (url === '/store/company/quote') {
      await this.beforeQuote?.(body.company_id as string);
      return this.quote(body as Parameters<Shop['quote']>[0]);
    }
    return refuse(404);
  };
}

const CODES = 'POST /store/products/by-code';
const QUOTE = 'POST /store/company/quote';
const PAGE = '/account/company/bulk';
const load = async () => ({ ...(await import('../src/live/routes')), ...(await import('../src/live/account/session')), ...(await import('../src/live/cart')), ...(await import('../src/state/settings')) });
let app: Awaited<ReturnType<typeof load>>;
const loaded: { close: () => void }[] = [];
let shop: Shop;

async function open({ path = PAGE, chosen = 'c1', cart = [] }: { path?: string; chosen?: string | null; cart?: CartLine[] } = {}) {
  vi.resetModules();
  if (chosen) localStorage.setItem('kovan-live-company', JSON.stringify({ userId: 'ann', companyId: chosen }));
  localStorage.setItem('kovan-live-cart', JSON.stringify({ version: 1, lines: cart }));
  app = await load();
  app.useSettings.setState({ lang: 'en' });
  loaded.push(app.session);
  render(<RouterProvider router={createMemoryRouter(app.routes, { initialEntries: [path] })} />);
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

const box = () => screen.findByLabelText<HTMLTextAreaElement>('Codes and quantities');
const paste = async (text: string) => void fireEvent.change(await box(), { target: { value: text } });
const press = async (name: string | RegExp) => {
  const button = await screen.findByRole('button', { name });
  await act(async () => void fireEvent.click(button));
};
const settle = () => act(() => new Promise((done) => setTimeout(done, 30)));
/** Line, code, quantity, product, price each, together, state. */
const rows = () => screen.queryAllByRole('row').slice(1).map((row) => within(row).getAllByRole('cell').map((cell) => cell.textContent));
const states = () => rows().map((cells) => cells[6]);
const summary = () => screen.getByRole('heading', { name: 'This list' }).closest('section')!.textContent;
const sums = (text: string) => waitFor(() => expect(summary()).toContain(text), { timeout: 4000 });
const addButton = () => screen.getByRole<HTMLButtonElement>('button', { name: /^Add to cart/ });
const chooser = () => screen.findByLabelText<HTMLSelectElement>('You buy');
const entry = () => screen.queryByRole('link', { name: 'Order by code' });
const held = (id: string, extra: Partial<CartLine> = {}): CartLine => ({ productId: id, familyId: 'f', name: id, names: {}, axes: [], price: 1000, currency: 'EUR', source: 'erp', quantity: 1, ...extra });

describe('ordering from a list', () => {
  it('shows what each line is with the amounts of the quote, and adds only the ready ones', async () => {
    await open();
    await paste('Code;Qty\nKN-1;8\nXX 9;1\nKN-2;4\nNV-1;1\nkn-1;2\nKN-2');
    expect(states()).toEqual(Array(6).fill('Checking…'));
    expect(addButton().disabled).toBe(true);
    await sums('Sum of products, gross€80.00');
    expect(rows()).toEqual([
      ['2', 'KN-1', '8', 'Knife aSize: 21 cm', '€6.50 net (€8.00 gross)', '€65.04 net (€80.00 gross)', 'ReadyWith the repeated lines: 10'],
      ['3', 'XX 9', '1', '—', '—', '—', expect.stringContaining('Unknown code')],
      ['4', 'KN-2', '4', 'Knife b', '—', '—', 'Only 3 in stockThe list asks for 4.'],
      ['5', 'NV-1', '1', 'Knife z', '—', '—', 'Cannot be ordered for a companyIts VAT rate is not known.'],
      ['6', 'kn-1', '2', 'Knife aSize: 21 cm', '—', '—', 'Same product as line 2Its quantity is added there.'],
      ['7', 'KN-2', '—', '—', '—', '—', 'No quantityWrite a number after the code.'],
    ]);
    expect(summary()).toContain('Products ready: 1Lines to look at: 4');
    expect(summary()).toContain('Sum of products, net€65.04');
    expect(summary()).toContain('The total is for this list alone');
    screen.getByText('Skipped as headings: Code;Qty');
    expect(shop.made(QUOTE)).toEqual([{ company_id: 'c1', lines: [{ product_id: 'a', quantity: 10 }] }]);

    await settle();
    await press('Add to cart (1)');
    expect(app.useCart.getState().lines).toMatchObject([{ productId: 'a', quantity: 10, price: 1000, source: 'erp', image: '/media/a.webp' }]);
    expect((await box()).value).toBe('Code;Qty\nXX 9;1\nKN-2;4\nNV-1;1\nKN-2');
    expect(document.activeElement!.contains(screen.getByText('Products added to the cart: 1'))).toBe(true);
    expect(addButton().disabled).toBe(true);
    expect(JSON.stringify([{ ...localStorage }, { ...sessionStorage }])).not.toContain('XX 9');
  }, 20_000);

  it('adds without a picture when the pictures do not answer, and keeps the one the cart has', async () => {
    shop.cardsDown = true;
    await open();
    await paste('KN-1 1');
    await sums('€9.00');
    await press('Add to cart (1)');
    expect(app.useCart.getState().lines).toHaveLength(1);
    expect(app.useCart.getState().lines[0]!.image).toBeUndefined();
    cleanup();
    shop.cardsDown = false;
    await open({ cart: [held('a', { image: 'own.webp' })] });
    await paste('KN-1 1');
    await sums('€9.00');
    await settle();
    await press('Add to cart (1)');
    expect(app.useCart.getState().lines).toMatchObject([{ quantity: 2, image: 'own.webp' }]);
  });

  it('is asked once the typing stops, and drops the failed answer of a list changed meanwhile', async () => {
    let answer = () => {};
    shop.beforeCodes = (codes) => (codes.includes('KN-1') ? new Promise<void>((done) => (answer = done)) : undefined);
    await open();
    await paste('KN');
    await paste('KN-1 1');
    await waitFor(() => expect(shop.made(CODES)).toEqual([{ codes: ['KN-1'] }]));
    await paste('KN-2 1');
    await sums('€9.00');
    shop.codesDown = 503;
    await act(async () => answer());
    await settle();
    expect(screen.queryByText('The codes could not be checked')).toBeNull();
    expect(rows().map((cells) => [cells[1], cells[6]])).toEqual([['KN-2', 'Ready']]);
  });

  it('drops the quote of a list changed meanwhile', async () => {
    let answer = () => {};
    shop.beforeQuote = () => new Promise<void>((done) => (answer = done));
    await open();
    await paste('KN-1 1');
    await waitFor(() => expect(shop.made(QUOTE)).toHaveLength(1), { timeout: 3000 });
    shop.beforeQuote = undefined;
    await paste('KN-1 2');
    expect(summary()).toContain('Counting…');
    await sums('€18.00');
    await act(async () => answer());
    await settle();
    expect(summary()).toContain('€18.00');
    await paste('KN-1 3');
    expect(summary()).not.toContain('€');
    expect(shop.made(CODES)).toHaveLength(1);
  });

  it('says that the codes were not checked, adds nothing, and checks them again', async () => {
    shop.codesDown = 503;
    await open();
    await paste('KN-1 1');
    await screen.findByText('The codes could not be checked');
    expect(states()).toEqual(['Not checked']);
    expect(addButton().disabled).toBe(true);
    shop.codesDown = undefined;
    await press('Try again');
    await sums('€9.00');
    expect(screen.queryByText('The codes could not be checked')).toBeNull();
  });

  it.each([404, 403])('says that an older shop finds nothing by code (%i)', async (status) => {
    shop.codesDown = status;
    await open();
    await paste('KN-1 1');
    await screen.findByText('This shop cannot find products by code now');
    expect(states()).toEqual(['Not checked']);
    expect(addButton().disabled).toBe(true);
  });

  it('keeps the parts of a long list that were checked when a later one fails or the text changes', async () => {
    const codes = Array.from({ length: 120 }, (_, n) => `X-${n}`);
    const list = codes.map((code) => `${code} 1`).join('\n');
    const sizes = () => shop.made(CODES).map((body) => (body.codes as string[]).length);
    shop.beforeCodes = (part) => void (shop.codesDown = part.includes('X-50') ? 503 : undefined);
    await open();
    await paste(list);
    await screen.findByText('The codes could not be checked', undefined, { timeout: 4000 });
    expect(states().filter((state) => state!.startsWith('Unknown code'))).toHaveLength(50);
    let answer = () => {};
    shop.codesDown = undefined;
    shop.beforeCodes = (part) => (part.includes('X-100') ? new Promise<void>((done) => (answer = done)) : undefined);
    await press('Try again');
    await waitFor(() => expect(sizes()).toEqual([50, 50, 50, 20]));
    shop.beforeCodes = undefined;
    await paste(`${list}\nX-120 1`);
    await waitFor(() => expect(sizes()).toEqual([50, 50, 50, 20, 21]), { timeout: 4000 });
    await act(async () => answer());
    await waitFor(() => expect(states().filter((state) => state!.startsWith('Unknown code'))).toHaveLength(121));
  }, 20_000);

  it('keeps the focus on the page when the list is cleared', async () => {
    await open();
    await paste('KN-1 1');
    const clear = screen.getByRole('button', { name: 'Clear the list' });
    clear.focus();
    fireEvent.click(clear);
    expect((await box()).value).toBe('');
    expect(document.activeElement!.contains(screen.getByRole('heading', { name: 'This list' }))).toBe(true);
    expect(document.activeElement).not.toBe(document.body);
  });

  it('keeps the states of the lines without a quote, and asks for it again', async () => {
    shop.refuseQuote = () => refuse(503, 'company_no_answer: words');
    await open();
    await paste('KN-1 1\nXX 1');
    await screen.findByText('The company could not be checked', undefined, { timeout: 3000 });
    expect(states()).toEqual(['Ready', expect.stringContaining('Unknown code')]);
    expect(rows()[0]!.slice(4, 6)).toEqual(['—', '—']);
    expect(summary()).not.toContain('€');
    shop.refuseQuote = undefined;
    await press('Try again');
    await sums('€9.00');
  });

  it('looks the codes up again when the quote does not agree with them', async () => {
    shop.beforeQuote = () => {
      shop.items = [{ id: 'a', code: 'KN-1', price: 1100 }, { id: 'b', code: 'KN-2', vat: null }];
    };
    await open();
    await paste('KN-1 1\nKN-2 1');
    await sums('€9.00');
    expect(states()).toEqual(['Ready', expect.stringContaining('Cannot be ordered for a company')]);
    expect(shop.made(CODES)).toHaveLength(2);
    await press('Add to cart (1)');
    expect(app.useCart.getState().lines).toMatchObject([{ productId: 'a', price: 1100 }]);
  });

  it('says when the list alone is over the limit of the buyer', async () => {
    shop.limit = { amount: 700, currency: 'EUR' };
    await open();
    await paste('KN-1 1');
    await screen.findByText('This list alone is over your limit', undefined, { timeout: 3000 });
    screen.getByText('Your limit for one order is €7.00 net, with delivery. It comes to €7.32 net without delivery.');
  });

  it('asks which product a code of several means, and lets the choice be changed', async () => {
    shop.items = [{ id: 'a', code: 'KN-1', size: '21 cm' }, { id: 'o', code: 'kn-1', source: 'odoo' }];
    await open();
    await paste('KN-1 1\nkn-1 1');
    const select = await screen.findByLabelText<HTMLSelectElement>('Product for the code KN-1');
    expect([...select.options].map((one) => one.text)).toEqual(['Choose one', 'KN-1 · Knife a, Size: 21 cm', 'kn-1 · Knife o']);
    expect(addButton().disabled).toBe(true);
    fireEvent.change(select, { target: { value: 'o' } });
    await sums('€18.00');
    expect(states()[1]).toBe('Same product as line 1Its quantity is added there.');
    fireEvent.change(screen.getByLabelText('Product for the code KN-1'), { target: { value: 'a' } });
    await waitFor(() => expect(shop.made(QUOTE).at(-1)).toEqual({ company_id: 'c1', lines: [{ product_id: 'a', quantity: 2 }] }));
  });

  it('counts what is in the cart, and follows a cart changed in another tab', async () => {
    await open({ cart: [held('b', { quantity: 2 })] });
    await paste('KN-2 2');
    await waitFor(() => expect(states()).toEqual(['Only 1 more in stockThe list asks for 2. Your cart already holds 2.']), { timeout: 3000 });
    act(() => void window.dispatchEvent(new StorageEvent('storage', { key: app.CART_KEY, newValue: JSON.stringify({ version: 1, lines: [held('y', { source: 'odoo' })] }) })));
    expect(states()).toEqual([expect.stringContaining('your cart holds products of another one')]);
  });

  it('is told in Polish', async () => {
    await open();
    await paste('KN-1;20;5\nXX 1\nKN-1 1');
    await sums('€9.00');
    act(() => app.useSettings.setState({ lang: 'pl' }));
    screen.getByRole('heading', { level: 1, name: 'Zamówienie z kodów' });
    expect(states()).toEqual([expect.stringContaining('„20; 5” to nie jest ilość'), expect.stringContaining('Nieznany kod'), 'Gotowy']);
    expect(rows()[2]![3]).toBe('Nóż aRozmiar: 21 cm');
    screen.getByText(/Suma dotyczy tylko tej listy/);
  });
});

describe('for whom the page is', () => {
  it('leaves nothing of the earlier company after a change, also when its quote comes late', async () => {
    let answer = () => {};
    shop.beforeQuote = (id) => (id === 'c1' ? new Promise<void>((done) => (answer = done)) : undefined);
    await open();
    await paste('KN-1 1');
    await waitFor(() => expect(shop.made(QUOTE)).toHaveLength(1), { timeout: 3000 });
    fireEvent.change(await chooser(), { target: { value: 'c2' } });
    expect((await box()).value).toBe('');
    await act(async () => answer());
    await settle();
    expect(rows()).toEqual([]);
    await paste('KN-1 1');
    await sums('€7.00');
    expect(summary()).not.toContain('€9.00');
  });

  it('offers the companies to somebody who buys for themselves', async () => {
    await open({ chosen: null });
    await press('Buy for Bolt');
    await paste('KN-1 1');
    await sums('€7.00');
    expect((await chooser()).value).toBe('c2');
  });

  it('tells an accountant and a private customer what it is for, and shows them no way to it', async () => {
    shop.role = 'accountant';
    await open({ chosen: null });
    await screen.findByText(/Your role in the company sees its orders/);
    expect(entry()).toBeNull();
    cleanup();
    shop.companies = [];
    await open({ chosen: null });
    await screen.findByText(/For yourself you buy in the shop/);
    expect(entry()).toBeNull();
    expect(screen.queryByLabelText('Codes and quantities')).toBeNull();
  });

  it('is in the account menu of a buyer, and goes away with the sign-out', async () => {
    await open({ path: '/account' });
    await waitFor(() => expect(entry()).toBeTruthy());
    await act(async () => void fireEvent.click(entry()!));
    await paste('KN-1 1');
    await sums('€9.00');
    await act(async () => void (await app.session.signOut()));
    await waitFor(() => expect(screen.queryByLabelText('Codes and quantities')).toBeNull());
    expect(entry()).toBeNull();
    expect(document.body.textContent).not.toMatch(/Acme|KN-1|€9\.00/);
  });
});

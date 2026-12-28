import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { createMemoryRouter, RouterProvider } from 'react-router';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { json, refuse } from './live-fixtures';

type Role = 'manager' | 'buyer' | 'accountant';
const order = (id: string, user_id: string, extra: object = {}) => ({
  id,
  number: `K-${id}`,
  user_id,
  state: 'paid',
  created_at: '2026-12-20T10:00:00Z',
  currency: 'EUR',
  lines: [{ index: 0, product_id: 'a', title: 'Knife a', quantity: 2, unit_price: 1230, net_price: 1000, net_total: 2000 }],
  products_total: 2460,
  delivery: 1230,
  delivery_net: 1000,
  total: 3690,
  vat: { net: 3000, vat: 690, gross: 3690, rates: [] },
  ...extra,
});

/** `store` and `companies` as far as the orders of a company need them; ann reads. */
class Shop {
  user = 'ann';
  companies: Record<string, Record<string, Role>> = { acme: { ann: 'accountant', bob: 'buyer' } };
  orders: Record<string, ReturnType<typeof order>[]> = { acme: [order('3', 'bob'), order('2', 'gone', { refunded: 500 }), order('1', 'ann', { state: 'pending', vat: undefined })] };
  /** Answered by the calls of the orders instead. */
  refuse?: () => Response;
  peopleDown = false;
  pageSize = 10;
  /** The orders are answered when this settles. */
  held?: Promise<void>;
  cursors: unknown[] = [];

  fetch = async (url: string, init: RequestInit = {}): Promise<Response> => {
    if (url === 'config.json') return json({ api_key: 'browser-key' });
    if (url === '/accounts/session/logout') {
      this.user = '';
      return new Response(null, { status: 204 });
    }
    if (url.startsWith('/accounts/session/')) return this.user ? json({ user_id: this.user, token: this.user }) : json({}, 401);
    const mine = Object.entries(this.companies).flatMap(([id, people]) => (people[this.user] ? [{ id, role: people[this.user]! }] : []));
    if (url === '/companies/mine') return json({ items: [] });
    if (url === '/companies/memberships') return json({ items: mine.map(({ id, role }) => ({ company: { id, name: id.toUpperCase(), tax_number: '', address: {} }, role })) });
    const [, peopleOf] = /^\/companies\/([^/]+)\/people$/.exec(url) ?? [];
    if (peopleOf) return this.peopleDown ? refuse(503) : json({ items: Object.entries(this.companies[peopleOf]!).map(([user_id, role]) => ({ user_id, name: `Name of ${user_id}`, role, since: '2026-12-01T10:00:00Z' })) });
    const [, companyId, id] = /^\/store\/companies\/([^/]+)\/orders\/([^/]+)$/.exec(url) ?? [];
    if (!companyId || !id) return refuse(404);
    await this.held;
    if (this.refuse) return this.refuse();
    const role = this.companies[companyId]?.[this.user];
    if (role === undefined || role === 'buyer') return refuse(403, 'company_orders_not_allowed: words');
    const orders = this.orders[companyId] ?? [];
    if (id !== 'list') {
      const found = orders.find((one) => one.id === id);
      return found ? json(found) : refuse(404, 'no such order');
    }
    const { cursor } = JSON.parse(init.body as string) as { cursor: string };
    this.cursors.push(cursor);
    const from = Number(cursor || 0);
    const next = from + this.pageSize;
    return json({ items: orders.slice(from, next), next_cursor: next < orders.length ? String(next) : '' });
  };
}

let shop: Shop;
let session: { close: () => void } | undefined;
async function open(path = '/account/company', lang: 'en' | 'pl' = 'en') {
  vi.resetModules();
  const { routes } = await import('../src/live/routes');
  ({ session } = await import('../src/live/account/session'));
  const { useSettings } = await import('../src/state/settings');
  useSettings.setState({ lang });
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
  session?.close();
  vi.unstubAllGlobals();
  localStorage.clear();
  sessionStorage.clear();
});

const press = (name: string) => act(async () => void fireEvent.click(await screen.findByRole('button', { name })));
const card = async (number: string) => (await screen.findByRole('link', { name: `Order K-${number}` })).closest('article')!;
const says = (number: string, text: string) => waitFor(async () => expect((await card(number)).textContent).toContain(text));
const section = () => screen.queryByRole('region', { name: 'Orders of the company' });
const settle = () => act(() => new Promise((done) => setTimeout(done, 30)));

it.each(['accountant', 'manager'] as const)('a %s sees every order of the company with its maker', async (role) => {
  shop.companies.acme!.ann = role;
  await open();
  await says('3', 'Ordered by: Name of bob');
  await says('3', '€30.00 net · €36.90 gross');
  await says('3', 'Knife a × 2');
  await says('2', 'Ordered by: a former person');
  await says('2', 'Refunded from this order: €5.00');
  await says('1', 'Ordered by: Name of ann (you)');
  await says('1', 'The payment is not confirmed yet');
});

it('a buyer has no such list, and no page of an order made by somebody else', async () => {
  shop.companies.acme!.ann = 'buyer';
  await open();
  await screen.findByText('Your limit for one order');
  await settle();
  expect(section()).toBeNull();
  cleanup();
  session?.close();
  await open('/account/company/acme/orders/3');
  await screen.findByText('There is no such order here');
  expect(shop.cursors).toEqual([]);
});

it.each([404, 403])('an older service or key that answers %i has no orders and no error', async (status) => {
  shop.refuse = () => refuse(status);
  await open();
  await screen.findByText('Name of bob');
  await waitFor(() => expect(section()).toBeNull());
  expect(screen.queryByRole('alert')).toBeNull();
});

it('without an answer says so and tries again', async () => {
  shop.refuse = () => refuse(503, 'company_no_answer: words');
  await open();
  await screen.findByText('The orders of the company did not load');
  shop.refuse = undefined;
  await press('Try again');
  await card('3');
});

it('a role taken away meanwhile takes the orders with it', async () => {
  shop.pageSize = 2;
  await open();
  await card('2');
  shop.companies.acme!.ann = 'buyer';
  await press('Show more');
  await waitFor(() => expect(section()).toBeNull());
  expect(document.body.textContent).not.toMatch(/K-3|Name of bob/);
});

it('shows more by the cursor, once each', async () => {
  shop.pageSize = 2;
  await open();
  await card('2');
  expect(screen.queryByRole('link', { name: 'Order K-1' })).toBeNull();
  await press('Show more');
  await card('1');
  expect(screen.queryByRole('button', { name: 'Show more' })).toBeNull();
  expect(shop.cursors).toEqual(['', '2']);
});

it('calls nobody a former person while the list of people did not load', async () => {
  shop.peopleDown = true;
  await open();
  await says('2', 'Ordered by: the name did not load');
  expect(document.body.textContent).not.toContain('a former person');
});

it('the page of an order has its maker, the net, VAT and gross amounts and what was refunded', async () => {
  const router = await open();
  await card('2');
  await act(async () => void fireEvent.click(screen.getByRole('link', { name: 'Order K-2' })));
  await screen.findByRole('heading', { name: 'Order K-2' });
  expect(router.state.location.pathname).toBe('/account/company/acme/orders/2');
  await screen.findByText('Ordered by: a former person');
  screen.getByText('€20.00 net (€24.60 gross)');
  const summary = screen.getByRole('region', { name: 'Order summary' }).textContent;
  for (const text of ['Delivery€10.00 net (€12.30 gross)', 'Total net€30.00', 'Total, gross€36.90', 'Including VAT: €6.90']) expect(summary).toContain(text);
  screen.getByText('Refunded from this order: €5.00');
});

it('the way back leads to the company of the order, also after a reload', async () => {
  shop.companies = { bolt: { ann: 'manager' }, acme: { ann: 'accountant', bob: 'buyer' } };
  const router = await open('/account/company/acme/orders/2');
  const back = await screen.findByRole('link', { name: 'Back to the company' });
  await act(async () => void fireEvent.click(back));
  await card('3');
  expect(screen.getByLabelText<HTMLSelectElement>('Which company').value).toBe('acme');
  const { pathname, search } = router.state.location;
  cleanup();
  session?.close();
  await open(pathname + search);
  await card('3');
  await act(async () => void fireEvent.change(screen.getByLabelText('Which company'), { target: { value: 'bolt' } }));
  await screen.findByText('No orders yet');
});

it('the page of an order is in Polish too', async () => {
  await open('/account/company/acme/orders/2', 'pl');
  await screen.findByRole('heading', { name: 'Zamówienie K-2' });
  await screen.findByText('Zamawia: była osoba');
});

it('an unknown order, one of another company and an unknown company are told alike', async () => {
  shop.companies.bolt = { eve: 'manager' };
  shop.orders.bolt = [order('9', 'eve')];
  for (const path of ['acme/orders/9', 'bolt/orders/9', 'none/orders/1']) {
    await open(`/account/company/${path}`);
    await screen.findByText('There is no such order here');
    expect(document.body.textContent).not.toMatch(/K-9|BOLT/);
    cleanup();
    session?.close();
  }
});

it.each([
  ['/account/company', 'link'],
  ['/account/company/acme/orders/3', 'heading'],
] as const)('%s goes from loading over loaded to signed out, and leaves nothing behind', async (path, role) => {
  let answer = () => {};
  shop.held = new Promise<void>((done) => (answer = done));
  const router = await open(path);
  await within(await screen.findByRole('main')).findByLabelText('Loading…');
  await settle();
  expect(screen.queryByRole(role, { name: 'Order K-3' })).toBeNull();
  await act(async () => answer());
  await screen.findByRole(role, { name: 'Order K-3' });
  await screen.findAllByText('Ordered by: Name of bob');
  shop.user = '';
  const other = new BroadcastChannel('kovan-session');
  await act(async () => other.postMessage('out'));
  await waitFor(() => expect(router.state.location.pathname).toBe('/signin'));
  other.close();
  expect(document.body.textContent).not.toMatch(/ACME|bob|K-3/);
  expect(JSON.stringify([{ ...localStorage }, { ...sessionStorage }])).not.toMatch(/acme|bob/i);
});

it('the next account sees nothing of the one before', async () => {
  shop.companies.bolt = { eve: 'manager' };
  shop.orders.bolt = [order('9', 'eve')];
  await open();
  await card('3');
  shop.user = 'eve';
  const other = new BroadcastChannel('kovan-session');
  await act(async () => other.postMessage('in'));
  await card('9');
  other.close();
  expect(document.body.textContent).not.toMatch(/ACME|bob|K-3/);
});

it('has a way from the top of the page to the orders, and none where there are no orders to see', async () => {
  await open();
  await card('3');
  await press('Orders of the company');
  expect(document.activeElement).toBe(section());
  cleanup();
  shop.refuse = () => refuse(404);
  await open();
  await waitFor(() => expect(section()).toBeNull());
  await waitFor(() => expect(screen.queryByRole('button', { name: 'Orders of the company' })).toBeNull());
});

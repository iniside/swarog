import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { createMemoryRouter, RouterProvider } from 'react-router';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { CartLine } from '../src/live/cart';
import { approval as request, json, netOf, refuse, SOON } from './live-fixtures';

type Lines = { product_id: string; quantity: number }[];
type Body = Record<string, unknown> & { lines: Lines };
const word = (reason: string, status = 409) => refuse(status, `${reason}: words: with colons`);

/** The store as far as a buyer over the limit needs it. The keys of the requests are kept as it keeps them. */
class Shop {
  user = 'ann';
  companies = [{ id: 'c1', name: 'Acme' }, { id: 'c2', name: 'Bolt' }];
  limit?: { amount: number; currency: string } = { amount: 5000, currency: 'EUR' };
  requests: ReturnType<typeof request>[] = [];
  keys = new Map<string, { contents: string; id: string }>();
  offSale = new Set<string>();
  price = 900;
  /** Answered by the calls of the requests instead. */
  refuse?: (url: string) => Response | undefined;
  refuseQuote?: () => Response;
  loseSending = false;
  calls: { route: string; body: Body }[] = [];
  made = (part: string) => this.calls.filter(({ route }) => route.includes(part)).map(({ body }) => body);

  private total = (lines: Lines) => lines.reduce((sum, l) => sum + l.quantity * this.price, 0) + 1500;

  private quote({ lines, delivery_method: method }: Body) {
    if (this.refuseQuote) return this.refuseQuote();
    const sold = lines.filter((l) => !this.offSale.has(l.product_id));
    const total = this.total(sold) - (method ? 0 : 1500);
    const over = this.limit && netOf(total) > this.limit.amount;
    return json({
      currency: 'EUR',
      lines: sold.map((l) => ({ ...l, public_price: 1000, unit_price: this.price, total: this.price * l.quantity, net_price: netOf(this.price), net_total: netOf(this.price * l.quantity) })),
      left_out: lines.flatMap((l, at) => (this.offSale.has(l.product_id) ? [at] : [])),
      products_total: this.total(sold) - 1500,
      ...(method ? { delivery: 1500, delivery_net: netOf(1500) } : {}),
      total,
      ...(over && { obstacle: { reason: 'company_over_limit', lines: [], delivery: false, limit: this.limit } }),
      vat: { net: netOf(total), vat: total - netOf(total), gross: total, rates: [] },
    });
  }

  private changed = (now: ReturnType<typeof request>) => refuse(409, `company_approval_changed: the request is ${now.state} at revision ${now.revision}`);

  private send(body: Body, was?: ReturnType<typeof request>) {
    const { idempotency_key: key, shown_total: shown, note } = body as Body & { idempotency_key: string };
    const contents = JSON.stringify([body.lines, body.delivery_method, note, was?.id, body.seen_revision]);
    const known = this.keys.get(key);
    if (known && known.contents !== contents) return word('key_used');
    if (!known) {
      if (was && (was.state !== body.seen_state || was.revision !== body.seen_revision)) return this.changed(was);
      if (shown !== this.total(body.lines)) return word('total_changed');
      if (!this.limit || netOf(this.total(body.lines)) <= this.limit.amount) return word('company_approval_not_needed');
      const made = request(was?.id ?? `r${this.requests.length + 1}`, { note, revision: (was?.revision ?? 0) + 1 }, body.lines);
      this.requests = [made, ...this.requests.filter(({ id }) => id !== made.id)];
      this.keys.set(key, { contents, id: made.id });
    }
    if (this.loseSending) {
      this.loseSending = false;
      throw new TypeError('network');
    }
    return json(this.requests.find(({ id }) => id === this.keys.get(key)!.id), was ? 200 : 201);
  }

  fetch = async (url: string, init: RequestInit = {}): Promise<Response> => {
    const body = (init.body ? JSON.parse(init.body as string) : {}) as Body;
    this.calls.push({ route: `${init.method ?? 'GET'} ${url}`, body });
    if (url === 'config.json') return json({ api_key: 'browser-key' });
    if (url === '/accounts/session/logout') {
      this.user = '';
      return new Response(null, { status: 204 });
    }
    if (url.startsWith('/accounts/session/')) return this.user ? json({ user_id: this.user, token: this.user }) : json({}, 401);
    if (url === '/companies/mine') return json({ items: this.companies });
    if (url === '/companies/memberships') return json({ items: this.companies.map((company) => ({ company, role: 'buyer' })) });
    if (url === '/store/company/quote') return this.quote(body);
    if (url === '/store/products/check') return json((body.product_ids as string[]).map((id) => ({ product_id: id, price: 1000, currency: 'EUR', on_sale: true, available: 50 })));
    if (url === '/store/delivery-methods') return json([{ key: 'courier', names: { en: 'Courier' }, price: 1500, currency: 'EUR', estimated_days: 2 }]);
    if (url === '/store/payment-providers') return json([{ provider: 'stripe' }]);
    const [, companyId, id, action] = /^\/store\/companies\/([^/]+)\/my-approvals(?:\/([^/]+))?(?:\/(\w+))?$/.exec(url) ?? [];
    if (!companyId) return refuse(404);
    const refused = this.refuse?.(url);
    if (refused) return refused;
    if (!this.companies.some((one) => one.id === companyId)) return word('company_not_allowed', 403);
    if (id === undefined) return this.send(body);
    const own = this.requests.filter((one) => one.company_id === companyId && one.user_id === this.user);
    if (id === 'list') return json({ items: own, next_cursor: '' });
    const found = own.find((one) => one.id === id);
    if (!found) return refuse(404, 'no such request');
    if (action === 'revise') return this.send(body, found);
    if (action === 'withdraw') {
      if (found.state !== body.seen_state || found.revision !== body.seen_revision) return this.changed(found);
      Object.assign(found, { state: 'withdrawn', expires_at: undefined });
    }
    return json(found);
  };
}

const loadApp = async () => ({
  ...(await import('../src/live/routes')),
  ...(await import('../src/live/account/session')),
  ...(await import('../src/live/cart')),
  ...(await import('../src/live/company')),
  ...(await import('../src/live/checkout/draft')),
  ...(await import('../src/state/settings')),
});
let app: Awaited<ReturnType<typeof loadApp>>;
let shop: Shop;

beforeEach(async () => {
  shop = new Shop();
  vi.stubGlobal('fetch', shop.fetch);
  vi.resetModules();
  app = await loadApp();
  app.useSettings.setState({ lang: 'en' });
  app.session.start();
  await waitFor(() => expect(app.useBuying.getState().read).toBe('ready'));
  app.chooseCompany('c1');
});
afterEach(() => {
  cleanup();
  app.session.close();
  vi.unstubAllGlobals();
  localStorage.clear();
  sessionStorage.clear();
});

function open(path: string) {
  const router = createMemoryRouter(app.routes, { initialEntries: [path] });
  render(<RouterProvider router={router} />);
  return router;
}
const main = () => within(screen.getByRole('main'));
const button = (name: string) => main().findByRole<HTMLButtonElement>('button', { name });
const press = async (name: string) => {
  await waitFor(async () => expect((await button(name)).disabled).toBe(false));
  await act(async () => void fireEvent.click(await button(name)));
};
const heading = (name: string | RegExp) => main().findByRole('heading', { name });
const type = (label: string, value: string) => fireEvent.change(main().getByLabelText(label), { target: { value } });
const page = (id: string) => `/account/company/c1/requests/${id}`;

const cart: CartLine[] = [{ productId: 'a', familyId: 'f', name: 'Knife a', names: {}, axes: [], price: 1000, currency: 'EUR', source: 'fake', quantity: 10 }];
/** The last step for a cart of 105.00 gross, over the limit of 50.00 net. */
async function review() {
  app.useCart.setState({ lines: cart });
  app.setDraft({ email: 'ann@example.com', address: { recipient: 'Ann Smith', line1: 'Prosta 1', line2: '', postal_code: '00-001', city: 'Warsaw', country: 'PL', phone: '' }, method: 'courier' });
  const router = open('/checkout/review');
  await heading('Send for approval');
  return router;
}

describe('sending from the checkout', () => {
  it('sends the cart, the total and the note, opens the request and leaves the cart as it is', async () => {
    const router = await review();
    expect(main().queryByRole('button', { name: 'Order with obligation to pay' })).toBeNull();
    expect(main().queryByRole('region', { name: 'Payment' })).toBeNull();
    type('Note for the manager', '  For the new kitchen ');
    expect(JSON.stringify([{ ...localStorage }, { ...sessionStorage }])).not.toContain('kitchen');
    await press('Send for approval');
    await main().findByText('The request was sent');
    expect(router.state.location.pathname).toBe(page('r1'));
    expect(shop.made('POST /store/companies/c1/my-approvals')).toEqual([{ lines: [{ product_id: 'a', quantity: 10 }], idempotency_key: expect.any(String), delivery_method: 'courier', shown_total: 10500, note: 'For the new kitchen' }]);
    expect(app.useCart.getState().lines).toEqual(cart);
    expect(shop.made('/store/checkout')).toEqual([]);
    await heading('Your note');
    main().getByText('For the new kitchen');
    await waitFor(() => expect(router.state.location.state).toBeNull());
  });

  it('after a lost answer repeats the same request, and a changed note is another one', async () => {
    await review();
    shop.loseSending = true;
    await press('Send for approval');
    await main().findByText('We do not know whether the request was sent');
    await press('Send for approval');
    await main().findByText('The request was sent');
    expect(shop.requests).toHaveLength(1);
    cleanup();
    await review();
    shop.loseSending = true;
    await press('Send for approval');
    await main().findByText('We do not know whether the request was sent');
    type('Note for the manager', 'Other');
    await press('Send for approval');
    await main().findByText('The request was sent');
    expect(new Set(shop.made('POST /store/companies/c1/my-approvals').map((body) => body.idempotency_key)).size).toBe(3);
  });

  it.each([
    ['company_approvals_full', () => word('company_approvals_full'), 'You have as many open requests', true],
    ['key_used', () => word('key_used'), 'already has a request from this attempt', true],
    ['company_no_answer', () => word('company_no_answer', 503), 'The company could not be checked', false],
    ['an older service', () => refuse(404), 'this shop takes no requests for approval now', false],
    ['a key without the call', () => refuse(403), 'this shop takes no requests for approval now', false],
    ['another refusal', () => refuse(409, 'products of two sources'), 'The shop does not take it as it is now', false],
  ])('refused with %s says so and keeps the note', async (_name, answer, words, toRequests) => {
    await review();
    type('Note for the manager', 'Kitchen');
    shop.refuse = answer;
    await press('Send for approval');
    const alert = (await main().findByText('The request was not sent')).closest('[tabindex]')!;
    expect(alert.textContent).toContain(words);
    expect(document.activeElement).toBe(alert);
    expect(within(alert as HTMLElement).queryByRole('link', { name: 'See your requests' }) !== null).toBe(toRequests);
    await heading('Send for approval');
    expect(main().getByLabelText<HTMLTextAreaElement>('Note for the manager').value).toBe('Kitchen');
  });

  it('refused for a changed total shows the new one, which the next press sends', async () => {
    await review();
    shop.price = 950;
    await press('Send for approval');
    await main().findByText(/A price or the delivery has just changed/);
    await waitFor(() => expect(screen.getByRole('region', { name: 'Order summary' }).textContent).toContain('€110.00'));
    await press('Send for approval');
    await main().findByText('The request was sent');
    expect(shop.made('POST /store/companies/c1/my-approvals').map((body) => body.shown_total)).toEqual([10500, 11000]);
  });

  it('not needed any more gives the order button back and says why', async () => {
    await review();
    shop.limit = undefined;
    await press('Send for approval');
    await main().findByText('You may order this yourself now, without an approval.');
    await button('Order with obligation to pay');
    expect(main().queryByRole('button', { name: 'Send for approval' })).toBeNull();
  });

  it('for another company starts without the note and what was told', async () => {
    await review();
    type('Note for the manager', 'Kitchen');
    shop.refuse = () => word('company_approvals_full');
    await press('Send for approval');
    await main().findByText('The request was not sent');
    fireEvent.change(screen.getByLabelText('You buy'), { target: { value: 'c2' } });
    await main().findByText('You are buying for Bolt');
    await heading('Send for approval');
    expect(main().getByLabelText<HTMLTextAreaElement>('Note for the manager').value).toBe('');
    expect(main().queryByText('The request was not sent')).toBeNull();
  });

  it('takes no note over 1000 bytes', async () => {
    await review();
    type('Note for the manager', 'ż'.repeat(501));
    main().getByText('This note is too long.');
    expect((await button('Send for approval')).disabled).toBe(true);
    type('Note for the manager', 'ż'.repeat(500));
    expect((await button('Send for approval')).disabled).toBe(false);
  });

  it('is offered in Polish', async () => {
    await review();
    act(() => app.useSettings.setState({ lang: 'pl' }));
    await button('Wyślij do akceptacji');
    main().getByLabelText('Notatka dla kierownika');
  });
});

describe('the list', () => {
  it('has the requests for the chosen company, each with its state and a way to it', async () => {
    shop.requests = [request('r2', { state: 'approved', revision: 2 }), request('r1', { state: 'rejected' }), request('r9', { user_id: 'bob' }), request('r3', { company_id: 'c2' })];
    const router = open('/account/company/requests');
    const list = within(await main().findByRole('list', { name: 'Requests for approval' }));
    expect(list.getAllByRole('article').map((card) => card.textContent)).toEqual([expect.stringMatching(/Version 2Approved.*Knife a × 10.*€85\.37 net · €105\.00 gross/), expect.stringContaining('Rejected')]);
    fireEvent.change(screen.getByLabelText('You buy'), { target: { value: 'c2' } });
    await waitFor(() => expect(main().getAllByRole('article')).toHaveLength(1));
    await act(async () => void fireEvent.click(main().getByRole('link', { name: /^Request from/ })));
    expect(router.state.location.pathname).toBe('/account/company/c2/requests/r3');
    await main().findByText('For the company: Bolt');
  });

  it('is empty until something was sent', async () => {
    open('/account/company/requests');
    await main().findByText('You have sent no requests yet');
  });

  it.each([404, 403])('of an older service or key that answers %i is told as not there', async (status) => {
    shop.refuse = () => refuse(status);
    open('/account/company/requests');
    await main().findByText('This shop takes no requests for approval now');
  });

  it('without an answer says so and is read again', async () => {
    shop.refuse = () => word('company_no_answer', 503);
    open('/account/company/requests');
    await main().findByText('Your requests did not load');
    shop.refuse = undefined;
    await press('Try again');
    await main().findByText('You have sent no requests yet');
  });
});

describe('one request', () => {
  it.each([
    ['waiting', {}, 'Waiting for a manager', ['Change it', 'Withdraw it'], /It waits until 30 Dec 2026/],
    ['changes_wanted', { decision: { verdict: 'changes_wanted', decided_at: SOON, comment: 'Fewer, please' } }, 'Changes wanted', ['Change it', 'Withdraw it'], /Fewer, please/],
    ['approved', { decision: { verdict: 'approved', decided_at: SOON } }, 'Approved', ['Withdraw it'], /good until 30 Dec 2026.*Without a comment/],
    ['ordered', { expires_at: undefined, order_id: 'o7' }, 'Ordered', [], /You made an order with this approval/],
    ['rejected', { expires_at: undefined, decision: { verdict: 'rejected', decided_at: SOON, comment: 'Not this year' } }, 'Rejected', [], /Not this year/],
    ['withdrawn', { expires_at: undefined }, 'Withdrawn', [], /You took this request back/],
    ['expired', {}, 'Run out', [], /The time for it has passed/],
  ])('that is %s shows how it stands and what may be done', async (state, extra, label, ways, text) => {
    shop.requests = [request('r1', { state, ...extra })];
    open(page('r1'));
    await main().findByText(label);
    expect(main().queryAllByRole('button').map((one) => one.textContent)).toEqual(ways);
    expect(screen.getByRole('main').textContent).toMatch(text);
    expect(main().queryByRole('link', { name: 'See the order' })?.getAttribute('href')).toBe(state === 'ordered' ? '/orders/o7' : undefined);
    const summary = main().getByRole('region', { name: 'Order summary' }).textContent;
    for (const amount of ['Sum of products, gross€90.00', 'Courier€12.20 net (€15.00 gross)', 'Total net€85.37', '€105.00']) expect(summary).toContain(amount);
    main().getByText('Your limit then: €50.00 net for one order, with delivery.');
  });

  it('is withdrawn after a question', async () => {
    shop.requests = [request('r1', { state: 'approved' })];
    open(page('r1'));
    await press('Withdraw it');
    const dialog = within(await screen.findByRole('dialog'));
    expect(shop.made('/withdraw')).toEqual([]);
    await act(async () => void fireEvent.click(dialog.getByRole('button', { name: 'Withdraw it' })));
    await main().findByText('The request was withdrawn');
    expect(shop.made('/withdraw')).toEqual([{ seen_state: 'approved', seen_revision: 1 }]);
    main().getByText('Withdrawn');
    expect(screen.queryByRole('dialog')).toBeNull();
  });

  it('decided meanwhile is not withdrawn but shown as it stands', async () => {
    shop.requests = [request('r1')];
    open(page('r1'));
    await press('Withdraw it');
    shop.requests = [request('r1', { state: 'rejected' })];
    await act(async () => void fireEvent.click(within(await screen.findByRole('dialog')).getByRole('button', { name: 'Withdraw it' })));
    await main().findByText('The request changed meanwhile, so nothing was done');
    main().getByText('Rejected');
    expect(screen.queryByRole('dialog')).toBeNull();
  });

  it('read anew while the question is open is not withdrawn, since the question was about the earlier one', async () => {
    shop.requests = [request('r1')];
    open(page('r1'));
    await press('Change it');
    shop.refuse = (url) => (url.endsWith('/revise') ? word('company_approval_changed') : refuse(503));
    await press('Send the changed request');
    await main().findByText('This request may be out of date');
    await press('Leave it as it was');
    let answer = () => {};
    shop.refuse = undefined;
    const { fetch } = globalThis;
    vi.stubGlobal('fetch', async (url: string, init: RequestInit) => {
      if (url.endsWith('/my-approvals/r1')) await new Promise<void>((done) => (answer = done));
      return fetch(url, init);
    });
    await press('Try again');
    await press('Withdraw it');
    await screen.findByRole('dialog');
    shop.requests = [request('r1', { state: 'approved', revision: 2 })];
    await act(async () => answer());
    await main().findByText('The request changed meanwhile, so nothing was done');
    main().getByText('Approved');
    expect(screen.queryByRole('dialog')).toBeNull();
    expect(shop.made('/withdraw')).toEqual([]);
  });

  it('is changed from its own lines and sent as the next version', async () => {
    app.useCart.setState({ lines: cart });
    shop.requests = [request('r1', { state: 'changes_wanted', note: 'Kitchen' }, [{ product_id: 'a', quantity: 10 }, { product_id: 'b', quantity: 4 }])];
    open(page('r1'));
    await press('Change it');
    type('Quantity: Knife a', '0');
    main().getByText('Write a whole number from 1 to 1000.');
    expect((await button('Send the changed request')).disabled).toBe(true);
    type('Quantity: Knife a', '8');
    await act(async () => void fireEvent.click(main().getByRole('button', { name: 'Remove: Knife b' })));
    await main().findByText('€87.00', undefined, { timeout: 3000 });
    await press('Send the changed request');
    await main().findByText('The changed request was sent');
    expect(shop.made('/revise')).toEqual([{ seen_state: 'changes_wanted', seen_revision: 1, lines: [{ product_id: 'a', quantity: 8 }], idempotency_key: expect.any(String), delivery_method: 'courier', shown_total: 8700, note: 'Kitchen' }]);
    main().getByText('Waiting for a manager');
    main().getByText(/^Version 2/);
    expect(app.useCart.getState().lines).toEqual(cart);
  });

  it('keeps the focus on the page while it is changed', async () => {
    shop.requests = [request('r1', {}, [{ product_id: 'a', quantity: 10 }, { product_id: 'b', quantity: 4 }])];
    open(page('r1'));
    await press('Change it');
    const title = await heading('Change the request');
    expect(document.activeElement).toBe(title);
    main().getByRole('button', { name: 'Remove: Knife b' }).focus();
    await press('Remove: Knife b');
    expect(document.activeElement).toBe(title);
    await press('Leave it as it was');
    expect(document.activeElement).toBe(await button('Change it'));
  });

  it('changed meanwhile and not read again does not say how it stands', async () => {
    shop.requests = [request('r1')];
    open(page('r1'));
    await press('Withdraw it');
    shop.refuse = (url) => (url.endsWith('/withdraw') ? word('company_approval_changed') : refuse(503));
    await act(async () => void fireEvent.click(within(await screen.findByRole('dialog')).getByRole('button', { name: 'Withdraw it' })));
    await main().findByText('The request changed meanwhile, so nothing was done');
    main().getByText('This request may be out of date');
    expect(main().queryByText('This is how it stands now.')).toBeNull();
  });

  it('decided while it was being changed is not sent, and shown as it stands', async () => {
    shop.requests = [request('r1')];
    open(page('r1'));
    await press('Change it');
    shop.requests = [request('r1', { state: 'approved' })];
    await press('Send the changed request');
    await main().findByText('The request changed meanwhile, so nothing was done');
    main().getByText('Approved');
    expect(main().queryByRole('button', { name: 'Send the changed request' })).toBeNull();
  });

  it('cannot be sent again with a product off sale, within the limit, or without a price', async () => {
    shop.requests = [request('r1', {}, [{ product_id: 'a', quantity: 10 }, { product_id: 'b', quantity: 10 }])];
    shop.offSale.add('b');
    open(page('r1'));
    await press('Change it');
    await main().findByText('Not on sale any more. Remove it.', undefined, { timeout: 3000 });
    const send = await button('Send the changed request');
    expect(send.disabled).toBe(true);
    await act(async () => void fireEvent.click(main().getByRole('button', { name: 'Remove: Knife b' })));
    await waitFor(() => expect(send.disabled).toBe(false), { timeout: 3000 });
    type('Quantity: Knife a', '1');
    await main().findByText('This is within your limit now', undefined, { timeout: 3000 });
    expect(send.disabled).toBe(true);
    shop.refuseQuote = () => word('company_no_answer', 503);
    type('Quantity: Knife a', '20');
    await main().findByText('The company could not be checked', undefined, { timeout: 3000 });
    expect(send.disabled).toBe(true);
    shop.refuseQuote = undefined;
    await press('Try again');
    await waitFor(() => expect(send.disabled).toBe(false), { timeout: 3000 });
  });

  it('that is not there, of somebody else and of an unknown company are told alike', async () => {
    shop.requests = [request('r9', { user_id: 'bob' })];
    for (const path of [page('r8'), page('r9'), '/account/company/none/requests/r9']) {
      open(path);
      await heading('There is no such request here');
      expect(document.body.textContent).not.toMatch(/Knife|bob/);
      cleanup();
    }
  });

  it('without an answer says so and is read again', async () => {
    shop.requests = [request('r1')];
    shop.refuse = () => refuse(503);
    open(page('r1'));
    await main().findByText('The request did not load');
    shop.refuse = undefined;
    await press('Try again');
    await main().findByText('Waiting for a manager');
  });

  it('is shown in Polish', async () => {
    shop.requests = [request('r1', { state: 'changes_wanted' })];
    app.useSettings.setState({ lang: 'pl' });
    open(page('r1'));
    await main().findByText('Do poprawy');
    await button('Wycofaj');
    main().getByText(/Kurier/);
  });

  it('goes away with the sign-out and leaves nothing behind', async () => {
    shop.requests = [request('r1', { note: 'Kitchen' })];
    const router = open(page('r1'));
    await main().findByText('Kitchen');
    await act(async () => void (await app.session.signOut()));
    await waitFor(() => expect(router.state.location.pathname).toBe('/signin'));
    expect(document.body.textContent).not.toMatch(/Acme|Knife|Kitchen/);
    expect(JSON.stringify([{ ...localStorage }, { ...sessionStorage }])).not.toMatch(/Kitchen|r1/);
  });
});

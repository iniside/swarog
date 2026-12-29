import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { createMemoryRouter, RouterProvider } from 'react-router';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { json, refuse } from './live-fixtures';

type Role = 'manager' | 'buyer' | 'accountant';
interface Person {
  user_id: string;
  name?: string;
  display_name?: string;
  role: Role;
  since: string;
  order_limit?: { amount: number; currency: string };
}
const person = (user_id: string, role: Role, extra: Partial<Person> = {}): Person => ({ user_id, name: user_id[0]!.toUpperCase() + user_id.slice(1), role, since: '2026-12-01T10:00:00Z', ...extra });
const word = (reason: string, status: number) => refuse(status, `${reason}: words: with colons`);
const none = () => new Response(null, { status: 204 });

/** `companies` with the rules of a manager's changes; the companies are keyed by id. */
class Shop {
  user = 'ann';
  people: Record<string, Person[]> = { acme: [person('ann', 'manager'), person('bob', 'buyer', { order_limit: { amount: 200050, currency: 'EUR' } }), person('cyd', 'accountant')] };
  /** The status of these calls instead of an answer. */
  membershipsDown?: number;
  peopleDown?: number;
  changeDown?: number;
  /** A change is answered when this settles. */
  changeHeld?: Promise<void>;
  /** The next change is carried out and its answer is lost. */
  lose = false;
  currencies = ['EUR'];
  /** The memberships are answered when this settles. */
  held?: Promise<void>;
  changes: { route: string; body: unknown }[] = [];

  private mine = () => Object.entries(this.people).flatMap(([id, people]) => people.filter((one) => one.user_id === this.user).map((one) => ({ id, one })));
  private company = (id: string) => ({ id, name: id[0]!.toUpperCase() + id.slice(1), tax_number: '5260250274', address: { line1: 'Hutnicza 3', line2: '', postal_code: '40-241', city: 'Katowice', country: 'PL' } });

  private change(method: string, id: string, userId: string, what: string | undefined, body: Record<string, unknown>): Response {
    const people = this.people[id] ?? [];
    const me = people.find((one) => one.user_id === this.user);
    const other = people.find((one) => one.user_id === userId);
    if (this.changeDown) return refuse(this.changeDown);
    if (!me) return refuse(404, 'no such company');
    if (me.role !== 'manager') return word('not_a_manager', 403);
    if (me === other) return word('own_person', 403);
    if (!other) return word('no_person', 404);
    if (what === 'limit' && other.role !== 'buyer') return word('limit_only_for_buyer', 409);
    if (what === undefined) this.people[id] = people.filter((one) => one !== other);
    if (what === 'role') Object.assign(other, { role: body.role }, body.role !== 'buyer' && { order_limit: undefined });
    if (what === 'name') other.name = (body.name as string) || undefined;
    if (what === 'limit') other.order_limit = method === 'DELETE' ? undefined : (body.limit as Person['order_limit']);
    return none();
  }

  fetch = async (url: string, init: RequestInit = {}): Promise<Response> => {
    const method = init.method ?? 'GET';
    if (url === 'config.json') return json({ api_key: 'browser-key' });
    if (url === '/accounts/session/logout') {
      this.user = '';
      return none();
    }
    if (url.startsWith('/accounts/session/')) return this.user ? json({ user_id: this.user, token: this.user }) : json({}, 401);
    if (url === '/accounts/me') return this.user ? json({ identities: [{ provider: 'password', subject: `${this.user}@example.com` }] }) : refuse(401);
    if (url === '/accounts/customer-profile') return json({ contact_email: 'ann@example.com', first_name: 'Ann', last_name: '', phone: '', language: 'en' });
    if (url === '/companies/mine') return json({ items: this.mine().filter(({ one }) => one.role !== 'accountant').map(({ id }) => this.company(id)) });
    if (url === '/companies/memberships') {
      await this.held;
      if (this.membershipsDown) return refuse(this.membershipsDown);
      return json({ items: this.mine().map(({ id, one }) => ({ company: this.company(id), role: one.role, order_limit: one.order_limit ?? null })) });
    }
    if (url === '/store/delivery-methods') return json(this.currencies.map((currency) => ({ key: currency, names: {}, price: 1500, currency, estimated_days: 2 })));
    const [, id, userId, what] = /^\/companies\/([^/]+)\/people(?:\/([^/]+)(?:\/(\w+))?)?$/.exec(url) ?? [];
    if (id && !userId) {
      if (this.peopleDown) return refuse(this.peopleDown);
      const role = this.people[id]?.find((one) => one.user_id === this.user)?.role;
      return role === undefined ? refuse(404) : role === 'buyer' ? refuse(403) : json({ items: this.people[id] });
    }
    if (id && userId) {
      const body = init.body ? (JSON.parse(init.body as string) as Record<string, unknown>) : {};
      this.changes.push({ route: `${method} ${url}`, body });
      await this.changeHeld;
      const answer = this.change(method, id, userId, what, body);
      if (this.lose) {
        this.lose = false;
        throw new TypeError('network');
      }
      return answer;
    }
    return refuse(404);
  };
}

const loaded: { close: () => void }[] = [];
let shop: Shop;
let app: { session: { close: () => void }; useSettings: { setState: (state: { lang: 'en' | 'pl' }) => void } };

async function open(path = '/account/company') {
  cleanup();
  vi.resetModules();
  const { routes } = await import('../src/live/routes');
  const { session } = await import('../src/live/account/session');
  const { useSettings } = await import('../src/state/settings');
  useSettings.setState({ lang: 'en' });
  loaded.push(session);
  app = { session, useSettings };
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

const main = () => within(screen.getByRole('main'));
const press = (name: string) => act(async () => void fireEvent.click(screen.getByRole('button', { name })));
const start = async (name: string) => {
  await screen.findByRole('button', { name });
  await press(name);
  return within(screen.getByRole('dialog', { name }));
};
const inDialog = (name: string) => act(async () => void fireEvent.click(within(screen.getByRole('dialog')).getByRole('button', { name })));
const type = (label: string | RegExp, value: string) => fireEvent.change(screen.getByLabelText(label), { target: { value } });
const row = async (name: string) => (await screen.findByText(name, { selector: 'td span' })).closest('tr')!.textContent;
const closed = () => waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
const entry = () => screen.queryByRole('link', { name: 'Company' });
const settle = () => act(() => new Promise((done) => setTimeout(done, 30)));

describe('the page of a company', () => {
  it('shows a manager everybody, with changes for all but themselves', async () => {
    await open();
    expect(await row('Bob')).toContain('€2,000.50 net, with delivery');
    expect(await row('Ann')).toContain('Another manager can change you');
    expect(entry()).toBeTruthy();
    main().getByText('5260250274');
    main().getByText('Hutnicza 3, 40-241 Katowice, PL');
    expect(screen.queryByRole('button', { name: 'Remove from the company: Ann' })).toBeNull();
    // Only a buyer has a limit.
    screen.getByRole('button', { name: 'Change the limit: Bob' });
    expect(screen.queryByRole('button', { name: 'Change the limit: Cyd' })).toBeNull();
  });

  it('shows an accountant the people without changes, and no choice in the header', async () => {
    shop.user = 'cyd';
    await open();
    await row('Bob');
    expect(screen.queryByRole('button', { name: /^(Change|Remove)/ })).toBeNull();
    expect(screen.queryByLabelText('You buy')).toBeNull();
    expect(entry()).toBeTruthy();
  });

  it('shows a buyer their limit and nobody else', async () => {
    shop.user = 'bob';
    await open();
    await main().findByText('€2,000.50 net, with delivery');
    main().getByText('Your limit for one order');
    await screen.findByLabelText('You buy');
    expect(screen.queryByText('People of the company')).toBeNull();
    expect(screen.queryByText('Cyd')).toBeNull();
  });

  it('goes from loading over loaded to signed out, and leaves nothing behind', async () => {
    let answer = () => {};
    shop.held = new Promise<void>((done) => (answer = done));
    const router = await open();
    await main().findByLabelText('Loading…');
    expect(entry()).toBeNull();
    await act(async () => answer());
    await row('Bob');
    await start('Change the name: Bob');
    await inDialog('Cancel');
    await closed();
    await press('Sign out');
    await waitFor(() => expect(router.state.location.pathname).toBe('/signin'));
    expect(document.body.textContent).not.toMatch(/Acme|Bob|5260250274/);
    expect(JSON.stringify([{ ...localStorage }, { ...sessionStorage }])).not.toMatch(/acme|bob/i);
  });

  it('shows the next account only its own', async () => {
    shop.people.bolt = [person('eve', 'manager')];
    await open();
    await row('Bob');
    shop.user = 'eve';
    const other = new BroadcastChannel('kovan-session');
    await act(async () => other.postMessage('in'));
    await row('Eve');
    other.close();
    expect(document.body.textContent).not.toMatch(/Acme|Bob/);
  });

  it('is there again after a reload, on the company chosen in the header', async () => {
    shop.people.bolt = [person('ann', 'buyer'), person('eve', 'manager')];
    shop.people.core = [person('ann', 'manager'), person('fay', 'buyer')];
    await open();
    await row('Bob');
    fireEvent.change(screen.getByLabelText('Which company'), { target: { value: 'core' } });
    await row('Fay');
    expect(screen.queryByText('Bob')).toBeNull();
    fireEvent.change(await screen.findByLabelText('You buy'), { target: { value: 'core' } });
    app.session.close();
    await open();
    await row('Fay');
  });

  it.each([404, 403])('is not there where the service answers %i', async (status) => {
    shop.membershipsDown = status;
    await open('/account');
    await screen.findByRole('link', { name: 'Addresses' });
    await settle();
    expect(entry()).toBeNull();
    await open();
    await main().findByRole('link', { name: 'Addresses' });
    await settle();
    expect(entry()).toBeNull();
    expect(screen.queryByRole('heading', { name: 'Company' })).toBeNull();
  });

  it('says that it did not load, and tries again', async () => {
    shop.membershipsDown = 503;
    await open();
    await screen.findByText('Your company did not load');
    shop.membershipsDown = undefined;
    await press('Try again');
    await row('Bob');
  });

  it('keeps the details where the people are not answered', async () => {
    shop.peopleDown = 404;
    await open();
    await screen.findByText('The shop does not show you the people of this company now');
    main().getByText('5260250274');
  });

  it('tells apart those without a name and those named alike', async () => {
    shop.people.acme!.push(
      person('user-000001', 'buyer', { name: undefined }),
      person('user-000002', 'buyer', { name: undefined, display_name: 'Smith' }),
      person('user-000003', 'buyer', { name: 'smith' }),
    );
    await open();
    await row('Person without a name (000001)');
    await row('Smith (000002)');
    await row('smith (000003)');
  });
});

describe('the ways on from the page of a company', () => {
  const chooser = () => screen.findByLabelText<HTMLSelectElement>('You buy');

  it('choose that company before they lead to a page that orders', async () => {
    shop.people.bolt = [person('ann', 'buyer')];
    const router = await open('/account/company?company=bolt');
    fireEvent.change(await chooser(), { target: { value: 'acme' } });
    await screen.findByText('When you go to order, you buy for Bolt, and your cart is for it too.');
    const ways = within(screen.getByRole('navigation', { name: 'What you can do for the company' }));
    expect(ways.getAllByRole('link').map((one) => [one.textContent, one.getAttribute('href')])).toEqual([
      ['Order by code', '/account/company/bulk'],
      ['Price table', '/account/company/prices'],
      ['Requests for approval', '/account/company/requests'],
      ['My orders', '/account/orders'],
    ]);
    await act(async () => void fireEvent.click(ways.getByRole('link', { name: 'Price table' })));
    expect(router.state.location.pathname).toBe('/account/company/prices');
    expect((await chooser()).value).toBe('bolt');
    expect(JSON.parse(localStorage.getItem('kovan-live-company')!)).toEqual({ userId: 'ann', companyId: 'bolt' });
  });

  it('do not lead an accountant to ordering, only to the requests and the orders', async () => {
    shop.user = 'cyd';
    await open();
    await row('Bob');
    const ways = within(screen.getByRole('navigation', { name: 'What you can do for the company' }));
    expect(ways.getAllByRole('link').map((link) => link.textContent)).toEqual(['Requests for approval']);
    // This shop answers no orders of a company.
    await waitFor(() => expect(ways.queryByRole('button')).toBeNull());
    expect(screen.queryByText(/^When you go to order/)).toBeNull();
  });

  it('say that the company of the address is not one of the reader, and which one is shown', async () => {
    await open('/account/company?company=bolt');
    await screen.findByText('You are not in the company of this link');
    main().getByText(/Below is Acme\.$/);
    await row('Bob');
    await open('/account/company?company=acme');
    await row('Bob');
    await settle();
    expect(screen.queryByText('You are not in the company of this link')).toBeNull();
  });

  it('do not call a company unknown before the memberships were read again', async () => {
    const router = await open();
    await row('Bob');
    shop.people.bolt = [person('ann', 'buyer')];
    let answer = () => {};
    shop.held = new Promise<void>((done) => (answer = done));
    await act(() => router.navigate('/account'));
    await act(() => router.navigate('/account/company?company=bolt'));
    expect(screen.queryByText('You are not in the company of this link')).toBeNull();
    await act(async () => answer());
    await waitFor(() => expect(screen.getByLabelText<HTMLSelectElement>('Which company').value).toBe('bolt'));
    expect(screen.queryByText('You are not in the company of this link')).toBeNull();
  });
});

describe('a link to a company while the memberships are not read', () => {
  const stranger = () => screen.queryByText('You are not in the company of this link');

  it('does not call it unknown when reading them again failed', async () => {
    const router = await open();
    await row('Bob');
    shop.people.bolt = [person('ann', 'buyer')];
    await act(() => router.navigate('/account'));
    shop.membershipsDown = 503;
    await act(() => router.navigate('/account/company?company=bolt'));
    await row('Bob');
    await settle();
    expect(stranger()).toBeNull();
  });

  it('tells it after a new try is answered', async () => {
    shop.membershipsDown = 503;
    await open('/account/company?company=bolt');
    await screen.findByText('Your company did not load');
    expect(stranger()).toBeNull();
    shop.membershipsDown = undefined;
    await press('Try again');
    await waitFor(() => expect(stranger()).toBeTruthy());
  });
});

describe('a change by a manager', () => {
  it('gives another role and says so, the limit going with it', async () => {
    await open();
    const dialog = await start('Change the role: Bob');
    await inDialog('Save');
    dialog.getByText('They have this role now. Choose another one or cancel.');
    expect(shop.changes).toEqual([]);
    type('Role in the company', 'accountant');
    dialog.getByText(/the limit goes away/);
    await inDialog('Save');
    const said = await screen.findByText('Bob: the role is now Accountant.');
    await waitFor(() => expect(document.activeElement).not.toBe(document.body));
    expect(document.activeElement!.contains(said)).toBe(true);
    await waitFor(async () => expect(await row('Bob')).toContain('Not for this role'));
    expect(shop.changes).toEqual([{ route: 'PUT /companies/acme/people/bob/role', body: { role: 'accountant' } }]);
  });

  it('gives a name and takes it away', async () => {
    shop.people.acme![1]!.display_name = 'bobby';
    await open();
    await start('Change the name: Bob');
    type('Name in the company', ' Bob\u{200b} Lee ');
    await inDialog('Save');
    await screen.findByText('The name is saved: Bob Lee.');
    await start('Change the name: Bob Lee');
    type('Name in the company', '');
    await inDialog('Save');
    await screen.findByText('Bob Lee: the name in the company is taken away.');
    await row('bobby');
    expect(shop.changes.map(({ body }) => body)).toEqual([{ name: 'Bob Lee' }, { name: '' }]);
  });

  it('sets a limit as it is written in Polish, in minor units, and takes it away', async () => {
    shop.people.acme![1]!.order_limit = undefined;
    shop.currencies = ['PLN'];
    await open();
    await row('Bob');
    act(() => app.useSettings.setState({ lang: 'pl' }));
    await start('Zmień limit: Bob');
    const field = await screen.findByLabelText('Najwięcej na jedno zamówienie, netto, z dostawą, w PLN');
    for (const wrong of ['', '0', '2.000', '99999999999']) {
      fireEvent.change(field, { target: { value: wrong } });
      await inDialog('Zapisz');
    }
    expect(shop.changes).toEqual([]);
    fireEvent.change(field, { target: { value: '12 000,50' } });
    screen.getByText(/^Jedno zamówienie może wynieść 12\s000,50\szł netto, z dostawą\.$/);
    await inDialog('Zapisz');
    await screen.findByText(/^Bob: jedno zamówienie może teraz wynieść/);
    await start('Zmień limit: Bob');
    fireEvent.click(screen.getByLabelText('Bez limitu'));
    await inDialog('Zapisz');
    await screen.findByText('Bob: nie ma już limitu.');
    expect(shop.changes).toEqual([
      { route: 'PUT /companies/acme/people/bob/limit', body: { limit: { amount: 1200050, currency: 'PLN' } } },
      { route: 'DELETE /companies/acme/people/bob/limit', body: {} },
    ]);
  });

  it('removes somebody only after it asked', async () => {
    await open();
    (await start('Remove from the company: Bob')).getByText(/Orders already made stay/);
    await inDialog('Cancel');
    await closed();
    expect(shop.changes).toEqual([]);
    await start('Remove from the company: Bob');
    await inDialog('Remove');
    await screen.findByText('Bob is no longer in Acme.');
    await waitFor(() => expect(screen.queryByRole('button', { name: /: Bob$/ })).toBeNull());
  });

  it('says that the person is gone when somebody else was faster', async () => {
    await open();
    await start('Change the role: Bob');
    type('Role in the company', 'manager');
    shop.people.acme!.splice(1, 1);
    await inDialog('Save');
    await screen.findByText('Bob is not in the company any more. The list is read again.');
    await waitFor(() => expect(screen.queryByRole('button', { name: /: Bob$/ })).toBeNull());
    await closed();
  });

  it('says that only a buyer has a limit when the role changed meanwhile', async () => {
    await open();
    await start('Change the limit: Bob');
    shop.people.acme![1]!.role = 'accountant';
    await inDialog('Save');
    await screen.findByText(/^Bob is not a buyer any more/);
    await waitFor(async () => expect(await row('Bob')).toContain('Accountant'));
  });

  it.each(['accountant', 'buyer'] as const)('ends for a manager who was made %s', async (role) => {
    await open();
    await start('Remove from the company: Cyd');
    shop.people.acme![0]!.role = role;
    await inDialog('Remove');
    await screen.findByText('You are not a manager of this company any more.');
    await closed();
    await waitFor(() => expect(screen.queryByRole('button', { name: /^(Change|Remove)/ })).toBeNull());
    expect(shop.people.acme).toHaveLength(3);
    if (role === 'buyer') expect(screen.queryByText('Cyd')).toBeNull();
    // The choice in the header follows.
    await waitFor(() => expect(screen.queryByLabelText('You buy') === null).toBe(role === 'accountant'));
  });

  it('offers no more changes to one refused as no manager, also when their role cannot be read again', async () => {
    await open();
    await start('Remove from the company: Cyd');
    shop.people.acme![0]!.role = 'accountant';
    shop.membershipsDown = 503;
    await inDialog('Remove');
    await screen.findByText('You are not a manager of this company any more.');
    await closed();
    expect(screen.queryByRole('button', { name: /^(Change|Remove)/ })).toBeNull();
    await row('Cyd');
  });

  it('takes the focus to a name the shop refused', async () => {
    await open();
    await start('Change the name: Bob');
    type('Name in the company', 'Lee');
    shop.changeDown = 400;
    await inDialog('Save');
    await screen.findByText('The shop did not take this name. Leave out unusual characters.');
    expect(document.activeElement).toBe(screen.getByLabelText('Name in the company'));
    shop.changeDown = undefined;
    await inDialog('Save');
    await screen.findByText('The name is saved: Lee.');
  });

  it.each([
    [400, 'The shop did not take this change. Check it and try again.'],
    [429, 'Too many attempts. Wait a moment and try again.'],
    [503, 'The shop did not answer. Try again.'],
  ])('answered with %i says so, changes nothing and may be sent again', async (status, words) => {
    await open();
    await start('Remove from the company: Cyd');
    shop.changeDown = status;
    await inDialog('Remove');
    const said = await screen.findByText(words);
    screen.getByText('Nothing was changed');
    expect(document.activeElement!.contains(said)).toBe(true);
    shop.changeDown = undefined;
    await inDialog('Remove');
    await screen.findByText('Cyd is no longer in Acme.');
  });

  it('is sent once however often it is pressed, and stays open until it is answered', async () => {
    let answer = () => {};
    shop.changeHeld = new Promise<void>((done) => (answer = done));
    await open();
    await start('Remove from the company: Cyd');
    await inDialog('Remove');
    const form = document.getElementById('person-form')!;
    await act(async () => void fireEvent.submit(form));
    await inDialog('Cancel');
    screen.getByRole('dialog');
    expect(shop.changes).toHaveLength(1);
    await act(async () => answer());
    await screen.findByText('Cyd is no longer in Acme.');
    expect(shop.changes).toHaveLength(1);
  });

  it('ends with the company for a manager who was removed', async () => {
    await open();
    await start('Remove from the company: Cyd');
    shop.people.acme!.shift();
    await inDialog('Remove');
    await screen.findByText('You are no longer in Acme, or it is switched off in this shop.');
    await screen.findByText('You are in no company');
    expect(screen.queryByText('Cyd')).toBeNull();
    expect(entry()).toBeNull();
  });

  it('is refused in words by a service that does not know it', async () => {
    shop.changeDown = 404;
    await open();
    await start('Remove from the company: Cyd');
    await inDialog('Remove');
    await screen.findByText('The shop does not let you make this change now. Try again later.');
    await row('Cyd');
  });

  it('stays open when the answer is lost, and may be sent again', async () => {
    await open();
    await start('Remove from the company: Cyd');
    shop.lose = true;
    await inDialog('Remove');
    await screen.findByText('We do not know whether the change was made');
    await waitFor(() => expect(screen.queryByRole('button', { name: 'Change the name: Cyd' })).toBeNull());
    await inDialog('Remove');
    await screen.findByText('Cyd is not in the company any more. The list is read again.');
  });

  it('is told apart from a list that could not be read again', async () => {
    await open();
    await start('Change the name: Bob');
    type('Name in the company', 'Lee');
    shop.peopleDown = 503;
    await inDialog('Save');
    await screen.findByText('The name is saved: Lee.');
    await screen.findByText('This list may be out of date');
    shop.peopleDown = undefined;
    await press('Try again');
    await row('Lee');
  });
});

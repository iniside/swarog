import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { createMemoryRouter, RouterProvider } from 'react-router';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { json, refuse } from './live-fixtures';

const left = vi.hoisted(() => vi.fn());
vi.mock('../src/live/checkout/leave', () => ({ leave: left }));

const home = { recipient: 'Ann Smith', line1: 'Prosta 1', line2: '', postal_code: '00-001', city: 'Warsaw', country: 'PL', phone: '' };
const courier = { key: 'courier', names: { en: 'Courier' }, price: 1500, currency: 'EUR', estimated_days: 2 };
const box = { key: 'box', names: { en: 'Parcel locker' }, price: 900, currency: 'EUR', estimated_days: 2, kind: 'locker' };
const locker = (code: string, extra: object = {}) => ({ carrier: 'fake', code, name: `Test locker ${code}`, line1: 'Marszałkowska 1', line2: '', postal_code: '00-001', city: 'Warszawa', country: 'PL', ...extra });
const A = locker('WAW01', { note: 'Next to the shop' });
const B = locker('WAW02');
/** What is sent as the address of an order to a locker. */
const contact = { recipient: 'Ann Smith', line1: '', line2: '', postal_code: '', city: '', country: '', phone: '600100200' };

interface Order {
  id: string;
  key: string;
  method: string;
  total: number;
  state: string;
}

/** The store and the shipping as far as an order to a locker needs them. */
class Shop {
  user = '';
  methods: object[] = [courier, box];
  book: object[] = [];
  orders: Order[] = [];
  calls: { route: string; body: Record<string, unknown> }[] = [];
  /** What the search answers, by its text. */
  search: (query: string) => Response | Promise<Response> = () => json([A, B]);
  /** What the address is refused with. */
  refuse?: { status: number; err?: string };
  payFails = false;
  /** What the shipment of an order answers; without one it has none. */
  shipment: () => Response = () => refuse(404);
  /** Runs before the address is answered. */
  during?: () => void;

  made = (route: string) => this.calls.filter((call) => call.route === route);

  fetch = async (url: string, init: RequestInit = {}): Promise<Response> => {
    const method = init.method ?? 'GET';
    const body = (init.body ? JSON.parse(init.body as string) : {}) as Record<string, unknown>;
    this.calls.push({ route: `${method} ${url}`, body });
    if (url === 'config.json') return json({ api_key: 'browser-key' });
    if (url === '/accounts/session/guest') this.user = 'guest1';
    if (url.startsWith('/accounts/session/')) return this.user ? json({ user_id: this.user, token: this.user }) : json({}, 401);
    if (url === '/accounts/me') return json({ identities: [{ provider: this.user === 'guest1' ? 'guest' : 'password', subject: this.user }] });
    if (url === '/store/products/check') return json([{ product_id: 'a', price: 1000, currency: 'EUR', on_sale: true, available: 9 }]);
    if (url === '/store/delivery-methods') return json(this.methods);
    if (url === '/store/payment-providers') return json([{ provider: 'stripe' }]);
    if (url === '/shipping/addresses') return json(this.book);
    if (url === '/shipping/lockers/search') return this.search(body.query as string);
    if (url === '/store/checkout') {
      let order = this.orders.find((o) => o.key === body.idempotency_key);
      if (!order) {
        const price = body.delivery_method === 'box' ? 900 : 1500;
        order = { id: `o${this.orders.length + 1}`, key: body.idempotency_key as string, method: body.delivery_method as string, total: 1000 + price, state: 'pending' };
        this.orders.push(order);
      }
      return json(this.view(order), 201);
    }
    const [, id, action] = /^\/(?:store|shipping)\/orders\/([^/]+)(?:\/(\w+))?$/.exec(url) ?? [];
    const order = this.orders.find((o) => o.id === id);
    if (!order) return refuse(404);
    if (action === 'shipment') return this.shipment();
    if (action === 'cancel') order.state = 'cancelled';
    if (action === 'address') {
      this.during?.();
      return this.refuse ? refuse(this.refuse.status, this.refuse.err ?? '') : json({});
    }
    if (action === 'pay') return this.payFails ? refuse(503) : json({ redirect_url: `/store/pay/fake/${id}` });
    return json(this.view(order));
  };

  private view = ({ id, method, total, state }: Order) => ({
    id,
    state,
    total,
    currency: 'EUR',
    lines: [{ product_id: 'a', title: 'Knife a', quantity: 1, unit_price: 1000 }],
    lines_total: 1000,
    delivery: { key: method, names: {}, price: total - 1000, ...(method === 'box' && { kind: 'locker' }) },
    ...(state === 'paid' && { paid_at: '2026-12-24T10:00:00Z' }),
    ...(state === 'pending' && { payable_until: new Date(Date.now() + 1_800_000).toISOString() }),
  });
}

async function load() {
  vi.resetModules();
  const modules = {
    ...(await import('../src/live/routes')),
    ...(await import('../src/live/account/session')),
    ...(await import('../src/live/cart')),
    ...(await import('../src/live/checkout/draft')),
    ...(await import('../src/live/checkout/attempt')),
    ...(await import('../src/live/checkout/orderEmail')),
    ...(await import('../src/state/settings')),
  };
  modules.useSettings.setState({ lang: 'en' });
  loaded.push(modules);
  return modules;
}

let app: Awaited<ReturnType<typeof load>>;
const loaded: { session: { close: () => void } }[] = [];
let shop: Shop;

beforeEach(async () => {
  shop = new Shop();
  vi.stubGlobal('fetch', shop.fetch);
  app = await load();
  const lines = [{ productId: 'a', familyId: 'f', name: 'Knife a', names: {}, axes: [], price: 1000, currency: 'EUR', source: 'fake', quantity: 1 }];
  localStorage.setItem(app.CART_KEY, JSON.stringify({ version: 1, lines }));
  app.useCart.setState({ lines });
  app.setDraft({ guest: true });
});

afterEach(() => {
  cleanup();
  for (const modules of loaded.splice(0)) modules.session.close();
  vi.unstubAllGlobals();
  localStorage.clear();
  sessionStorage.clear();
  left.mockReset();
});

function open(path: string) {
  const router = createMemoryRouter(app.routes, { initialEntries: [path] });
  render(<RouterProvider router={router} />);
  return router;
}
type Router = ReturnType<typeof open>;
async function reload(path: string) {
  cleanup();
  app.session.close();
  app = await load();
  return open(path);
}
const SEARCH = 'POST /shipping/lockers/search';
const ADDRESS = 'PUT /shipping/orders/o1/address';
const main = () => within(screen.getByRole('main'));
const at = (router: Router, path: string) => waitFor(() => expect(router.state.location.pathname).toBe(path), { timeout: 3000 });
const click = async (role: 'button' | 'link' | 'radio', name: string | RegExp) => void fireEvent.click(await main().findByRole(role, { name }));
const field = (name: string) => main().findByLabelText<HTMLInputElement>(name);
const type = async (name: string, value: string) => void fireEvent.change(await field(name), { target: { value } });
const QUERY = 'Town, postal code or locker code';
const gone = (times = 1) => waitFor(() => expect(left).toHaveBeenCalledTimes(times), { timeout: 3000 });
/** What the draft holds once a locker, a name, an email and a phone were given. */
const given = (extra: object = {}) => app.setDraft({ guest: true, method: 'box', toLocker: true, locker: A, email: 'ann@example.com', address: contact, ...extra });

async function find(text = 'Warszawa') {
  await type(QUERY, text);
  await click('button', 'Search');
}
async function order() {
  const button = () => main().findByRole<HTMLButtonElement>('button', { name: 'Order with obligation to pay' });
  await waitFor(async () => expect((await button()).disabled).toBe(false));
  fireEvent.click(await button());
}

describe('a delivery to a parcel locker', () => {
  it('asks for a locker, a name, an email and a phone, and never for or with a street', async () => {
    const router = open('/checkout/delivery');
    await click('radio', /Parcel locker/);
    expect((await main().findByRole<HTMLButtonElement>('button', { name: 'Continue to the address' })).disabled).toBe(true);
    expect(main().getByText('Choose a parcel locker first.')).toBeTruthy();
    await find();
    await click('radio', /Test locker WAW01 \(WAW01\)/);
    const card = within(await main().findByRole('region', { name: 'Your parcel locker' }));
    for (const text of ['Test locker WAW01', 'Code: WAW01', 'Marszałkowska 1', '00-001 Warszawa', 'Next to the shop']) expect(card.getByText(text)).toBeTruthy();
    await click('link', 'Continue to the address');
    await at(router, '/checkout/address');
    await screen.findByRole('heading', { level: 1, name: 'Who collects the parcel?' });
    expect(main().getAllByRole('textbox').map((input) => input.id)).toEqual(['checkout-email', 'address-recipient', 'address-phone']);
    await type('Email', 'ann@example.com');
    await type('Recipient', 'Ann Smith');
    await click('button', 'Review the order');
    await main().findByText('Fill in a phone number.');
    expect(document.activeElement).toBe(await field('Phone'));
    await type('Phone', ' 600100200 ');
    await click('button', 'Review the order');
    await at(router, '/checkout/review');
    for (const text of ['Test locker WAW01', 'Code: WAW01', 'Marszałkowska 1', 'Next to the shop', 'Ann Smith', '600100200']) expect(await main().findByText(text)).toBeTruthy();
    await order();
    await gone();
    expect(shop.made(ADDRESS).map((call) => call.body)).toEqual([{ address: contact, email: 'ann@example.com', language: 'en', locker_code: 'WAW01' }]);
    expect(app.useDraft.getState()).toEqual({ owner: 'guest1', guest: true, method: 'box', toLocker: true });
    expect(app.orderEmail('o1')).toBe('ann@example.com');
    expect(JSON.stringify([{ ...localStorage, [app.ORDER_EMAIL_KEY]: '' }, { ...sessionStorage }])).not.toMatch(/WAW01|600100200|ann@example/);
  });

  it('leads back to the choice of a locker when none is picked', async () => {
    app.setDraft({ method: 'box', toLocker: true });
    await at(open('/checkout/address'), '/checkout/delivery');
    cleanup();
    given({ locker: undefined });
    await at(open('/checkout/review'), '/checkout/delivery');
  });

  it('keeps the locker and the contact over a reload', async () => {
    given();
    await reload('/checkout/review');
    await main().findByText('Code: WAW01');
    expect(main().getByText('600100200')).toBeTruthy();
    const router = await reload('/checkout/delivery');
    await main().findByRole('region', { name: 'Your parcel locker' });
    await click('link', 'Continue to the address');
    await at(router, '/checkout/address');
  });

  it('is not offered when it is of a kind the page does not know, nor called free of charge', async () => {
    shop.methods = [courier, { ...courier, key: 'drone', names: { en: 'Drone' }, kind: 'drone' }];
    open('/checkout/delivery');
    await main().findByRole('radio', { name: /Courier/ });
    expect(main().queryByRole('radio', { name: /Drone/ })).toBeNull();
    cleanup();
    shop.methods = shop.methods.slice(1);
    open('/checkout/delivery');
    await main().findByText('No delivery method can be chosen here now');
    expect(main().queryByText('This shop delivers without a separate charge.')).toBeNull();
    await waitFor(() => expect(app.useDraft.getState().method).toBeUndefined());
    expect(main().getByRole<HTMLButtonElement>('button', { name: 'Continue to the address' }).disabled).toBe(true);
  });
});

describe('the search for lockers', () => {
  beforeEach(() => app.setDraft({ method: 'box', toLocker: true }));

  it('asks once after a pause in typing or at once when sent, and never for less than two characters', async () => {
    open('/checkout/delivery');
    for (const text of ['W', 'Wa', 'War', 'Warszawa ']) await type(QUERY, text);
    expect(shop.made(SEARCH)).toEqual([]);
    const list = within(await main().findByRole('group', { name: 'Parcel lockers found' }, { timeout: 3000 }));
    expect(list.getAllByRole('radio')).toHaveLength(2);
    expect(main().getByText('2 parcel lockers found.').getAttribute('role')).toBe('status');
    expect(shop.made(SEARCH).map((call) => call.body)).toEqual([{ query: 'Warszawa' }]);
    await find(' W ');
    await main().findByText('Type at least 2 characters.');
    expect(document.activeElement).toBe(await field(QUERY));
    await find('Kraków');
    await main().findByRole('group', { name: 'Parcel lockers found' });
    await act(() => new Promise((done) => setTimeout(done, 500)));
    expect(shop.made(SEARCH).map((call) => call.body.query)).toEqual(['Warszawa', 'Kraków']);
  });

  it('drops the late answer of an earlier search, also while the next one is only typed', async () => {
    const answers: Record<string, (response: Response) => void> = {};
    shop.search = (query) => new Promise((done) => (answers[query] = done));
    open('/checkout/delivery');
    await find('Warszawa');
    await waitFor(() => expect(answers.Warszawa).toBeTruthy());
    await type(QUERY, 'Kra');
    await act(async () => answers.Warszawa!(json([A])));
    expect(main().queryByRole('radio', { name: /WAW01/ })).toBeNull();
    await find('Kraków');
    await waitFor(() => expect(answers['Kraków']).toBeTruthy());
    await find('Łódź');
    await waitFor(() => expect(answers['Łódź']).toBeTruthy());
    await act(async () => answers['Łódź']!(json([B])));
    await main().findByRole('radio', { name: /WAW02/ });
    await act(async () => answers['Kraków']!(json([A])));
    expect(main().getAllByRole('radio', { name: /WAW/ })).toHaveLength(1);
    expect(main().getByRole('radio', { name: /WAW02/ })).toBeTruthy();
  });

  it.each([
    ['nothing found', () => json([]), 'No parcel locker fits this. Try another town, postal code or code.', 'Żaden automat paczkowy nie pasuje. Spróbuj innej miejscowości, kodu pocztowego lub kodu automatu.'],
    ['no provider', () => refuse(503, 'no_locker_provider: words'), 'This shop cannot send to parcel lockers now', 'Ten sklep nie wysyła teraz do automatów paczkowych'],
    ['no answer', () => refuse(503, 'no_locker_answer: words'), 'The search for parcel lockers did not answer', 'Wyszukiwarka automatów paczkowych nie odpowiedziała'],
    ['a refusal without a word', () => refuse(503), 'The search for parcel lockers did not answer', 'Wyszukiwarka automatów paczkowych nie odpowiedziała'],
    ['an answer that is no list', () => json({ lockers: [] }), 'The search for parcel lockers did not answer', 'Wyszukiwarka automatów paczkowych nie odpowiedziała'],
    ['an older shipping', () => refuse(404, 'unknown operation'), 'Parcel lockers cannot be searched now', 'Nie można teraz szukać automatów paczkowych'],
    ['a key without the search', () => refuse(403), 'Parcel lockers cannot be searched now', 'Nie można teraz szukać automatów paczkowych'],
  ])('tells %s in its own words, in both languages, and leaves the other methods to choose', async (_, answer, en, pl) => {
    shop.search = answer;
    open('/checkout/delivery');
    await find();
    await main().findByText(en);
    act(() => app.useSettings.setState({ lang: 'pl' }));
    await main().findByText(pl);
    act(() => app.useSettings.setState({ lang: 'en' }));
    await click('radio', /Courier/);
    expect(await main().findByRole('link', { name: 'Continue to the address' })).toBeTruthy();
    expect(main().queryByText(en)).toBeNull();
  });

  it('is asked again from its error, with the focus kept on the page', async () => {
    shop.search = () => refuse(503, 'no_locker_answer: words');
    open('/checkout/delivery');
    await find();
    await main().findByText('The search for parcel lockers did not answer');
    shop.search = () => json([A]);
    await click('button', 'Search again');
    expect(document.activeElement).toBe(await field(QUERY));
    await main().findByRole('radio', { name: /WAW01/ });
  });
});

describe('an order that did not take its locker', () => {
  it.each([
    ['locker_code_needed', 400, 'Your order needs a parcel locker', 'Choose a parcel locker', '/checkout/delivery', 'Zamówienie wymaga automatu paczkowego'],
    ['unknown_locker', 400, 'This parcel locker cannot be used', 'Choose a parcel locker', '/checkout/delivery', 'Tego automatu paczkowego nie można użyć'],
    ['locker_phone_needed', 400, 'A phone number is needed for a parcel locker', 'To the address', '/checkout/address', 'Automat paczkowy wymaga numeru telefonu'],
    ['locker_code_not_allowed', 400, 'Your order does not go to a parcel locker', 'To the delivery', '/checkout/delivery', 'To zamówienie nie trafia do automatu paczkowego'],
    ['locker_fixed', 409, 'The parcel locker of this order can no longer be changed', 'To the order', '/orders/o1', 'Nie można już zmienić automatu paczkowego tego zamówienia'],
    ['no_locker_provider', 503, 'This shop cannot send to parcel lockers now', 'Choose another delivery', '/checkout/delivery', 'Ten sklep nie wysyła teraz do automatów paczkowych'],
    ['no_locker_answer', 503, 'The parcel locker could not be checked now', undefined, undefined, 'Nie udało się teraz sprawdzić automatu paczkowego'],
  ])('says so for %s and leads on', async (word, status, title, link, to, pl) => {
    given();
    shop.refuse = { status, err: `${word}: words` };
    open('/checkout/review');
    await order();
    const told = within((await main().findByText(title)).closest<HTMLElement>('[role=alert]')!);
    if (link) expect(told.getByRole('link', { name: link }).getAttribute('href')).toBe(to);
    else expect(told.queryByRole('link')).toBeNull();
    expect(left).not.toHaveBeenCalled();
    act(() => app.useSettings.setState({ lang: 'pl' }));
    expect(main().getByText(pl)).toBeTruthy();
  });

  it('goes on with the same order when pressed again after no answer', async () => {
    given();
    shop.refuse = { status: 503, err: 'no_locker_answer: words' };
    open('/checkout/review');
    await order();
    await main().findByText('The parcel locker could not be checked now');
    shop.refuse = undefined;
    await order();
    await gone();
    expect(shop.orders).toHaveLength(1);
    expect(shop.made(ADDRESS)).toHaveLength(2);
  });

  it('is replaced by one with another method where there is no provider', async () => {
    given();
    shop.refuse = { status: 503, err: 'no_locker_provider: words' };
    const router = open('/checkout/review');
    await order();
    await click('link', 'Choose another delivery');
    await at(router, '/checkout/delivery');
    shop.refuse = undefined;
    await click('radio', /Courier/);
    await click('link', 'Continue to the address');
    await at(router, '/checkout/address');
    for (const [name, value] of [['Recipient', 'Ann Smith'], ['Street and number', 'Prosta 1'], ['Postal code', '00-001'], ['City', 'Warsaw']] as const) await type(name, value);
    await click('button', 'Review the order');
    await at(router, '/checkout/review');
    await order();
    await gone();
    expect(shop.orders.map((o) => [o.method, o.state])).toEqual([['box', 'cancelled'], ['courier', 'pending']]);
    expect(shop.made('PUT /shipping/orders/o2/address').map((call) => call.body)).toEqual([{ address: home, email: 'ann@example.com', language: 'en' }]);
  });

  it('reads the methods again where the order takes no locker, and then asks for a street', async () => {
    given();
    shop.refuse = { status: 400, err: 'locker_code_not_allowed: words' };
    const router = open('/checkout/review');
    await order();
    await main().findByText('Your order does not go to a parcel locker');
    shop.methods = [courier, { ...box, kind: undefined }];
    await click('link', 'To the delivery');
    await at(router, '/checkout/delivery');
    await waitFor(() => expect(app.useDraft.getState().toLocker).toBeUndefined());
    await click('link', 'Continue to the address');
    expect(await field('Street and number')).toBeTruthy();
  });

  it('drops a street typed for a courier once it is made, before the address is taken', async () => {
    given({ typed: { ...home, label: 'Home', phone: '600100200' } });
    shop.refuse = { status: 400, err: 'locker_phone_needed: words' };
    open('/checkout/review');
    await order();
    await main().findByText('A phone number is needed for a parcel locker');
    expect(JSON.stringify(shop.calls)).not.toContain('Prosta');
    expect(sessionStorage.getItem(app.DRAFT_KEY)).not.toContain('Prosta');
    expect(app.useDraft.getState().typed).toMatchObject({ recipient: 'Ann Smith', phone: '600100200' });
  });
});

describe('an order that holds its locker', () => {
  /** Made with locker A and sent to pay; the customer comes back to the review. */
  async function made() {
    given();
    open('/checkout/review');
    await order();
    await gone();
    return reload('/checkout/review');
  }

  it('is paid without asking for anything again, also after a reload', async () => {
    const router = await made();
    await main().findByText('Your order already holds the parcel locker you chose.');
    await click('link', 'Change the delivery or the parcel locker');
    await at(router, '/checkout/delivery');
    await main().findByText(/Your order already has its parcel locker/);
    await click('link', 'Review the order');
    await at(router, '/checkout/review');
    await order();
    await gone(2);
    expect(shop.made(ADDRESS)).toHaveLength(1);
  });

  it('leads to the choice of a locker when the contact is to be changed', async () => {
    const router = await made();
    await click('link', 'Change the contact details');
    await at(router, '/checkout/delivery');
    await act(() => router.navigate('/checkout/address'));
    await at(router, '/checkout/delivery');
  });

  it('is not passed with another locker picked since, neither by the button nor by back and forward', async () => {
    const router = await made();
    await click('link', 'Change the delivery or the parcel locker');
    await at(router, '/checkout/delivery');
    await find();
    await click('radio', /WAW02/);
    await main().findByRole('link', { name: 'Continue to the address' });
    expect(main().queryByRole('link', { name: 'Review the order' })).toBeNull();
    await act(async () => void (await router.navigate(-1)));
    await at(router, '/checkout/address');
    await type('Email', 'ann@example.com');
    await type('Recipient', 'Ann Smith');
    await type('Phone', '600100200');
    await click('button', 'Review the order');
    await at(router, '/checkout/review');
    await order();
    await gone(2);
    expect(shop.orders).toHaveLength(1);
    expect(shop.made(ADDRESS).map((call) => call.body.locker_code)).toEqual(['WAW01', 'WAW02']);
  });

  it('does not lose a locker picked while the first one was being sent', async () => {
    given();
    shop.payFails = true;
    shop.during = () => app.pickLocker(B);
    const router = open('/checkout/review');
    await order();
    await at(router, '/checkout/address');
    expect(app.useDraft.getState().locker).toEqual(B);
    expect(shop.made(ADDRESS)).toHaveLength(1);
  });

  it('counts as addressed again when the customer only looked at a courier', async () => {
    const router = await made();
    await click('link', 'Change the delivery or the parcel locker');
    await click('radio', /Courier/);
    await main().findByRole('link', { name: 'Continue to the address' });
    await click('radio', /Parcel locker/);
    await click('link', 'Review the order');
    await at(router, '/checkout/review');
    await main().findByText('Your order already holds the parcel locker you chose.');
  });
});

describe('a change between a courier and a locker', () => {
  it("takes neither's address for the other's, and keeps the picked locker", async () => {
    app.setDraft({ method: 'courier', email: 'ann@example.com', typed: { ...home, label: '' }, address: home });
    const router = open('/checkout/delivery');
    await click('radio', /Parcel locker/);
    expect(app.useDraft.getState().address).toBeUndefined();
    await find();
    await click('radio', /WAW01/);
    await click('link', 'Continue to the address');
    expect((await field('Recipient')).value).toBe('Ann Smith');
    await type('Phone', '600100200');
    await click('button', 'Review the order');
    await at(router, '/checkout/review');
    expect(app.useDraft.getState().address).toEqual(contact);
    await act(async () => void (await router.navigate('/checkout/delivery')));
    await click('radio', /Courier/);
    await act(async () => void (await router.navigate('/checkout/review')));
    await at(router, '/checkout/address');
    expect((await field('Street and number')).value).toBe('Prosta 1');
    await act(async () => void (await router.navigate('/checkout/delivery')));
    await click('radio', /Parcel locker/);
    const card = within(await main().findByRole('region', { name: 'Your parcel locker' }));
    expect(card.getByText('Code: WAW01')).toBeTruthy();
  });
});

describe('a saved address and a locker', () => {
  it('gives only its name and phone, is not remembered as picked and is not saved again', async () => {
    shop.user = 'ann';
    shop.book = [
      { id: 'h', label: 'Home', is_default: true, address: { ...home, phone: '111222333' } },
      { id: 'w', label: 'Work', is_default: false, address: { ...home, recipient: 'Bea Smith', line1: 'Biurowa 2', phone: '444555666' } },
    ];
    await act(() => app.session.signIn('login', {}));
    app.setDraft({ method: 'box', toLocker: true, locker: A, savedId: 'h', save: true, email: 'ann@example.com' });
    const router = open('/checkout/address');
    expect((await field('Recipient')).value).toBe('Ann Smith');
    expect((await field('Phone')).value).toBe('111222333');
    expect(main().queryByRole('checkbox', { name: /address book/ })).toBeNull();
    expect(main().queryByRole('radio')).toBeNull();
    await click('button', 'Work, Bea Smith, 444555666');
    expect((await field('Recipient')).value).toBe('Bea Smith');
    await click('button', 'Review the order');
    await at(router, '/checkout/review');
    expect(app.useDraft.getState().savedId).toBeUndefined();
    expect(sessionStorage.getItem(app.DRAFT_KEY)).not.toMatch(/Biurowa|Prosta/);
    await order();
    await gone();
    expect(shop.made(ADDRESS)[0]!.body).toMatchObject({ address: { ...contact, recipient: 'Bea Smith', phone: '444555666' }, locker_code: 'WAW01' });
    expect(shop.made('POST /shipping/addresses')).toEqual([]);
  });
});

/** As `shipping.getMyShipment` answers for an order to a locker: its code is first in the second line. */
const shipmentTo = (code: string | undefined, extra: object = {}) => () =>
  json({
    order_id: 'o1',
    status: 'awaiting',
    tracking: '',
    address: { ...contact, line1: 'Marszałkowska 1', line2: code ?? '', postal_code: '00-001', city: 'Warszawa', country: 'PL' },
    ...(code && { locker: { carrier: 'fake', code, name: `Test locker ${code}` } }),
    ...extra,
  });
const SHIPMENT = 'GET /shipping/orders/o1/shipment';

async function placed(state = 'pending', method = 'box', user = 'ann') {
  shop.user = user;
  shop.orders = [{ id: 'o1', key: 'k', method, total: 1900, state }];
  await act(() => app.session.signIn('login', {}));
  return open('/orders/o1');
}
async function chooseOnPage() {
  await find();
  await click('radio', /WAW01/);
  await type('Recipient', 'Ann Smith');
  await type('Phone', '600100200');
  await type('Email', 'ann@example.com');
  await click('button', 'Save the parcel locker');
}
const MISSING = 'This order has no parcel locker yet';

describe('the order page of an order to a locker', () => {
  it.each(['pending', 'paid'])('names the locker of a %s order', async (state) => {
    shop.shipment = shipmentTo('WAW01');
    await placed(state);
    for (const text of ['Test locker WAW01', 'Code: WAW01', 'Marszałkowska 1', '00-001 Warszawa', 'Ann Smith, 600100200']) expect(await main().findByText(text)).toBeTruthy();
    expect(main().queryByText('WAW01')).toBeNull();
    expect(main().queryByRole('heading', { name: MISSING })).toBeNull();
    if (state === 'pending') expect(await main().findByRole('button', { name: 'Pay again' })).toBeTruthy();
  });

  it.each(['pending', 'paid'])('offers a %s order without one the choice, and sends it', async (state) => {
    await placed(state);
    await main().findByRole('heading', { name: MISSING });
    expect(main().queryByRole('button', { name: 'Pay again' })).toBeNull();
    shop.during = () => (shop.shipment = shipmentTo('WAW01'));
    await chooseOnPage();
    await main().findByText('Code: WAW01');
    await waitFor(() => expect(main().queryByRole('heading', { name: MISSING })).toBeNull());
    expect(shop.made(ADDRESS).map((call) => call.body)).toEqual([{ address: contact, email: 'ann@example.com', language: 'en', locker_code: 'WAW01' }]);
    if (state === 'pending') expect(await main().findByRole('button', { name: 'Pay again' })).toBeTruthy();
  });

  it.each([
    ['guest1', 'ann@example.com'],
    ['ann', undefined],
  ])('keeps the email typed there for registering, of a guest only: %s', async (user, kept) => {
    await placed('paid', 'box', user);
    await main().findByRole('heading', { name: MISSING });
    shop.during = () => (shop.shipment = shipmentTo('WAW01'));
    await chooseOnPage();
    await main().findByText('Code: WAW01');
    await waitFor(() => expect(app.orderEmail('o1')).toBe(kept));
  });

  it('does not take no answer for no locker', async () => {
    shop.shipment = () => refuse(503);
    await placed();
    await main().findByText('This page cannot tell now which parcel locker the order has.');
    expect(await main().findByText(/The order may still have no parcel locker/)).toBeTruthy();
    expect(main().queryByRole('heading', { name: MISSING })).toBeNull();
    expect(await main().findByRole('button', { name: 'Pay again' })).toBeTruthy();
    shop.shipment = () => refuse(404);
    await click('button', 'Try again');
    await main().findByRole('heading', { name: MISSING });
  });

  it('reads the shipment of an unpaid order by courier once, for its present, and offers no locker', async () => {
    await placed('pending', 'courier');
    await main().findByRole('button', { name: 'Pay again' });
    expect(shop.made(SHIPMENT)).toHaveLength(1);
    expect(main().queryByRole('heading', { name: MISSING })).toBeNull();
  });

  it.each([
    ['locker_code_needed', 400, 'pending', 'Your order needs a parcel locker'],
    ['unknown_locker', 400, 'pending', 'This parcel locker cannot be used'],
    ['locker_phone_needed', 400, 'paid', 'A phone number is needed for a parcel locker'],
    ['locker_code_not_allowed', 400, 'pending', 'This order does not go to a parcel locker'],
    ['locker_fixed', 409, 'paid', 'The parcel locker of this order can no longer be changed'],
    ['no_locker_provider', 503, 'pending', 'This shop cannot send to parcel lockers now'],
    ['no_locker_provider', 503, 'paid', 'Parcel lockers cannot be chosen now'],
    ['no_locker_answer', 503, 'paid', 'The parcel locker could not be checked now'],
  ])('tells %s (%i) on a %s order', async (word, status, state, title) => {
    shop.refuse = { status, err: `${word}: words` };
    await placed(state);
    await main().findByRole('heading', { name: MISSING });
    await chooseOnPage();
    const banner = within((await main().findByText(title)).closest<HTMLElement>('[tabindex="-1"]')!);
    const reread = word === 'locker_fixed' || word === 'locker_code_not_allowed';
    expect(banner.queryByRole('button', { name: 'Check again' }) !== null).toBe(reread);
    if (!reread) return;
    shop.shipment = shipmentTo('WAW02');
    fireEvent.click(banner.getByRole('button', { name: 'Check again' }));
    await main().findByText('Code: WAW02');
    expect(main().queryByRole('heading', { name: MISSING })).toBeNull();
  });

  it('keeps the picked locker and the typed contact when checked again after no answer', async () => {
    shop.refuse = { status: 500 };
    await placed('paid');
    await main().findByRole('heading', { name: MISSING });
    await chooseOnPage();
    await click('button', 'Check again');
    await waitFor(async () => expect((await field('Recipient')).value).toBe('Ann Smith'));
    expect((await field('Phone')).value).toBe('600100200');
    expect((await field('Email')).value).toBe('ann@example.com');
    expect(await main().findByText('Code: WAW01')).toBeTruthy();
  });

  it('marks its order addressed and keeps what another tab wrote meanwhile', async () => {
    const attempt = { key: 'k', userId: 'ann', lines: [{ product_id: 'a', quantity: 1 }], method: 'box', at: 1, orderId: 'o1' };
    app.writeAttempt(attempt);
    shop.during = () => void app.writeAttempt({ ...attempt, at: 2, provider: 'stripe' });
    await placed();
    await main().findByRole('heading', { name: MISSING });
    await chooseOnPage();
    await waitFor(() => expect(app.readAttempt()).toEqual({ ...attempt, at: 2, provider: 'stripe', addressed: true }));
  });

  it('says of a begun and unsent change when paying again, and still pays', async () => {
    given();
    open('/checkout/review');
    await order();
    await gone();
    shop.shipment = shipmentTo('WAW01');
    app.pickLocker(B);
    cleanup();
    const router = open('/orders/o1');
    await main().findByText(/You began changing the address or parcel locker/);
    expect(main().getByRole('link', { name: 'Finish the change' }).getAttribute('href')).toBe('/checkout/address');
    await click('button', 'Pay again');
    await gone(2);
    expect(router.state.location.pathname).toBe('/orders/o1');
  });
});

describe('the locker an order already holds', () => {
  it('is named on the review', async () => {
    given();
    open('/checkout/review');
    await order();
    await gone();
    shop.shipment = shipmentTo('WAW01');
    await reload('/checkout/review');
    await main().findByText('Code: WAW01');
    shop.shipment = () => refuse(503);
    act(() => void document.dispatchEvent(new Event('visibilitychange')));
    await main().findByText('Your order already holds the parcel locker you chose.');
    expect(main().queryByText('Code: WAW01')).toBeNull();
    shop.shipment = shipmentTo('WAW02');
    act(() => void document.dispatchEvent(new Event('visibilitychange')));
    await main().findByText('Code: WAW02');
  });

  it('keeps a saved contact that is not the default when the step is opened again', async () => {
    shop.user = 'ann';
    shop.book = [
      { id: 'h', label: 'Home', is_default: true, address: { ...home, phone: '111222333' } },
      { id: 'w', label: 'Work', is_default: false, address: { ...home, recipient: 'Bea Smith', phone: '444555666' } },
    ];
    await act(() => app.session.signIn('login', {}));
    app.setDraft({ method: 'box', toLocker: true, locker: A, savedId: 'w', email: 'ann@example.com' });
    const router = open('/checkout/address');
    expect((await field('Recipient')).value).toBe('Bea Smith');
    await click('button', 'Review the order');
    await at(router, '/checkout/review');
    await act(async () => void (await router.navigate('/checkout/address')));
    expect((await field('Recipient')).value).toBe('Bea Smith');
    expect((await field('Phone')).value).toBe('444555666');
  });
});

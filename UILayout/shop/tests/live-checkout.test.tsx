import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { createMemoryRouter, RouterProvider } from 'react-router';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { CartLine } from '../src/live/cart';
import { json, refuse } from './live-fixtures';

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
const checked = (id: string, extra: object = {}) => ({ product_id: id, title: id, source: 'fake', price: 1000, currency: 'EUR', on_sale: true, available: 9, ...extra });
const courier = (extra: object = {}) => ({ key: 'courier', names: { en: 'Courier', pl: 'Kurier' }, price: 1500, currency: 'EUR', free_from: 3000, estimated_days: 2, ...extra });
const home = { recipient: 'Ann Smith', line1: 'Prosta 1', line2: '', postal_code: '00-001', city: 'Warsaw', country: 'PL', phone: '' };
const book = [{ id: 'h', label: 'Home', is_default: true, address: home }];

interface Server {
  /** Who the refresh cookie signs in; empty is nobody. */
  user: string;
  checks: object[];
  methods: object[] | number;
  /** The status the product check, the address book or the sign-out answers instead. */
  checkFails?: number;
  bookFails?: number;
  logout: number;
  calls: { url: string; method: string }[];
}

let app: Awaited<ReturnType<typeof load>>;

async function load() {
  return {
    ...(await import('../src/live/routes')),
    ...(await import('../src/live/account/session')),
    ...(await import('../src/live/account/rules')),
    ...(await import('../src/live/cart')),
    ...(await import('../src/live/checkout/draft')),
    ...(await import('../src/state/settings')),
  };
}

beforeEach(async () => {
  vi.resetModules();
  app = await load();
  app.useSettings.setState({ lang: 'en' });
});

afterEach(() => {
  cleanup();
  app.session.close();
  vi.unstubAllGlobals();
  localStorage.clear();
  sessionStorage.clear();
});

function serve(extra: Partial<Server> = {}) {
  const server: Server = { user: '', checks: [checked('a')], methods: [courier()], logout: 204, calls: [], ...extra };
  vi.stubGlobal('fetch', async (url: string, init: RequestInit = {}) => {
    server.calls.push({ url, method: init.method ?? 'GET' });
    if (url === 'config.json') return json({ api_key: 'browser-key' });
    if (url === '/accounts/session/logout') return new Response(null, { status: server.logout });
    if (url.startsWith('/accounts/session/')) return server.user ? json({ user_id: server.user, token: 'access' }) : json({}, 401);
    if (url === '/store/products/check') return server.checkFails ? refuse(server.checkFails) : json(server.checks);
    if (url === '/store/delivery-methods') return typeof server.methods === 'number' ? refuse(server.methods) : json(server.methods);
    if (url === '/shipping/addresses') return server.bookFails ? refuse(server.bookFails) : json(book);
    if (url === '/accounts/customer-profile') return json({ contact_email: 'ann@example.com', contact_email_read_only: true });
    return refuse(404);
  });
  return server;
}

const hold = (...lines: CartLine[]) => app.useCart.setState({ lines });
function open(path: string) {
  const router = createMemoryRouter(app.routes, { initialEntries: [path] });
  render(<RouterProvider router={router} />);
  return router;
}
const at = (router: ReturnType<typeof open>, path: string) => waitFor(() => expect(router.state.location.pathname).toBe(path));
const main = () => within(screen.getByRole('main'));
const press = (name: string | RegExp) => act(async () => void fireEvent.click(main().getByRole('button', { name })));
const field = (name: string | RegExp) => main().getByLabelText<HTMLInputElement>(name);
const type = (name: string | RegExp, value: string) => fireEvent.change(field(name), { target: { value } });
const summary = () => screen.getByRole('region', { name: 'Order summary' }).textContent;
/** A visitor who went on without an account and gave a complete address. */
const ready = () => app.setDraft({ guest: true, email: 'ann@example.com', address: home });

describe('the cart before the checkout', () => {
  it('has its own storage key, and names the variant in the labels of a line', async () => {
    expect(app.CART_KEY).not.toBe('kovan-cart');
    hold(line('a', { variant: 'Long blade' }));
    serve();
    open('/cart');
    await screen.findByText('Prices and stock are up to date.');
    expect(main().getByRole('button', { name: 'Remove Knife a, Long blade' })).toBeTruthy();
    expect(main().getByRole('group', { name: 'Quantity of Knife a, Long blade' })).toBeTruthy();
    expect(main().getByRole('link', { name: 'Go to checkout' }).getAttribute('href')).toBe('/checkout');
  });

  it('keeps the other lines in the sum when the first one is repriced in another currency', async () => {
    hold(line('a'), line('b'));
    serve({ checks: [checked('a', { price: 5000, currency: 'PLN' }), checked('b')] });
    open('/cart');
    await screen.findByText(/Some lines changed/);
    // The page adds up only once the server has said it has no quote.
    await waitFor(() => expect(summary()).toContain('€10.00'));
    expect(main().getByText(/Now priced in PLN/).closest('li')!.textContent).toContain('Knife a');
    expect(app.useCart.getState().lines.map((l) => l.currency)).toEqual(['EUR', 'EUR']);
    expect(main().getByRole<HTMLButtonElement>('button', { name: 'Go to checkout' }).disabled).toBe(true);
  });

  it('checks again when another tab writes the cart', async () => {
    hold(line('a'));
    const server = serve();
    open('/cart');
    await screen.findByText('Prices and stock are up to date.');
    server.checks = [checked('a', { available: 2 })];
    const newValue = JSON.stringify({ version: 1, lines: [line('a', { quantity: 5 })] });
    act(() => void window.dispatchEvent(new StorageEvent('storage', { key: app.CART_KEY, newValue })));
    await screen.findByText('Quantity lowered to 2, no more is in stock.');
  });
});

describe('the way into the checkout', () => {
  it('leads back to the first missing step', async () => {
    serve();
    await at(open('/checkout/delivery'), '/cart');
    cleanup();
    hold(line('a'));
    await at(open('/checkout/address'), '/checkout');
    cleanup();
    app.setDraft({ guest: true });
    await at(open('/checkout/address'), '/checkout/delivery');
    cleanup();
    // The delivery step picks a single method itself.
    app.setDraft({ method: undefined });
    await at(open('/checkout/review'), '/checkout/delivery');
    cleanup();
    cleanup();
    app.setDraft({ method: 'courier' });
    await at(open('/checkout/review'), '/checkout/address');
  });

  it('keeps a draft from before the delivery came first, and asks it only for the method', async () => {
    hold(line('a'));
    // As the address step left it then: what was typed and what was sent on, no method yet.
    app.setDraft({ guest: true, email: 'ann@example.com', typed: { ...home, label: '' }, address: home });
    serve();
    const router = open('/checkout/review');
    await at(router, '/checkout/delivery');
    fireEvent.click(await main().findByRole('link', { name: 'Continue to the address' }));
    await at(router, '/checkout/address');
    expect((await main().findByLabelText<HTMLInputElement>('Recipient')).value).toBe('Ann Smith');
    expect(app.useDraft.getState().address).toEqual(home);
    cleanup();
    await at(open('/checkout/review'), '/checkout/review');
  });

  it('goes back to the cart when a line cannot be ordered', async () => {
    hold(line('a'), line('b'));
    ready();
    serve({ checks: [checked('a')] });
    await at(open('/checkout/delivery'), '/cart');
  });

  it('offers a visitor sign-in with a way back, or to go on without an account', async () => {
    hold(line('a'));
    serve();
    const router = open('/checkout');
    await screen.findByRole('heading', { level: 1, name: 'How do you want to order?' });
    fireEvent.click(main().getByRole('link', { name: 'Sign in' }));
    await at(router, '/signin');
    expect(router.state.location.state).toEqual({ from: '/checkout' });
    await act(() => router.navigate('/checkout'));
    await press('Continue without an account');
    await at(router, '/checkout/delivery');
  });
});

describe('the order of the steps', () => {
  const heading = (name: string) => screen.findByRole('heading', { level: 1, name });

  it('goes from the delivery to the address and the review, and back the same way, in both languages', async () => {
    for (const words of [
      { lang: 'en', steps: ['Delivery', 'Address', 'Review'], titles: ['How should it get to you?', 'Where should it go?', 'Check your order'], next: 'Continue to the address', submit: 'Review the order', back: 'Back to the delivery', checkout: 'Checkout', nav: 'Checkout steps' },
      { lang: 'pl', steps: ['Dostawa', 'Adres', 'Podsumowanie'], titles: ['Jak dostarczyć?', 'Dokąd wysłać?', 'Sprawdź zamówienie'], next: 'Przejdź do adresu', submit: 'Przejdź do podsumowania', back: 'Wróć do dostawy', checkout: 'Zamówienie', nav: 'Kroki zamówienia' },
    ] as const) {
      const steps = () => within(screen.getByRole('navigation', { name: words.nav }));
      const current = () => steps().getAllByRole('listitem').find((item) => item.getAttribute('aria-current') === 'step')!.textContent;
      cleanup();
      app.useSettings.setState({ lang: words.lang });
      app.clearDraft();
      app.setDraft({ guest: true });
      hold(line('a'));
      serve();
      const router = open('/checkout');
      await at(router, '/checkout/delivery');
      await heading(words.titles[0]);
      expect(document.activeElement).toBe(screen.getByRole('heading', { level: 1 }));
      expect(document.title).toContain(`${words.titles[0]} · ${words.checkout}`);
      expect(steps().getAllByRole('listitem').map((item) => item.textContent!.replace(/^\d/, ''))).toEqual(words.steps);
      fireEvent.click(await main().findByRole('link', { name: words.next }));
      await at(router, '/checkout/address');
      await heading(words.titles[1]);
      expect(document.activeElement).toBe(screen.getByRole('heading', { level: 1 }));
      expect(document.title).toContain(`${words.titles[1]} · ${words.checkout}`);
      expect(current()).toContain(words.steps[1]);
      expect(main().getByRole('link', { name: words.back }).getAttribute('href')).toBe('/checkout/delivery');
      expect(steps().getAllByRole('link').map((link) => link.getAttribute('href'))).toEqual(['/checkout/delivery']);
      type(words.lang === 'en' ? 'Email' : 'E-mail', 'ann@example.com');
      for (const [id, value] of [['recipient', 'Ann Smith'], ['line1', 'Prosta 1'], ['postal_code', '00-001'], ['city', 'Warsaw']] as const)
        fireEvent.change(document.getElementById(`address-${id}`)!, { target: { value } });
      await press(words.submit);
      await at(router, '/checkout/review');
      await heading(words.titles[2]);
      expect(steps().getAllByRole('link').map((link) => link.getAttribute('href'))).toEqual(['/checkout/delivery', '/checkout/address']);
      // The review lists the parts in the order they were given.
      expect(main().getAllByRole('heading', { level: 2 }).map((h) => h.textContent).slice(1, 3)).toEqual(words.steps.slice(0, 2));
      // The browser's back button.
      await act(() => router.navigate(-1));
      await at(router, '/checkout/address');
      await act(() => router.navigate(-1));
      await at(router, '/checkout/delivery');
    }
  });

  it('shows the chosen delivery and its price on the address step, also after a reload', async () => {
    hold(line('a'));
    app.setDraft({ guest: true, method: 'courier' });
    serve();
    const router = open('/checkout/address');
    await waitFor(() => expect(summary()).toContain('Total€25.00'));
    expect(summary()).toContain('Delivery€15.00');
    expect(router.state.location.pathname).toBe('/checkout/address');
  });

  it('reaches the address in a shop without delivery methods', async () => {
    hold(line('a'));
    app.setDraft({ guest: true });
    serve({ methods: [] });
    const router = open('/checkout/address');
    await at(router, '/checkout/delivery');
    fireEvent.click(await main().findByRole('link', { name: 'Continue to the address' }));
    await at(router, '/checkout/address');
    await waitFor(() => expect(summary()).toContain('DeliveryNo separate charge'));
  });
});

describe('the start of the checkout with a method already in the draft', () => {
  it.each([['an account', 'ann', false], ['a guest', '', true]])('leads %s to the delivery step', async (_, user, guest) => {
    hold(line('a'));
    app.setDraft({ guest, method: 'courier' });
    serve({ user });
    const router = open('/checkout');
    await at(router, '/checkout/delivery');
    await screen.findByRole('radio', { name: /Courier/ });
  });
});

describe('address and email', () => {
  it('focuses the first wrong field, keeps the draft in this tab only and sends nothing', async () => {
    hold(line('a'));
    app.setDraft({ guest: true, method: 'courier' });
    const server = serve();
    const router = open('/checkout/address');
    await screen.findByRole('heading', { level: 1, name: 'Where should it go?' });
    await press('Review the order');
    expect(document.activeElement).toBe(field('Email'));
    type('Email', 'ann@example.com');
    await press('Review the order');
    expect(document.activeElement).toBe(field('Recipient'));
    type('Recipient', 'Ann Smith');
    type('Street and number', 'Prosta 1');
    type('Postal code', '00-001');
    type('City', 'Warsaw');
    expect(main().queryByRole('checkbox', { name: /address book/ })).toBeNull();
    await press('Review the order');
    await at(router, '/checkout/review');
    expect(app.parseDraft(sessionStorage.getItem(app.DRAFT_KEY))).toMatchObject({ email: 'ann@example.com', address: home });
    expect(JSON.stringify({ ...localStorage })).not.toContain('Prosta');
    // The quote writes nothing: it is a read by POST.
    const written = server.calls.filter((c) => c.method !== 'GET' && c.url !== '/store/cart/quote' && !c.url.startsWith('/accounts/session/'));
    expect(new Set(written.map((c) => c.url))).toEqual(new Set(['/store/products/check']));
  });

  it("fills in a member's email and default address, and saves to the book only when asked", async () => {
    hold(line('a'));
    app.setDraft({ method: 'courier' });
    serve({ user: 'ann' });
    const router = open('/checkout/address');
    await waitFor(() => expect(field('Email').value).toBe('ann@example.com'));
    expect(field(/Home/).checked).toBe(true);
    expect(main().queryByLabelText('Recipient')).toBeNull();
    fireEvent.click(field('A different address'));
    expect(field('Save this address to my address book').checked).toBe(false);
    fireEvent.click(field(/Home/));
    await press('Review the order');
    await at(router, '/checkout/review');
    expect(app.useDraft.getState()).toMatchObject({ owner: 'ann', savedId: 'h', address: home });
  });

  it('keeps the focus on the page when the address book is read again', async () => {
    hold(line('a'));
    app.setDraft({ method: 'courier' });
    const server = serve({ user: 'ann', bookFails: 503 });
    open('/checkout/address');
    await screen.findByText('Your saved addresses did not load');
    server.bookFails = undefined;
    await press('Try again');
    expect(document.activeElement).toBe(screen.getByRole('heading', { level: 1 }));
    await screen.findByRole('radio', { name: /Home/ });
  });

  // The table of shared/email-address/src/tests.rs, as far as the form judges it.
  it('refuses at the field what is no address to send mail to', () => {
    const local = 'l'.repeat(64);
    const label = 'd'.repeat(63);
    const domain = `${label}.${label}.${label}.${'d'.repeat(61)}`;
    for (const good of [
      'a@x.io', ' Ann.B+x@sub.example-1.org ', "o'brien+kovan!#$%&*-/=?^_`{|}~@x-y.io", 'ż@żółw.pl', 'ann@localhost', `${local}@${domain}`,
    ]) expect(app.isOrderEmail(good), good).toBe(true);
    for (const bad of [
      '', 'a', '@x.io', 'a@', 'a@@x.io', 'a@b@x.io', 'a b@x.io', 'a\n@x.io', 'a@x..io', '.a@x.io', 'a..b@x.io', 'a@-x.io', 'a@x-.io', 'a@c_d.pl',
      'a@x.io,b@x.io', '<a@x.io>', 'Ann <a@x.io>', 'a\u{200d}@x.io', 'a@x\u{202e}.io', '€@x.io', '"a b"@x.io', 'a@[10.0.0.1]',
      `l${local}@x.io`, `${'ż'.repeat(33)}@x.io`, `a@d${label}.io`, `a@${domain}d`,
    ]) expect(app.isOrderEmail(bad), bad).toBe(false);
  });

  it('leaves to the server what an international domain maps to', () => {
    for (const unsure of ['a@xͺy.io', 'a@１.２.３.４', `a@${'é.'.repeat(32)}io`]) expect(app.isOrderEmail(unsure), unsure).toBe(true);
  });
});

describe('the draft and the user', () => {
  it("is cleared on sign-out and never passes to another user, while a visitor's goes into their account", async () => {
    const server = serve();
    app.setDraft({ guest: true, email: 'typed@example.com' });
    server.user = 'ann';
    await act(() => app.session.signIn('login', {}));
    expect(app.useDraft.getState()).toMatchObject({ owner: 'ann', email: 'typed@example.com' });
    server.user = 'bob';
    await act(() => app.session.signIn('login', {}));
    expect(app.useDraft.getState()).toEqual({ owner: 'bob' });
    app.setDraft({ address: home });
    await act(() => app.session.signOut());
    expect(app.useDraft.getState()).toEqual({ owner: '' });
    expect(sessionStorage.getItem(app.DRAFT_KEY)).toBeNull();
  });

  it('is dropped when the server answers that it has no accounts', async () => {
    const server = serve({ user: 'ann', logout: 404 });
    await act(() => app.session.signIn('login', {}));
    app.setDraft({ email: 'ann@example.com', address: home });
    await act(() => app.session.signOut());
    expect(server.calls.at(-1)!.url).toBe('/accounts/session/logout');
    expect(app.useDraft.getState()).toEqual({ owner: '' });
    expect(sessionStorage.getItem(app.DRAFT_KEY)).toBeNull();
  });

  it('is dropped after a reload that finds the session gone', async () => {
    hold(line('a'));
    app.setDraft({ owner: 'ann', email: 'ann@example.com', address: home });
    serve();
    await at(open('/checkout/delivery'), '/checkout');
    expect(sessionStorage.getItem(app.DRAFT_KEY)).toBeNull();
  });
});

describe('delivery', () => {
  it('shows the price, what is missing to free delivery and the total', async () => {
    hold(line('a', { quantity: 2 }));
    ready();
    serve({ methods: [courier(), courier({ key: 'zl', currency: 'PLN' })] });
    open('/checkout/delivery');
    const only = await screen.findByRole<HTMLInputElement>('radio', { name: /Courier: €15.00/ });
    expect(only.checked).toBe(true);
    expect(main().getAllByRole('radio')).toHaveLength(1);
    expect(main().getByText(/Free from €30.00. Add €10.00 more/)).toBeTruthy();
    expect(summary()).toContain('Total€35.00');
    expect(app.useDraft.getState().method).toBe('courier');
  });

  it('is free when the sum equals the amount', async () => {
    hold(line('a', { quantity: 3 }));
    ready();
    serve();
    open('/checkout/delivery');
    await screen.findByRole('radio', { name: /Courier: Free/ });
    expect(summary()).toContain('DeliveryFree');
    expect(summary()).toContain('Total€30.00');
  });

  it('says there is no separate charge only when no method is on in the currency', async () => {
    hold(line('a'));
    ready();
    serve({ methods: [courier({ currency: 'PLN' })] });
    open('/checkout/delivery');
    await screen.findByText('This shop delivers without a separate charge.');
    expect(summary()).toContain('Total€10.00');
    expect(app.useDraft.getState().method).toBeNull();
  });

  it('claims no free delivery and keeps the method while the currency is not checked', async () => {
    hold(line('a'));
    ready();
    app.setDraft({ method: 'courier' });
    const server = serve({ checkFails: 503, checks: [checked('a', { currency: 'PLN' })], methods: [courier({ currency: 'PLN' })] });
    open('/checkout/delivery');
    await screen.findByText(/could not be checked/);
    await waitFor(() => expect(server.calls.some((c) => c.url === '/store/delivery-methods')).toBe(true));
    await act(async () => {});
    expect(main().queryByText(/without a separate charge/)).toBeNull();
    expect(summary()).not.toContain('Total');
    expect(app.useDraft.getState().method).toBe('courier');
    server.checkFails = undefined;
    await press('Try again');
    await screen.findByRole('radio', { name: /Courier/ });
    expect(document.activeElement).toBe(screen.getByRole('heading', { level: 1 }));
  });

  it('names a changed price and a lowered quantity, which the cart page can no longer show', async () => {
    hold(line('a', { price: 900 }), line('b', { quantity: 5 }));
    ready();
    serve({ checks: [checked('a'), checked('b', { available: 2 })] });
    open('/checkout/delivery');
    await screen.findByText('Knife a: The price changed. It was €9.00 for one.');
    expect(main().getByText('Knife b: Quantity lowered to 2, no more is in stock.')).toBeTruthy();
  });

  it('is an error with a retry when the methods cannot be read, never free', async () => {
    hold(line('a'));
    ready();
    const server = serve({ methods: 503 });
    open('/checkout/delivery');
    await screen.findByText('The delivery methods did not load');
    expect(main().queryByText(/without a separate charge/)).toBeNull();
    expect(summary()).not.toContain('Total');
    server.methods = [courier()];
    await press('Try again');
    expect(document.activeElement).toBe(screen.getByRole('heading', { level: 1 }));
    await screen.findByRole('radio', { name: /Courier/ });
  });
});

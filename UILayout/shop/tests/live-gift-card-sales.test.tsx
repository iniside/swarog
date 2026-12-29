import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { createMemoryRouter, RouterProvider } from 'react-router';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { json, refuse } from './live-fixtures';

const left = vi.hoisted(() => vi.fn());
vi.mock('../src/live/checkout/leave', () => ({ leave: left }));

const OFFER = { currency: 'PLN', amounts: [5000, 10000], smallest: 1000, largest: 200000, first_day: '2026-12-20', last_day: '2027-12-20' };
const bought = (id: string, state: string, extra: object = {}) => ({ id, state, amount: 5000, currency: 'PLN', recipient_email: 'eva@mail.example', recipient_name: `Eva ${id}`, message: '', day: '2026-12-24', created_at: '2026-12-20T10:00:00Z', ...extra });
type Bought = ReturnType<typeof bought> & { url?: string; sends_left?: number };

/** The gift cards of a server; a refusal is answered once, and a status of 0 loses the answer. */
class Shop {
  guest = false;
  /** Null is not sold, a status is no answer. */
  offer: object | null | number = OFFER;
  armed = true;
  purchases: Bought[] = [];
  /** How a purchase stands when it is asked about alone. */
  stands: Record<string, Partial<Bought>> = {};
  buying: [number, string?][] = [];
  /** What the next purchases answer, in turn; then the page to pay on. */
  answers: Bought[] = [];
  sending: [number, string?, (() => void)?][] = [];
  calls: { route: string; body: Record<string, unknown> }[] = [];
  signedIn = true;

  made = (route: string) => this.calls.filter((call) => call.route === `POST ${route}`).map((call) => call.body);

  one(id: string): Bought {
    return { ...this.purchases.find((one) => one.id === id)!, ...this.stands[id] };
  }

  fetch = async (url: string, init: RequestInit = {}): Promise<Response> => {
    const method = init.method ?? 'GET';
    const body = (init.body ? JSON.parse(init.body as string) : {}) as Record<string, unknown>;
    this.calls.push({ route: `${method} ${url}`, body });
    const fail = ([status, words]: [number, string?, ...unknown[]]) => {
      if (status === 0) throw new TypeError('network');
      return refuse(status, words);
    };
    if (url === 'config.json') return json({ api_key: 'browser-key' });
    if (url === '/accounts/session/refresh' && !this.signedIn) return json({ status: 'Unauthorized', err: 'words' }, 401);
    if (url.startsWith('/accounts/session/')) return json({ user_id: 'ann', token: 'ann' });
    if (url === '/accounts/me') return json({ identities: [{ provider: this.guest ? 'guest' : 'password', subject: 'ann@example.com' }] });
    if (url === '/payments/provider') return json({ armed: this.armed });
    if (url === '/payments/methods') return json({ methods: [] });
    if (url === '/giftcards/mine') return json({ cards: [] });
    if (url === '/giftcards/selling') return typeof this.offer === 'number' ? refuse(this.offer) : json({ offer: this.offer });
    if (url === '/giftcards/purchases/list') return json({ items: this.purchases, next_cursor: '' });
    if (url === '/giftcards/purchases') {
      const refusal = this.buying.shift();
      if (refusal) return fail(refusal);
      return json(this.answers.shift() ?? bought('new', 'unpaid', { url: 'https://pay.example/new' }));
    }
    const [, id, send] = /^\/giftcards\/purchases\/([^/]+)(\/send)?$/.exec(url) ?? [];
    if (send) {
      const refusal = this.sending.shift();
      refusal?.[2]?.();
      if (refusal) return fail(refusal);
      Object.assign((this.stands[id!] ??= {}), { recipient_email: body.recipient_email, sends_left: (body.sends_left as number) - 1 });
    }
    if (id) return json({ purchase: this.one(id) });
    return refuse(404);
  };
}

let app: typeof import('../src/live/routes') & typeof import('../src/live/account/session') & typeof import('../src/state/settings');
let shop: Shop;

beforeEach(async () => {
  shop = new Shop();
  vi.stubGlobal('fetch', shop.fetch);
  vi.resetModules();
  app = { ...(await import('../src/live/routes')), ...(await import('../src/live/account/session')), ...(await import('../src/state/settings')) };
  app.useSettings.setState({ lang: 'en' });
});

afterEach(() => {
  cleanup();
  app.session.close();
  vi.unstubAllGlobals();
  localStorage.clear();
  sessionStorage.clear();
  left.mockReset();
});

async function open() {
  await act(() => app.session.signIn('login', {}));
  render(<RouterProvider router={createMemoryRouter(app.routes, { initialEntries: ['/account/gift-cards'] })} />);
}
const main = () => within(screen.getByRole('main'));
const says = (text: string | RegExp) => main().findByText(text);
const type = async (label: string | RegExp, value: string) => fireEvent.change(await main().findByLabelText(label), { target: { value } });
async function fill() {
  await type('Name of the recipient', ' Eva ');
  await type('Email of the recipient', 'eva@mail.example');
}
const press = async (name: string | RegExp) => fireEvent.click(await screen.findByRole('button', { name }));
const field = (label: string | RegExp) => main().getByLabelText<HTMLInputElement>(label);

it('buys a card once although the first answer was lost, and leaves to pay for it', async () => {
  shop.buying = [[0]];
  await open();
  await fill();
  await type(/^Message/, 'All the best');
  await type('Day of the mail', '2026-12-24');
  await press(/^Buy a card for PLN\s50\.00$/);
  expect(await says(/^We got no answer, and nothing was charged/)).toBeTruthy();
  await press(/^Buy a card for/);
  await waitFor(() => expect(left).toHaveBeenCalledWith('https://pay.example/new'));
  const [first, second] = shop.made('/giftcards/purchases');
  expect(second).toEqual(first);
  expect(first!.idempotency_key).toMatch(/^[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$/);
  expect(first!.purchase).toEqual({
    amount: 5000,
    currency: 'PLN',
    recipient_email: 'eva@mail.example',
    recipient_name: 'Eva',
    message: 'All the best',
    day: '2026-12-24',
    language: 'en',
    return_url: `${window.location.origin}${window.location.pathname}#/account/gift-cards`,
  });
});

it('goes on with the same purchase after the language was changed', async () => {
  shop.buying = [[0]];
  await open();
  await fill();
  await press(/^Buy a card for/);
  expect(await says(/^We got no answer, and nothing was charged/)).toBeTruthy();
  act(() => app.useSettings.setState({ lang: 'pl' }));
  await press(/^Kup kartę na/);
  await waitFor(() => expect(left).toHaveBeenCalledWith('https://pay.example/new'));
  const [first, second] = shop.made('/giftcards/purchases');
  expect(second!.idempotency_key).toBe(first!.idempotency_key);
  expect((second!.purchase as { language: string }).language).toBe('pl');
});

it.each([
  ['its page is not ready', 'unpaid', 'The payment page is not ready. Try again in a moment.', true],
  ['its page has ended', 'not_paid', /^The payment page of this purchase has ended/, false],
  ['it is already paid', 'waiting', /^This card is already paid/, false],
] as const)('says of a purchase without a page that %s, and starts another one only when it is over', async (_, state, words, same) => {
  shop.answers = [bought('new', state)];
  await open();
  await fill();
  await press(/^Buy a card for/);
  expect(await says(words)).toBeTruthy();
  expect(left).not.toHaveBeenCalled();
  await press(/^Buy a card for/);
  await waitFor(() => expect(left).toHaveBeenCalledWith('https://pay.example/new'));
  const [first, second] = shop.made('/giftcards/purchases');
  expect(second!.idempotency_key === first!.idempotency_key).toBe(same);
});

it('takes a free amount within its limits, and another purchase has another key', async () => {
  shop.buying = [[503], [503]];
  await open();
  await fill();
  await press('Another amount');
  await type('Amount in PLN', '9.99');
  await press('Buy the card');
  expect(field('Amount in PLN').getAttribute('aria-invalid')).toBe('true');
  expect(shop.made('/giftcards/purchases')).toHaveLength(0);
  for (const amount of ['12.50', '13']) {
    await type('Amount in PLN', amount);
    await press(/^Buy a card for/);
    expect(await says(/^We got no answer/)).toBeTruthy();
  }
  const [one, other] = shop.made('/giftcards/purchases');
  expect([one, other].map((body) => (body!.purchase as { amount: number }).amount)).toEqual([1250, 1300]);
  expect(one!.idempotency_key).not.toBe(other!.idempotency_key);
});

it.each([
  ['recipient_name_refused', 'Name of the recipient', /^Type a name/],
  ['recipient_refused', 'Email of the recipient', /^Type one email/],
  ['message_refused', /^Message/, /^At most 200 characters/],
  ['day_refused', 'Day of the mail', /^Choose a day/],
] as const)('puts the refusal %s at its field', async (word, label, words) => {
  shop.buying = [[400, `${word}: words`]];
  await open();
  await fill();
  await press(/^Buy a card for/);
  expect(await says(words)).toBeTruthy();
  await waitFor(() => expect(field(label).getAttribute('aria-invalid')).toBe('true'));
  expect(left).not.toHaveBeenCalled();
});

it.each([
  ['en', 'email_not_verified', 403, /^Confirm your email address first/],
  ['pl', 'gift_cards_not_sold', 409, /^Kart podarunkowych nie można teraz kupić/],
  ['en', 'too_many_purchases', 409, /^You started too many purchases/],
  ['pl', 'other_purchase', 409, /^Coś w tym zakupie/],
  ['en', 'guest_account', 403, /^You need an account to buy/],
  ['en', 'amount_not_sold', 409, /^This amount is not sold any more/],
] as const)('tells in %s why nothing was bought: %s', async (lang, word, status, words) => {
  shop.buying = [[status, `${word}: words`]];
  await open();
  await fill();
  act(() => app.useSettings.setState({ lang }));
  await press(lang === 'en' ? /^Buy a card for/ : /^Kup kartę na/);
  expect(await says(words)).toBeTruthy();
  expect(!!main().queryByRole('link', { name: 'Go to your profile' })).toBe(word === 'email_not_verified');
});

it.each([
  ['nothing is sold', (s: Shop): void => void (s.offer = null)],
  ['the server does not know the call', (s: Shop): void => void (s.offer = 404)],
  ['no provider takes payments', (s: Shop): void => void (s.armed = false)],
  ['a guest asks', (s: Shop): void => void (s.guest = true)],
] as const)('offers no card but shows those that were bought when %s', async (_, set) => {
  set(shop);
  shop.purchases = [bought('1', 'waiting')];
  await open();
  expect(await says('PLN 50.00 for Eva 1')).toBeTruthy();
  await act(async () => {});
  expect(main().queryByText('Buy a gift card for somebody')).toBeNull();
});

it('says in both languages how each card stands, and asks about an unpaid one', async () => {
  shop.purchases = [bought('1', 'unpaid'), bought('2', 'waiting'), bought('3', 'added'), bought('4', 'taken_back'), bought('5', 'something_new'), bought('6', 'sent', { sends_left: 0 })];
  shop.stands = { 1: { state: 'waiting' } };
  await open();
  await waitFor(() => expect(main().getAllByText('The mail with the code waits for its day.')).toHaveLength(2));
  for (const words of ['Somebody added the card to their account.', /^The shop took this card back\. The money goes back/, 'Unavailable', 'This card cannot be sent again any more.']) expect(main().getByText(words)).toBeTruthy();
  expect(main().queryByRole('button', { name: /^(Send again|Pay)/ })).toBeNull();
  act(() => app.useSettings.setState({ lang: 'pl' }));
  expect(main().getByText(/^Sklep wycofał tę kartę/)).toBeTruthy();
});

it('opens the page of an unpaid card as it is now', async () => {
  shop.purchases = [bought('1', 'unpaid')];
  shop.stands = { 1: { url: 'https://pay.example/1' } };
  await open();
  await press(/^Pay for the card/);
  await waitFor(() => expect(left).toHaveBeenCalledWith('https://pay.example/1'));
});

it('sends a card again to a corrected address, once although the answer was lost', async () => {
  shop.purchases = [bought('1', 'sent', { sends_left: 3 })];
  shop.sending = [[0]];
  await open();
  await press(/^Send again: /);
  const dialog = within(await screen.findByRole('dialog'));
  fireEvent.change(dialog.getByLabelText('Email of the recipient'), { target: { value: 'eve@mail.example' } });
  await press('Send again');
  expect(await dialog.findByText(/^We got no answer\./)).toBeTruthy();
  await press('Send again');
  expect(await says('A new code is on its way to eve@mail.example.')).toBeTruthy();
  const sent = { recipient_email: 'eve@mail.example', sends_left: 3 };
  expect(shop.made('/giftcards/purchases/1/send')).toEqual([sent, sent]);
});

it.each([
  ['sent_meanwhile', /^It was sent again meanwhile/, { sends_left: 2 }, true],
  ['card_added', /^Somebody has already added/, { state: 'added', sends_left: undefined }, false],
  ['card_stopped', /^The shop stopped this card/, { sends_left: undefined }, false],
  ['no_sends_left', /^This card cannot be sent again/, { sends_left: 0 }, false],
  ['not_sent_yet', /^The first mail is not out/, { state: 'waiting', sends_left: undefined }, false],
  ['gift_cards_off', /^Gift cards cannot be used now/, {}, true],
] as const)('tells why a card is not sent again: %s', async (word, words, now, goesOn) => {
  shop.purchases = [bought('1', 'sent', { sends_left: 3 })];
  shop.sending = [[409, `${word}: words`, () => void (shop.stands = { 1: now as Partial<Bought> })]];
  await open();
  await press(/^Send again: /);
  const dialog = within(await screen.findByRole('dialog'));
  await press('Send again');
  expect(await dialog.findByText(words)).toBeTruthy();
  await waitFor(() => expect(dialog.getByRole<HTMLButtonElement>('button', { name: 'Send again' }).disabled).toBe(!goesOn));
  if (word !== 'sent_meanwhile') return;
  await press('Send again');
  await waitFor(() => expect(shop.made('/giftcards/purchases/1/send').at(-1)!.sends_left).toBe(2));
});

it('leads from the link of the mail through signing in to the field for the code', async () => {
  shop.signedIn = false;
  const router = createMemoryRouter(app.routes, { initialEntries: ['/account/gift-cards'] });
  render(<RouterProvider router={router} />);
  await waitFor(() => expect(router.state.location.pathname).toBe('/signin'));
  expect(router.state.location.state).toEqual({ from: '/account/gift-cards' });
  await type(/^Email/, 'ann@example.com');
  fireEvent.change(document.querySelector('input[type=password]')!, { target: { value: 'Correct-horse-1' } });
  fireEvent.submit(document.querySelector('input[type=password]')!.closest('form')!);
  expect(await main().findByLabelText('Code of a gift card')).toBeTruthy();
});

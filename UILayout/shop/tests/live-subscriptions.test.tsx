import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { createMemoryRouter, RouterProvider } from 'react-router';
import { afterEach, beforeAll, describe, expect, it, vi } from 'vitest';
import { failureText, subscriptionText } from '../src/i18n/subscriptions';
import { card, json, refuse, refuseAt } from './live-fixtures';

const DAY = 86_400_000;
/** The day so many days from today. */
const on = (days: number) => new Date(Date.now() + days * DAY).toISOString().slice(0, 10);
const said = (days: number, locale = 'en-GB') => new Intl.DateTimeFormat(locale, { dateStyle: 'long', timeZone: 'UTC' }).format(Date.parse(on(days)));

type Row = Record<string, unknown> & { version: number; subscription: Record<string, unknown> };
const kept = (held: object = {}, extra: object = {}): Row => ({
  subscription: { id: 's1', state: 'active', product_id: 'a', quantity: 2, rhythm_months: 1, discount_percent: 10, delivery_method: 'courier', address_id: 'h', method_id: 'm1', told_total: 3300, currency: 'EUR', next_delivery: on(20), ...held },
  version: 4,
  created_at: '2026-12-01T10:00:00Z',
  state_since: '2026-12-01T10:00:00Z',
  next_number: 2,
  next_skipped: false,
  skipped: 0,
  rhythm_days: [1, 2, 3, 6].map((rhythm_months) => ({ rhythm_months, next_delivery: on(20 + 30 * (rhythm_months - 1)) })),
  told_total_holds: true,
  nearest_day: on(3),
  ...extra,
});
const open = (extra: object = {}) => ({ number: 2, day: on(3), skipped: false, charging: false, told: true, ...extra });

interface Call {
  url: string;
  method: string;
  body?: Record<string, unknown>;
}
interface Server {
  user: string;
  guest: boolean;
  mine: Row[] | number;
  /** The list does not answer, while changes are carried out. */
  unread?: boolean;
  armed: boolean;
  /** What a call after `/subscriptions/mine/s1/` answers instead, by its name. */
  refused: Record<string, [number, string]>;
  /** Carried out, the answer lost. */
  lost: string[];
  offers: object[] | number;
  cards: object[];
  held?: Promise<void>;
  calls: Call[];
}

let app: Awaited<ReturnType<typeof modules>>;

async function modules() {
  return { ...(await import('../src/live/routes')), ...(await import('../src/live/account/session')), ...(await import('../src/state/settings')) };
}

const visa = (id: string, last_four: string, state = 'active') => ({ id, brand: 'visa', last_four, expiry_month: 8, expiry_year: 2028, state });
const home = { recipient: 'Ann Smith', line1: 'Prosta 1', line2: '', postal_code: '00-001', city: 'Warsaw', country: 'PL', phone: '' };

/** Carries a change out as the service does: the same one again is no refusal, another one needs the version it saw. */
function carryOut(server: Server, call: string, body: Record<string, unknown>) {
  const row = (server.mine as Row[])[0]!;
  const held = row.subscription;
  if (call === 'change') {
    const { next_day: next, ...change } = body.change as Record<string, unknown>;
    const wish = { ...change, ...(next !== undefined && { next_delivery: next }) };
    if (Object.entries(wish).every(([key, value]) => held[key] === value)) return json(row);
    if (body.seen_version !== row.version) return refuse(409, 'changed_meanwhile: read it again');
    Object.assign(held, wish);
    if ('quantity' in wish || 'delivery_method' in wish) row.told_total_holds = false;
  }
  if (call === 'skip') row.next_skipped = body.skip;
  if (call === 'pause') held.state = 'paused';
  if (call === 'resume') Object.assign(held, { state: 'active', next_delivery: held.next_delivery ?? on(40) });
  if (call === 'end') {
    Object.assign(held, { state: 'ended', next_delivery: undefined });
    Object.assign(row, { state_reason: 'customer', take_up_until: new Date(Date.now() + 30 * DAY).toISOString(), take_up_until_day: on(30), rhythm_days: [] });
  }
  row.version += 1;
  return json(row);
}

function serve(extra: Partial<Server> = {}) {
  const server: Server = { user: 'ann', guest: false, mine: [kept()], armed: true, refused: {}, lost: [], offers: [{ product_id: 'a', discount_percent: 25, rhythms: [1, 3] }], cards: [visa('m1', '1881'), visa('m2', '4242')], calls: [], ...extra };
  vi.stubGlobal('fetch', async (url: string, init: RequestInit = {}) => {
    const body = typeof init.body === 'string' ? (JSON.parse(init.body) as Record<string, unknown>) : undefined;
    server.calls.push({ url, method: init.method ?? 'GET', body });
    if (url === 'config.json') return json({ api_key: 'browser-key' });
    if (url === '/accounts/session/logout') {
      server.user = '';
      return new Response(null, { status: 204 });
    }
    if (url.startsWith('/accounts/session/')) return server.user ? json({ user_id: server.user, token: `t-${server.user}`, access_expires_in_secs: 900 }) : refuseAt(url, 401);
    if (url === '/accounts/me') return json({ identities: [{ provider: server.guest ? 'guest' : 'password', subject: 'ann@example.com' }] });
    if (url === '/payments/provider') return json({ armed: server.armed });
    if (url === '/payments/methods') return json({ methods: server.cards });
    if (url === '/shipping/addresses') return json([{ id: 'h', label: 'Home', address: home, is_default: true }, { id: 'w', label: 'Work', address: { ...home, line1: 'Nowa 2' }, is_default: false }]);
    if (url === '/store/delivery-methods') return json([{ key: 'courier', names: { en: 'Courier', pl: 'Kurier' }, price: 1500, currency: 'EUR', estimated_days: 2 }, { key: 'post', names: { en: 'Post', pl: 'Poczta' }, price: 900, currency: 'EUR', estimated_days: 4 }, { key: 'box', names: { en: 'Locker' }, price: 900, currency: 'EUR', estimated_days: 4, kind: 'locker' }]);
    if (url === '/store/families/cards') return json([{ product_ids: ['a'], card: card('f', [{ id: 'a' }], { name: 'Oil', names: { en: 'Oil', pl: 'Olej' } }) }]);
    if (url === '/subscriptions/offers/list') return typeof server.offers === 'number' ? refuse(server.offers) : json(server.offers);
    if (url === '/subscriptions/mine') {
      const answer = server.unread ? refuse(503) : typeof server.mine === 'number' ? refuse(server.mine) : json(server.mine);
      await server.held;
      return answer;
    }
    const call = url.replace('/subscriptions/mine/s1/', '');
    if (call === url) return refuse(404, 'unknown operation');
    if (server.refused[call]) return refuse(...server.refused[call]);
    if (call === 'price') return json({ currency: 'EUR', discount_percent: 10, list_price: 1000, unit_price: 900, products_total: 900 * (body!.quantity as number), delivery: body!.delivery_method === 'post' ? 900 : 1500, total: 900 * (body!.quantity as number) + (body!.delivery_method === 'post' ? 900 : 1500) });
    const answer = carryOut(server, call, body!);
    if (server.lost.includes(call)) throw new TypeError('timed out');
    return answer;
  });
  return server;
}

async function show(lang: 'en' | 'pl' = 'en', path = '/account/subscriptions') {
  vi.resetModules();
  app = await modules();
  app.useSettings.setState({ lang });
  render(<RouterProvider router={createMemoryRouter(app.routes, { initialEntries: [path] })} />);
}

const button = (name: string | RegExp) => screen.getByRole('button', { name });
const press = (name: string | RegExp) => act(async () => void fireEvent.click(button(name)));
const dialog = () => within(screen.getByRole('dialog'));
const save = async (name = 'Save') => {
  await waitFor(() => expect((dialog().getByRole('button', { name }) as HTMLButtonElement).disabled).toBe(false));
  await act(async () => void fireEvent.click(dialog().getByRole('button', { name })));
};
const pick = (label: string, value: string) => act(async () => void fireEvent.change(dialog().getByLabelText(label), { target: { value } }));
const choose = async (label: string | RegExp) => {
  const radio = await dialog().findByLabelText(label);
  await act(async () => void fireEvent.click(radio));
};
const appears = () => act(async () => void document.dispatchEvent(new Event('visibilitychange')));
const entry = (name = 'Subscriptions') => screen.queryByRole('link', { name });
const asked = (server: Server, call: string) => server.calls.filter(({ url }) => url === `/subscriptions/mine/s1/${call}`);
const article = () => screen.findByRole('article', { name: 'Oil' });
const text = async () => (await article()).textContent!;

// The first import compiles the whole shop.
beforeAll(async () => void (await modules()), 60_000);
afterEach(() => {
  cleanup();
  app.session.close();
  vi.unstubAllGlobals();
  localStorage.clear();
  sessionStorage.clear();
});

describe('what the page tells of a subscription', () => {
  it('names the product, the next delivery, the total, the address and the card', async () => {
    serve();
    await show();
    const card = await article();
    await waitFor(() => expect(card.textContent).toContain('Visa ending in 1881'));
    for (const words of ['Active', '2 pcs, every month', '10% off', said(20), '€33.00', 'We mail you before we charge more', 'Prosta 1', 'Courier']) expect(card.textContent).toContain(words);
    expect(entry()).toBeTruthy();
  });

  it.each<[string, Row, string[], string[]]>([
    ['starting', kept({ state: 'starting' }), ['Starting', 'We are setting it up'], ['Pause: Oil', 'End: Oil']],
    ['a total told of other contents', kept({}, { told_total_holds: false }), ['We mail you the total before'], []],
    ['a total of an older service', kept({}, { told_total_holds: undefined, nearest_day: undefined }), ['We mail you the total before'], ['Move the next delivery: Oil']],
    ['an open delivery and the one after it', kept({}, { open: open() }), [said(3), `The one after it: ${said(20)}`], []],
    ['a skipped one', kept({}, { next_skipped: true }), [`${said(20)}, skipped`], ['Skip the next delivery: Oil']],
    ['a charge on its way', kept({}, { open: open({ charging: true }) }), ['We are charging your card'], ['Change the card: Oil', 'Skip the next delivery: Oil', 'Move the next delivery: Oil']],
    ['a declined charge and the next try', kept({}, { obstacle: 'charge_declined', next_try_day: on(3), open: open({ next_try: `${on(2)}T23:01:00Z` }) }), ['Your card was declined', `We try again on ${said(3)}`, 'With another card we try at once'], []],
    ['a card that cannot be charged', kept({}, { obstacle: 'method_unusable' }), ['The card cannot be charged'], []],
    ['a sold-out product', kept({}, { obstacle: 'out_of_stock' }), ['The product is sold out'], []],
    ['an unverified address', kept({}, { obstacle: 'email_not_verified' }), ['Your email address is not verified', 'Go to your profile'], []],
    ['an obstacle of a newer service', kept({}, { obstacle: 'constructor' }), ['The next delivery is held up'], []],
    ['a pause of its own', kept({ state: 'paused' }, { state_reason: 'customer' }), ['Paused', 'You stopped it.', `If you resume it now: ${said(20)}`], ['Pause: Oil', 'Skip the next delivery: Oil']],
    ['a pause after failed charges', kept({ state: 'paused' }, { state_reason: 'charge_failed' }), ['declined several times'], []],
    ['an end that can be taken back', kept({ state: 'ended', next_delivery: undefined }, { state_reason: 'customer', rhythm_days: [], take_up_until: `${on(9)}T23:01:00Z`, take_up_until_day: on(10) }), ['Ended', `until ${said(10)}`, 'Take it up again'], ['End: Oil', 'Change the card: Oil']],
    ['an end for good', kept({ state: 'ended', next_delivery: undefined }, { state_reason: 'start_failed', rhythm_days: [] }), ['It did not start'], ['Take up again: Oil']],
  ])('%s', async (_, row, there, gone) => {
    serve({ mine: [row] });
    await show();
    const card = await article();
    for (const words of there) expect(card.textContent).toContain(words);
    for (const name of gone) expect(screen.queryByRole('button', { name })).toBeNull();
  });

  it('promises neither a day nor a charge at once when the delivery has to be told again', async () => {
    serve({ mine: [kept({}, { obstacle: 'charge_declined', next_try_day: on(0), open: open({ told: false, next_try: new Date(Date.now() + 5_000).toISOString() }) })] });
    await show();
    expect(await text()).toContain('Your card was declined');
    expect(await text()).not.toContain('We try again on');
    expect(await text()).not.toContain('at once');
    await press('Change the card: Oil');
    expect(dialog().queryByText(/at once/)).toBeNull();
  });

  it.each<[string, Row, string, string]>([
    ['the next try', kept({}, { obstacle: 'charge_declined', open: open({ next_try: `${on(2)}T23:01:00Z` }) }), 'Your card was declined', 'We try again on'],
    ['taking it up', kept({ state: 'ended', next_delivery: undefined }, { state_reason: 'customer', rhythm_days: [], take_up_until: `${on(9)}T23:01:00Z` }), 'Take it up again', 'You can take it up again until'],
  ])('an older service tells no day of %s, and none is shown', async (_, row, there, gone) => {
    serve({ mine: [row] });
    await show();
    expect(await text()).toContain(there);
    expect(await text()).not.toContain(gone);
  });

  it('says in Polish that the amount may change', async () => {
    serve();
    await show('pl');
    expect((await screen.findByRole('article')).textContent).toContain('Zanim pobierzemy wyższą, napiszemy e-mail');
  });

  it('an order to pay by hand is linked, and the card cannot be changed meanwhile', async () => {
    serve({ mine: [kept({}, { obstacle: 'customer_needed', open: open({ charging: true, order_to_pay: 'o 1' }) })] });
    await show();
    await article();
    expect(screen.getByRole('link', { name: 'Pay for the order' }).getAttribute('href')).toBe('/orders/o%201');
    expect(await text()).toContain('Until then the card cannot be changed');
    expect(screen.queryByRole('button', { name: 'Change the card: Oil' })).toBeNull();
  });
});

describe('changes', () => {
  it('shows the new total before the quantity and the delivery are confirmed, and no old total after', async () => {
    const server = serve();
    await show();
    await article();
    await press(/Change the quantity/);
    await dialog().findByText('€33.00');
    expect((dialog().getByRole('button', { name: 'Save' }) as HTMLButtonElement).disabled).toBe(true);
    expect(dialog().queryByRole('option', { name: 'Locker' })).toBeNull();
    await pick('Quantity', '3');
    await pick('Delivery method', 'post');
    await dialog().findByText('€36.00');
    expect(asked(server, 'price').at(-1)!.body).toEqual({ quantity: 3, delivery_method: 'post' });
    expect(asked(server, 'change')).toEqual([]);
    await save();
    await screen.findByText('The change is saved');
    expect(asked(server, 'change')[0]!.body).toEqual({ seen_version: 4, change: { quantity: 3, delivery_method: 'post' } });
    expect(await text()).toContain('We mail you the total before');
    expect(await text()).not.toContain('€33.00');
  });

  it('without a total nothing can be confirmed', async () => {
    const server = serve({ refused: { price: [503, 'store did not answer'] } });
    await show();
    await article();
    await press(/Change the quantity/);
    await pick('Quantity', '3');
    await dialog().findByText(/The total could not be counted/);
    expect((dialog().getByRole('button', { name: 'Save' }) as HTMLButtonElement).disabled).toBe(true);
    server.refused = { price: [409, 'no_delivery: not to this'] };
    await act(async () => void fireEvent.click(dialog().getByRole('button', { name: 'Try again' })));
    await dialog().findByText(/This delivery method is not available/);
    server.refused = {};
    await act(async () => void fireEvent.click(dialog().getByRole('button', { name: 'Try again' })));
    await dialog().findByText('€42.00');
  });

  it('sends the day of a rhythm with it, and offers the rhythms of the shop', async () => {
    const server = serve();
    await show();
    await article();
    await press(/Change how often/);
    await choose(/every 3 months/);
    expect(dialog().queryByLabelText(/every 2 months/)).toBeNull();
    expect(screen.getByRole('dialog').textContent).toContain(`next delivery ${said(80)}`);
    await save();
    expect(asked(server, 'change')[0]!.body).toEqual({ seen_version: 4, change: { rhythm_months: 3, next_day: on(80) } });
  });

  it('a product that is not offered any more keeps its rhythm', async () => {
    serve({ offers: [] });
    await show();
    await article();
    await press(/Change how often/);
    await dialog().findByText(/does not offer this product in another rhythm/);
  });

  it('moves the day within what is possible, and warns that it comes after the open one', async () => {
    const server = serve({ mine: [kept({}, { open: open(), nearest_day: on(4) })] });
    await show();
    await article();
    await press(/Move the next delivery/);
    expect(screen.getByRole('dialog').textContent).toContain(`The delivery of ${said(3)} is being prepared already`);
    await pick('Day of the next delivery', on(2));
    await save();
    expect(asked(server, 'change')).toEqual([]);
    expect(document.activeElement).toBe(dialog().getByLabelText('Day of the next delivery'));
    await pick('Day of the next delivery', on(4));
    await save();
    expect(asked(server, 'change')[0]!.body).toEqual({ seen_version: 4, change: { next_day: on(4) } });
  });

  it('takes another address and another card, and the same card only while it is in the way', async () => {
    const server = serve();
    await show();
    await article();
    await press(/Change the address/);
    await choose(/Work/);
    await save();
    expect(asked(server, 'change').at(-1)!.body).toMatchObject({ change: { address_id: 'w' } });
    await press(/Change the card/);
    await dialog().findByLabelText(/1881/);
    expect((dialog().getByRole('button', { name: 'Save' }) as HTMLButtonElement).disabled).toBe(true);
    await choose(/4242/);
    await save();
    expect(asked(server, 'change').at(-1)!.body).toMatchObject({ change: { method_id: 'm2' } });
    server.mine = [kept({}, { obstacle: 'method_unusable' })];
    await appears();
    await screen.findByText('The card cannot be charged');
    await press('Card');
    await save();
    expect(asked(server, 'change').at(-1)!.body).toMatchObject({ change: { method_id: 'm1' } });
  });

  it('skips the open delivery or the next, and takes it back', async () => {
    const server = serve();
    await show();
    await article();
    await press('Skip the next delivery: Oil');
    await screen.findByText('The delivery is skipped');
    await press('Take the skip back: Oil');
    await screen.findByText('The delivery is not skipped any more');
    expect(asked(server, 'skip').map(({ body }) => body)).toEqual([{ number: 2, skip: true }, { number: 2, skip: false }]);
  });

  it('pauses, resumes on the nearest day in the same step, and ends', async () => {
    const server = serve();
    await show();
    await article();
    await press('Pause: Oil');
    await screen.findByText('The subscription is paused');
    await press('Resume: Oil');
    await choose(`As soon as possible: ${said(3)}`);
    await save('Resume');
    await screen.findByText('The subscription goes on');
    expect(asked(server, 'change')[0]!.body).toEqual({ seen_version: 6, change: { next_day: on(3) } });
    expect(await text()).toContain(said(3));
    await press('End: Oil');
    await save('End it');
    await screen.findByText('The subscription has ended');
    await press('Take up again: Oil');
    await save('Take it up again');
    await screen.findByText('The subscription goes on');
    expect(asked(server, 'resume')).toHaveLength(2);
  });

  it('says that it goes on when only the day was refused', async () => {
    serve({ mine: [kept({ state: 'paused' })], refused: { change: [409, 'day_not_possible: too near'] } });
    await show();
    await article();
    await press('Resume: Oil');
    await choose(/As soon as possible/);
    await save('Resume');
    await screen.findByText('It goes on, but the day was not moved');
    expect(await text()).toContain('Active');
    expect(await text()).toContain(`The next delivery is on ${said(20)}`);
  });

  it('does not say how the day stands when neither the change nor the list answered', async () => {
    const server = serve({ mine: [kept({ state: 'paused' })], lost: ['change'] });
    await show();
    await article();
    await press('Resume: Oil');
    await choose(/As soon as possible/);
    server.unread = true;
    await save('Resume');
    await screen.findByText('It goes on, but we do not know whether the day was moved');
    expect(screen.queryByText('It goes on, but the day was not moved')).toBeNull();
  });

  it('a pause can be taken instead of an end', async () => {
    const server = serve();
    await show();
    await article();
    await press('End: Oil');
    await choose('Pause instead');
    await save('Pause');
    await screen.findByText('The subscription is paused');
    expect(asked(server, 'end')).toEqual([]);
  });
});

describe('refusals', () => {
  it('a change made in another tab meanwhile is told, and shown as it stands', async () => {
    const server = serve();
    await show();
    await article();
    await press(/Change the quantity/);
    await pick('Quantity', '3');
    await dialog().findByText('€42.00');
    server.mine = [{ ...kept({ quantity: 5 }), version: 9 }];
    await save();
    await screen.findByText(/It was changed meanwhile/);
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
    expect(await text()).toContain('5 pcs');
  });

  it('after a lost answer the same press again is no second change', async () => {
    const server = serve({ lost: ['change'] });
    await show();
    await article();
    await press(/Change the address/);
    await choose(/Work/);
    await save();
    await dialog().findByText('We could not confirm the change');
    server.lost = [];
    await save();
    await screen.findByText('The change is saved');
    expect(asked(server, 'change').map(({ body }) => body!.seen_version)).toEqual([4, 4]);
    expect((server.mine as Row[])[0]!.version).toBe(5);
  });

  it.each(['no_address', 'method_unusable', 'not_offered'])('%s keeps the dialog open with its words', async (word) => {
    serve({ refused: { change: [409, `${word}: words of the server`] } });
    await show();
    await article();
    await press(/Change the address/);
    await choose(/Work/);
    await save();
    await dialog().findByText(subscriptionText.en.refused[word]!);
    expect(screen.queryByText(/words of the server/)).toBeNull();
  });

  it.each([
    ['charge_on_its_way', 409],
    ['delivery_passed', 409],
    ['paused', 409],
    ['no_such_subscription', 404],
  ])('%s is told on the page', async (word, status) => {
    serve({ refused: { skip: [status, `${word}: words`] } });
    await show();
    await article();
    await press('Skip the next delivery: Oil');
    await screen.findByText(subscriptionText.en.refused[word]!);
  });

  it('every other end of a call has words too', () => {
    const x = subscriptionText.en;
    expect(failureText(x, 404, 'unknown operation').body).toBe(x.notHere);
    expect(failureText(x, 403, '').body).toBe(x.notHere);
    expect(failureText(x, 409, 'constructor: words').body).toBe(x.notHere);
    expect(failureText(x, 429, '').body).toBe(x.limited);
    expect(failureText(x, 0, '')).toEqual({ title: x.unsureTitle, body: x.unsure });
    expect(Object.keys(subscriptionText.pl.refused)).toEqual(Object.keys(x.refused));
    expect(Object.keys(subscriptionText.pl.obstacles)).toEqual(Object.keys(x.obstacles));
  });
});

describe('who sees it', () => {
  it.each([404, 403])('an older service or key (%i) has no entry and no page', async (status) => {
    serve({ mine: status });
    await show();
    await screen.findByRole('heading', { name: /not|find/i });
    expect(entry()).toBeNull();
  });

  it('no answer is not "no subscriptions"', async () => {
    const server = serve({ mine: 503 });
    await show();
    await waitFor(() => expect(button('Try again')).toBeTruthy());
    expect(screen.queryByText('No subscriptions yet')).toBeNull();
    server.mine = [];
    await press('Try again');
    await screen.findByText('No subscriptions yet');
    expect(entry()).toBeTruthy();
  });

  it('what is known stays when a later read fails', async () => {
    const server = serve();
    await show();
    await article();
    server.mine = 503;
    await appears();
    await screen.findByText(/We could not check for changes/);
    await article();
  });

  it('with nothing to charge and none of their own there is no entry', async () => {
    serve({ mine: [], armed: false });
    await show();
    await screen.findByText('No subscriptions yet');
    expect(entry()).toBeNull();
  });

  it('a guest is told to create an account', async () => {
    serve({ mine: [], guest: true });
    await show();
    await screen.findByText('Subscriptions need an account');
    expect(screen.getByRole('link', { name: 'Create an account' }).getAttribute('href')).toBe('/register');
    expect(screen.queryByText('No subscriptions yet')).toBeNull();
  });

  it('a sign-out leaves nothing for the next person, not even a late answer', async () => {
    let release = () => {};
    const server = serve();
    await show();
    await article();
    server.held = new Promise((done) => (release = done));
    await appears();
    await act(async () => void (await app.session.signOut()));
    await screen.findByLabelText('Password');
    server.user = 'bob';
    server.mine = [];
    await act(async () => void (await app.session.retry()));
    await act(async () => release());
    expect(screen.queryByText('Oil')).toBeNull();
  });

  it('speaks Polish', async () => {
    serve({ mine: [kept({ rhythm_months: 3 }, { obstacle: 'charge_declined' })] });
    await show('pl');
    const card = await screen.findByRole('article', { name: 'Olej' });
    for (const words of ['Aktywna', '2 szt., co 3 miesiące', '10% taniej', said(20, 'pl-PL'), 'Karta została odrzucona', 'Kurier']) await waitFor(() => expect(card.textContent).toContain(words));
    expect(entry('Subskrypcje')).toBeTruthy();
    expect(subscriptionText.pl.every(6)).toBe('co 6 miesięcy');
  });
});

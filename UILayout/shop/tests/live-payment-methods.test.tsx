import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { createHashRouter, RouterProvider } from 'react-router';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cardName, paymentMethodsText, usedByText } from '../src/i18n/paymentMethods';
import { json, refuse, refuseAt } from './live-fixtures';

const { left } = vi.hoisted(() => ({ left: vi.fn() }));
vi.mock('../src/live/checkout/leave', () => ({ leave: left }));

const SAVING = '0b9f4a52-7a35-4c0e-9d5e-3b1f2a7c8d90';
const PAGE = '#/account/payment-methods';
const visa = (id = 'm1', extra: object = {}) => ({ id, brand: 'visa', last_four: '1881', expiry_month: 8, expiry_year: 2028, state: 'active', ...extra });

interface Server {
  /** Who the refresh cookie signs in; empty is nobody. */
  user: string;
  guest?: boolean;
  armed: boolean | number;
  methods: object[] | number;
  version: string;
  /** What starting a saving answers instead. */
  startRefused?: [number, string];
  url: string;
  /** The answers of the saving in turn; the last one stays. */
  saving: (object | number)[];
  removal: 'done' | 'lost' | 'failed';
  /** A start sent while this is pending is answered when it settles. */
  held?: Promise<void>;
  calls: { url: string; method: string; body?: unknown }[];
}

let app: Awaited<ReturnType<typeof modules>>;

async function modules() {
  return {
    ...(await import('../src/live/routes')),
    ...(await import('../src/live/account/session')),
    ...(await import('../src/live/savingReturn')),
    ...(await import('../src/state/settings')),
  };
}

function serve(extra: Partial<Server> = {}) {
  const server: Server = { user: 'ann', armed: true, methods: [], version: 'v1', url: `/payments/pretended/${SAVING}`, saving: [], removal: 'done', calls: [], ...extra };
  vi.stubGlobal('fetch', async (url: string, init: RequestInit = {}) => {
    const method = init.method ?? 'GET';
    server.calls.push({ url, method, body: typeof init.body === 'string' ? JSON.parse(init.body) : undefined });
    if (url === 'config.json') return json({ api_key: 'browser-key' });
    if (url === '/accounts/session/logout') {
      server.user = '';
      return new Response(null, { status: 204 });
    }
    if (url === '/accounts/session/login') server.user = 'ann';
    if (url.startsWith('/accounts/session/')) return server.user ? json({ user_id: server.user, token: `t-${server.user}`, access_expires_in_secs: 900 }) : refuseAt(url, 401);
    if (url === '/accounts/me') return json({ identities: [{ provider: server.guest ? 'guest' : 'password', subject: 'ann@example.com' }] });
    if (url === '/payments/provider') return typeof server.armed === 'number' ? refuse(server.armed) : json({ armed: server.armed });
    if (url.startsWith('/payments/consents/')) {
      const language = url.split('/').at(-1);
      return json({ version: server.version, language, text: `Text ${server.version} in ${language}` });
    }
    if (url === '/payments/methods') return typeof server.methods === 'number' ? refuse(server.methods) : json({ methods: server.methods });
    if (url === '/payments/savings') {
      await server.held;
      return server.startRefused ? refuse(...server.startRefused) : json({ saving_id: SAVING, url: server.url }, 201);
    }
    if (url === `/payments/savings/${SAVING}`) {
      const answer = server.saving.length > 1 ? server.saving.shift()! : server.saving[0]!;
      return typeof answer === 'number' ? refuse(answer, answer === 404 ? 'no such saving' : 'words') : json({ id: SAVING, ...answer });
    }
    if (method === 'DELETE') {
      if (server.removal === 'failed') return refuse(503);
      server.methods = (server.methods as { id: string }[]).filter(({ id }) => !url.endsWith(id));
      if (server.removal === 'lost') throw new TypeError('timed out');
      return new Response(null, { status: 204 });
    }
    return refuse(404, 'unknown operation');
  });
  return server;
}

/** A tab opened at the address: the modules are loaded anew, the storage of the tab is what it was. */
async function open(address = `/${PAGE}`, lang: 'en' | 'pl' = 'en') {
  vi.resetModules();
  window.history.replaceState(null, '', address);
  app = await modules();
  app.useSettings.setState({ lang });
  app.takeSavingReturn();
  render(<RouterProvider router={createHashRouter(app.routes)} />);
}

/** The tab is gone from the screen, as before a reload. */
function shut() {
  cleanup();
  app.session.close();
}

const button = (name: string | RegExp) => screen.getByRole('button', { name });
const press = (name: string | RegExp) => act(async () => void fireEvent.click(button(name)));
const entry = () => screen.queryByRole('link', { name: 'Payment methods' });
const asked = (server: Server, call: string) => server.calls.filter(({ method, url }) => `${method} ${url}` === call);
const asks = (server: Server) => asked(server, `GET /payments/savings/${SAVING}`).length;
const held = () => sessionStorage.getItem('kovan-live-saving');
const appears = () => act(async () => void document.dispatchEvent(new Event('visibilitychange')));
async function agreeAndGo() {
  await press('Add a card');
  fireEvent.click(await screen.findByLabelText('I have read this and I agree'));
  await press('Go to the provider');
}

beforeEach(() => {
  left.mockReset();
  vi.useFakeTimers({ shouldAdvanceTime: true });
});
afterEach(() => {
  shut();
  vi.useRealTimers();
  vi.unstubAllGlobals();
  localStorage.clear();
  sessionStorage.clear();
  window.history.replaceState(null, '', '/');
});

describe('what the page and the menu show', () => {
  it('with nothing armed there is no entry, and the page says that cards cannot be saved', async () => {
    serve({ armed: false });
    await open();
    await screen.findByText('Cards cannot be saved here now');
    expect(screen.queryByRole('button', { name: 'Add a card' })).toBeNull();
    expect(entry()).toBeNull();
  });

  it('with nothing armed a card that is there can still be removed', async () => {
    const server = serve({ armed: false, methods: [visa('m1', { state: 'expired' })] });
    await open();
    await screen.findByText('Visa ending in 1881');
    expect(entry()).toBeTruthy();
    expect(screen.getByText('Expired')).toBeTruthy();
    expect(screen.getByText('Ran out 08/2028')).toBeTruthy();
    expect(screen.queryByRole('button', { name: 'Add a card' })).toBeNull();
    await press('Remove Visa ending in 1881');
    await act(async () => void fireEvent.click(within(screen.getByRole('dialog')).getByRole('button', { name: 'Remove' })));
    await screen.findByText('Cards cannot be saved here now');
    expect(asked(server, 'DELETE /payments/methods/m1')).toHaveLength(1);
    await waitFor(() => expect(entry()).toBeNull());
  });

  it('an older service shows no entry, and its silence is not "not armed"', async () => {
    const server = serve({ armed: 404, methods: 404 });
    await open();
    await waitFor(() => expect(button('Try again')).toBeTruthy());
    expect(entry()).toBeNull();
    expect(screen.queryByText('Cards cannot be saved here now')).toBeNull();
    server.armed = 503;
    server.methods = [visa()];
    await press('Try again');
    await screen.findByText('We could not check whether a new card can be saved now.');
    expect(screen.getByText('Visa ending in 1881')).toBeTruthy();
  });

  it('speaks Polish, counted and all', async () => {
    serve({ methods: [visa('m1', { schedules: 3 })] });
    await open(`/${PAGE}`, 'pl');
    await screen.findByText('Visa, końcówka 1881');
    expect(screen.getByRole('link', { name: 'Metody płatności' })).toBeTruthy();
    await press('Usuń: Visa, końcówka 1881');
    expect(screen.getByRole('dialog').textContent).toContain('3 powtarzane płatności korzystają z tej karty');
    expect(usedByText(paymentMethodsText.pl, 5)).toContain('5 powtarzanych płatności korzysta');
    expect(usedByText(paymentMethodsText.pl, 1)).toContain('1 powtarzana płatność korzysta');
  });
});

describe('adding a card', () => {
  it('shows the consent in the language of the page and sends its version, then leaves for the provider', async () => {
    const server = serve();
    await open(`/kovan/?old=1${PAGE}`, 'pl');
    await act(async () => void fireEvent.click(await screen.findByRole('button', { name: 'Dodaj kartę' })));
    await screen.findByText('Text v1 in pl');
    await press('Przejdź do operatora');
    expect(asked(server, 'POST /payments/savings')).toHaveLength(0);
    expect(screen.getByRole('alert').textContent).toBe('Zaznacz pole, żeby przejść dalej.');
    fireEvent.click(screen.getByLabelText('Znam tę treść i wyrażam zgodę'));
    await press('Przejdź do operatora');
    expect(asked(server, 'POST /payments/savings')[0]!.body).toEqual({ consent_version: 'v1', language: 'pl', return_url: `${location.origin}/kovan/${PAGE}` });
    expect(left.mock.calls).toEqual([[`${location.origin}/payments/pretended/${SAVING}`]]);
  });

  it('a changed consent is shown anew and has to be agreed to again', async () => {
    const server = serve();
    await open();
    await screen.findByRole('button', { name: 'Add a card' });
    await press('Add a card');
    await screen.findByText('Text v1 in en');
    fireEvent.click(screen.getByLabelText('I have read this and I agree'));
    server.version = 'v2';
    server.startRefused = [409, 'consent_changed: the text was changed; read it again'];
    await press('Go to the provider');
    await screen.findByText('Text v2 in en');
    expect(screen.getByRole('alert').textContent).toContain('The text has changed');
    const box = screen.getByLabelText('I have read this and I agree') as HTMLInputElement;
    expect(box.checked).toBe(false);
    server.startRefused = undefined;
    server.url = 'https://provider.test/page';
    fireEvent.click(box);
    await press('Go to the provider');
    expect(asked(server, 'POST /payments/savings').at(-1)!.body).toMatchObject({ consent_version: 'v2' });
    expect(left.mock.calls).toEqual([['https://provider.test/page']]);
  });

  it.each([
    [403, 'guest_account: a guest cannot', 'A guest cannot save a card'],
    [403, 'email_not_verified: verify', 'Verify your email address'],
    [409, 'too_many_methods: full', 'You can have 10 cards'],
    [409, 'too_many_savings: wait', 'too many times within an hour'],
    [503, 'no_payment_provider: none', 'cannot save new cards'],
    [503, 'the account cannot be checked now; try again', 'The service did not answer'],
    [400, 'return_url is not at an allowed storefront origin', 'does not take this now'],
  ])('the refusal %i "%s" is told and nobody leaves', async (status, words, said) => {
    serve({ startRefused: [status, words], methods: [visa()] });
    await open();
    await screen.findByRole('button', { name: 'Add a card' });
    await agreeAndGo();
    expect((await screen.findByRole('alert')).textContent).toContain(said);
    expect(screen.queryByRole('link', { name: 'Go to your profile' }) !== null).toBe(words.startsWith('email_not_verified'));
    expect(left).not.toHaveBeenCalled();
  });

  it('a guest without an email is told to create an account, not sent to a profile', async () => {
    serve({ guest: true, startRefused: [403, 'email_not_verified: verify'] });
    await open();
    await screen.findByRole('button', { name: 'Add a card' });
    await agreeAndGo();
    expect((await screen.findByRole('alert')).textContent).toContain('A guest cannot save a card');
    expect(screen.getByRole('link', { name: 'Create an account' }).getAttribute('href')).toBe('#/register');
    expect(screen.queryByRole('link', { name: 'Go to your profile' })).toBeNull();
  });

  it('an address that is no page is not followed', async () => {
    serve({ url: 'javascript:alert(1)' });
    await open();
    await screen.findByRole('button', { name: 'Add a card' });
    await agreeAndGo();
    await screen.findByRole('alert');
    expect(left).not.toHaveBeenCalled();
  });

  it('whoever signed out meanwhile is not sent to the provider', async () => {
    let release = () => {};
    serve({ held: new Promise((done) => (release = done)) });
    await open();
    await screen.findByRole('button', { name: 'Add a card' });
    await agreeAndGo();
    await act(async () => void (await app.session.signOut()));
    await act(async () => release());
    expect(left).not.toHaveBeenCalled();
  });
});

describe('back from the provider', () => {
  const back = `/kovan/?payment_saving=${SAVING}${PAGE}`;

  it('takes the saving out of the address and asks until it is saved, then reads the list again', async () => {
    const server = serve({ saving: [{ state: 'open' }, 503, { state: 'saved', method: visa() }] });
    await open(back);
    expect(`${location.pathname}${location.search}${location.hash}`).toBe(`/kovan/${PAGE}`);
    await screen.findByText(/Checking with the payment provider/);
    await waitFor(() => expect(asks(server)).toBe(1));
    server.methods = [visa()];
    await act(() => vi.advanceTimersByTimeAsync(5_000));
    await screen.findByText('Your card is saved');
    expect(screen.getByText('Visa ending in 1881 is on the list below.')).toBeTruthy();
    await screen.findByRole('list', { name: 'Saved cards' });
    await appears();
    await act(() => vi.advanceTimersByTimeAsync(60_000));
    expect(asks(server)).toBe(3);
    expect(held()).toBeNull();
  });

  it.each([
    [{ state: 'declined' }, 'The card was not saved'],
    [{ state: 'ended' }, 'No card was added'],
    [{ state: 'saved' }, 'It has been removed since then.'],
    [404, 'We do not find that card in your account'],
  ])('tells the end %o', async (answer, said) => {
    const server = serve({ saving: [answer] });
    await open(back);
    await screen.findByText(said);
    expect(asks(server)).toBe(1);
    expect(held()).toBeNull();
  });

  it('stops asking after a while, and goes on when told to', async () => {
    const server = serve({ saving: [{ state: 'open' }] });
    await open(back);
    await waitFor(() => expect(asks(server)).toBe(1));
    await act(() => vi.advanceTimersByTimeAsync(200_000));
    expect(asks(server)).toBe(8);
    server.saving = [{ state: 'ended' }];
    await press('Check again');
    await screen.findByText('No card was added');
  });

  it('goes on after a reload', async () => {
    const server = serve({ saving: [{ state: 'open' }] });
    await open(back);
    await waitFor(() => expect(asks(server)).toBe(1));
    shut();
    server.saving = [{ state: 'saved', method: visa() }];
    await open(location.href);
    await screen.findByText('Your card is saved');
  });

  it('works in a tab that did not start it, and a tab left open learns of the card', async () => {
    const server = serve();
    await open();
    await screen.findByText('No saved cards yet');
    server.methods = [visa()];
    await appears();
    await screen.findByText('Visa ending in 1881');
    shut();
    sessionStorage.clear();
    server.saving = [{ state: 'saved', method: visa() }];
    await open(back);
    await screen.findByText('Your card is saved');
  });

  it('waits for whoever has to sign in first', async () => {
    const server = serve({ user: '', saving: [{ state: 'declined' }] });
    await open(back);
    fireEvent.change(await screen.findByLabelText('Email'), { target: { value: 'ann@example.com' } });
    fireEvent.change(screen.getByLabelText('Password'), { target: { value: 'Secret12345' } });
    expect(asks(server)).toBe(0);
    await act(async () => void fireEvent.submit(screen.getByLabelText('Email').closest('form')!));
    await screen.findByText('The card was not saved');
  });

  it('a sign-out leaves nothing for the next person', async () => {
    const server = serve({ methods: [visa()], saving: [{ state: 'open' }] });
    await open(back);
    await screen.findByText('Visa ending in 1881');
    await act(async () => void (await app.session.signOut()));
    await screen.findByLabelText('Password');
    expect(screen.queryByText('Visa ending in 1881')).toBeNull();
    expect(held()).toBeNull();
    const before = asks(server);
    server.user = 'bob';
    server.methods = [];
    await act(async () => void (await app.session.retry()));
    window.location.hash = PAGE;
    await screen.findByText('No saved cards yet');
    await act(() => vi.advanceTimersByTimeAsync(60_000));
    expect(asks(server)).toBe(before);
  });

  it('a parameter that is no saving only leaves the address', async () => {
    serve();
    await open(`/?a=1&payment_saving=x${PAGE}`);
    await screen.findByText('No saved cards yet');
    expect(location.search).toBe('?a=1');
    expect(held()).toBeNull();
  });
});

describe('removing a card', () => {
  const confirm = () => act(async () => void fireEvent.click(within(screen.getByRole('dialog')).getByRole('button', { name: 'Remove' })));

  it('warns with the number of repeated payments, or without it when the server does not count', async () => {
    const server = serve({ methods: [visa('m1', { schedules: 2 }), { ...visa('m2'), last_four: '0001' }, visa('m3', { last_four: '0002', schedules: 0 })] });
    await open();
    await screen.findByText('Visa ending in 1881');
    for (const [four, said] of [['1881', '2 repeated payments use it'], ['0001', 'A repeated payment that uses it'], ['0002', 'No repeated payment uses it.']] as const) {
      await press(`Remove Visa ending in ${four}`);
      expect(screen.getByRole('dialog').textContent).toContain(said);
      await press('Cancel');
    }
    expect(server.calls.filter(({ method }) => method === 'DELETE')).toEqual([]);
  });

  it('the news that a card is saved goes with the card', async () => {
    serve({ methods: [visa()], saving: [{ state: 'saved', method: visa() }] });
    await open(`/?payment_saving=${SAVING}${PAGE}`);
    await screen.findByText('Your card is saved');
    await press('Remove Visa ending in 1881');
    await confirm();
    await screen.findByText('The card is removed.');
    expect(screen.queryByText('Your card is saved')).toBeNull();
  });

  it('a lost answer is settled by the list, and a refusal keeps the card', async () => {
    const server = serve({ methods: [visa()], removal: 'failed' });
    await open();
    await screen.findByText('Visa ending in 1881');
    await press('Remove Visa ending in 1881');
    await confirm();
    await screen.findByText(/could not confirm that the card was removed/);
    expect(screen.getByText('Visa ending in 1881')).toBeTruthy();
    server.removal = 'lost';
    await press('Remove Visa ending in 1881');
    await confirm();
    await screen.findByText('The card is removed.');
    expect(screen.queryByText('Visa ending in 1881')).toBeNull();
  });
});

it('a brand without a name of its own is a card, and the pretended one says so', () => {
  expect(cardName(paymentMethodsText.en, { brand: 'constructor', lastFour: '9999' })).toBe('Card ending in 9999');
  expect(cardName(paymentMethodsText.pl, { brand: 'pretended', lastFour: '0001' })).toBe('Udawana karta, końcówka 0001');
});

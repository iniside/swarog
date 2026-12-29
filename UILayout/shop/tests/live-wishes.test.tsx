import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { createMemoryRouter, RouterProvider } from 'react-router';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { card, facets, family, json, refuse } from './live-fixtures';

const KEY = 'kovan-live-wishes';

interface Server {
  /** Who the refresh cookie signs in; empty is nobody. */
  user: string;
  /** The number of the user's session. */
  sid: number;
  guests: Set<string>;
  lists: Record<string, string[]>;
  /** The family of a product; a product without one here is unknown. */
  families: Record<string, string>;
  offSale: Set<string>;
  room: number;
  /** A server without wishes answers 404 to all of their routes. */
  wishes: boolean;
  /** The status a write of the list answers instead. */
  writeFails?: number;
  /** The status reading the list answers instead. */
  readFails?: number;
  /** A read of the list sent while this is pending is answered when it settles. */
  heldRead?: Promise<void>;
  /** A PUT sent while this is pending is answered when it settles. */
  held?: Promise<void>;
  /** The users whose `/accounts/me` fails. */
  meFails: Set<string>;
  calls: { url: string; method: string; body?: { product_ids?: string[] } }[];
}

let app: Awaited<ReturnType<typeof load>>;

async function load() {
  return {
    ...(await import('../src/live/routes')),
    ...(await import('../src/live/account/session')),
    ...(await import('../src/live/account/me')),
    ...(await import('../src/live/wishes')),
    ...(await import('../src/state/settings')),
  };
}

async function reload() {
  vi.resetModules();
  app = await load();
  app.useSettings.setState({ lang: 'en' });
}

beforeEach(reload);

afterEach(() => {
  cleanup();
  app.session.close();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  localStorage.clear();
  sessionStorage.clear();
});

function serve(extra: Partial<Server> = {}) {
  const server: Server = { user: '', sid: 1, guests: new Set(), lists: {}, families: { a: 'fa', b: 'fb' }, offSale: new Set(), room: 100, wishes: true, meFails: new Set(), calls: [], ...extra };
  const productsOf = (familyId: string) => Object.keys(server.families).filter((id) => server.families[id] === familyId && !server.offSale.has(id));
  const cardOf = (familyId: string) => {
    const on = productsOf(familyId);
    return { ...card(familyId, on.length > 0 ? on.map((id) => ({ id })) : [{ id: 'x' }]), ...(on.length === 0 && { variants: [] }) };
  };
  vi.stubGlobal('fetch', async (url: string, init: RequestInit = {}) => {
    const method = init.method ?? 'GET';
    const body = typeof init.body === 'string' ? JSON.parse(init.body) : undefined;
    server.calls.push({ url, method, body });
    if (url === 'config.json') return json({ api_key: 'browser-key' });
    if (url === '/accounts/session/guest') {
      server.user = 'guest-1';
      server.guests.add('guest-1');
    }
    // The same user from now on with an account, in a session of its own.
    if (url === '/accounts/session/guest/register') {
      server.guests.delete(server.user);
      server.sid += 1;
    }
    if (url === '/accounts/session/login') server.user = body.email;
    if (url === '/accounts/session/logout') {
      server.user = '';
      return new Response(null, { status: 204 });
    }
    if (url.startsWith('/accounts/session/')) return server.user ? json({ user_id: server.user, token: `h.${btoa(JSON.stringify({ sid: `${server.user} ${server.sid}` }))}.s` }) : json({}, 401);
    if (url === '/accounts/me' && server.meFails.has(server.user)) return refuse(503);
    if (url === '/accounts/me') return json({ identities: [{ provider: server.guests.has(server.user) ? 'guest' : 'password', subject: 's' }] });
    if (url === '/store/families/list') return json({ items: [cardOf('fa')], next_cursor: '', facets: facets() });
    if (url === '/store/families/cards') {
      const asked: string[] = body.product_ids;
      if (asked.length > 50) return refuse(400);
      const found = [...new Set(asked.flatMap((id) => server.families[id] ?? []))].sort();
      return json(found.map((id) => ({ product_ids: asked.filter((p) => server.families[p] === id), card: cardOf(id) })));
    }
    if (url.startsWith('/store/families/')) {
      const id = url.slice('/store/families/'.length);
      const of = server.families[id];
      return of ? json(family(of, productsOf(of).map((p) => ({ id: p })))) : refuse(404);
    }
    if (!url.startsWith('/wishes/') || !server.wishes) return refuse(404);
    const user = server.user;
    const list = (server.lists[user] ??= []);
    if (method === 'PUT') await server.held;
    if (method === 'GET') {
      await server.heldRead;
      if (server.readFails) return refuse(server.readFails);
    }
    if (method === 'GET') return json({ items: list.map((id) => ({ product_id: id, added_at: '2026-12-23T00:00:00Z' })) });
    if (server.writeFails) return refuse(server.writeFails);
    if (url === '/wishes/mine/import') {
      const fresh = (body.product_ids as string[]).filter((id) => server.families[id] && !list.some((held) => server.families[held] === server.families[id]));
      const taken = fresh.slice(0, Math.max(0, server.room - list.length));
      list.unshift(...taken);
      return json({ did_not_fit: fresh.slice(taken.length), unknown: (body.product_ids as string[]).filter((id) => !server.families[id]) });
    }
    const id = url.slice('/wishes/mine/'.length);
    if (method === 'DELETE') {
      server.lists[server.user] = list.filter((held) => server.families[held] !== server.families[id]);
      return new Response(null, { status: 204 });
    }
    const held = list.find((other) => server.families[other] === server.families[id]);
    if (held) return json({ product_id: held });
    if (list.length >= server.room) return refuse(409);
    list.unshift(id);
    return json({ product_id: id });
  });
  return server;
}

function open(path: string) {
  const router = createMemoryRouter(app.routes, { initialEntries: [path] });
  render(<RouterProvider router={router} />);
  return router;
}
const main = () => within(screen.getByRole('main'));
const press = (element: HTMLElement) => act(async () => void fireEvent.click(element));
const copy = () => ({ ids: [] as string[], kept: {} as Record<string, string[]>, ...JSON.parse(localStorage.getItem(KEY) ?? '{}') });
const stored = () => copy().ids;
const signIn = (user: string) => act(async () => void (await app.session.signIn('login', { email: user })));
const signOut = () => act(async () => void (await app.session.signOut()));
const modeIs = (mode: string) => waitFor(() => expect(app.useWishes.getState().mode).toBe(mode));
function gate() {
  let release!: () => void;
  const held = new Promise<void>((resolve) => (release = resolve));
  return { held, release };
}
const target = (familyId: string, productId: string) => ({ familyId, productId, productIds: [productId] });
const keep = (...ids: string[]) => localStorage.setItem(KEY, JSON.stringify({ version: 1, ids }));
const heart = () => main().findByRole('button', { name: /: Name fa$/ });
const pressed = (element: HTMLElement) => element.getAttribute('aria-pressed');
const sent = (server: Server, url: string) => server.calls.filter((call) => call.url === url);
const rows = () => main().queryAllByRole('listitem');

describe('a visitor', () => {
  it('keeps the list in the browser, through a guest checkout, and hands it over on registering', async () => {
    const server = serve();
    open('/product/a');
    const button = await heart();
    expect(pressed(button)).toBe('false');
    await press(button);
    await waitFor(() => expect(stored()).toEqual(['a']));
    expect(pressed(button)).toBe('true');
    expect(sent(server, '/accounts/session/guest')).toEqual([]);

    // What the checkout does for a visitor without an account.
    await act(async () => void (await app.session.signIn('guest', {})));
    await waitFor(() => expect(app.useWishes.getState().mode).toBe('browser'));
    expect(sent(server, '/accounts/me')).toHaveLength(1);
    // Its alerts are a guest's to ask for; its list stays in the browser.
    expect(server.calls.filter((call) => call.url.startsWith('/wishes/mine'))).toEqual([]);
    expect(stored()).toEqual(['a']);
    expect(pressed(button)).toBe('true');

    await act(async () => void (await app.register({ email: 'ann@example.com', password: 'x', name: '', language: 'en' })));
    expect(app.session.state.getState().userId).toBe('guest-1');
    await waitFor(() => expect(server.lists['guest-1']).toEqual(['a']));
    await waitFor(() => expect(stored()).toEqual([]));
    expect(pressed(button)).toBe('true');

    // The account's list is not the next visitor's.
    await act(async () => void (await app.session.signOut()));
    await waitFor(() => expect(pressed(button)).toBe('false'));
  });

  it('turns the heart of a listing card, naming its product', async () => {
    serve();
    open('/products');
    const button = await main().findByRole('button', { name: 'Save Name fa to wishlist' });
    await press(button);
    expect(button.getAttribute('aria-label')).toBe('Remove Name fa from wishlist');
    expect(pressed(button)).toBe('true');
    await waitFor(() => expect(screen.getByRole('link', { name: 'Wishlist, 1 saved' })).toBeTruthy());
    await press(button);
    await waitFor(() => expect(stored()).toEqual([]));
    expect(pressed(button)).toBe('false');
  });

  it('sees one row for a family and takes both its products off with it; one off sale stays', async () => {
    serve({ families: { a: 'fa', a2: 'fa', b: 'fb' }, offSale: new Set(['b']) });
    keep('a', 'b', 'a2', 'nothing');
    open('/wishlist');
    await waitFor(() => expect(rows()).toHaveLength(2));
    expect(rows()[1]!.textContent).toContain('Not available now');
    expect(rows()[0]!.textContent).not.toContain('Not available now');
    await press(main().getByRole('button', { name: 'Remove Name fa from wishlist' }));
    await waitFor(() => expect(rows()).toHaveLength(1));
    expect(stored()).toEqual(['b', 'nothing']);
  });

  it('reads a list over 50 in parts', async () => {
    const families = Object.fromEntries(Array.from({ length: 60 }, (_, n) => [`p${n}`, `f${n}`]));
    const server = serve({ families });
    keep(...Object.keys(families));
    open('/wishlist');
    await waitFor(() => expect(rows()).toHaveLength(60));
    expect(sent(server, '/store/families/cards').every((call) => call.body!.product_ids!.length <= 50)).toBe(true);
  });

  it('starts empty over a stored value that is rubbish, and lives in memory where storage is blocked', async () => {
    localStorage.setItem(KEY, '{"version":1,"ids":');
    serve();
    open('/wishlist');
    expect(await main().findByText('Nothing saved yet')).toBeTruthy();
    cleanup();
    app.session.close();

    await reload();
    for (const method of ['getItem', 'setItem'] as const)
      vi.spyOn(Storage.prototype, method).mockImplementation(() => {
        throw new Error('blocked');
      });
    open('/product/a');
    const button = await heart();
    await press(button);
    await waitFor(() => expect(app.useWishes.getState().copy.ids).toEqual(['a']));
    expect(pressed(button)).toBe('true');
  });
});

describe('a customer', () => {
  it('keeps what did not fit, is told, and it moves once there is room', async () => {
    const server = serve({ user: 'ann', families: { a: 'fa', b: 'fb', c: 'fc' }, lists: { ann: ['c'] }, room: 2 });
    keep('a', 'b');
    open('/wishlist');
    expect(await main().findByText('Saved here and not added to your account: 1. They stay in this browser.')).toBeTruthy();
    expect(server.lists.ann).toEqual(['a', 'c']);
    expect(copy().kept).toEqual({ ann: ['b'] });
    await waitFor(() => expect(rows()).toHaveLength(3));
    expect(main().getByText('Kept in this browser only')).toBeTruthy();

    await press(main().getByRole('button', { name: 'Remove Name fc from wishlist' }));
    await waitFor(() => expect(server.lists.ann).toEqual(['b', 'a']));
    await waitFor(() => expect(copy().kept).toEqual({}));
    expect(main().queryByText(/not added to your account/)).toBeNull();
  });

  it('keeps the copy the server did not confirm, and can try again', async () => {
    const server = serve({ user: 'ann', writeFails: 503 });
    keep('a');
    open('/wishlist');
    expect(await main().findByText('Your saved pieces were not added to your account')).toBeTruthy();
    expect(copy().kept).toEqual({ ann: ['a'] });
    server.writeFails = undefined;
    await press(main().getByRole('button', { name: 'Try again' }));
    await waitFor(() => expect(copy().kept).toEqual({}));
    expect(server.lists.ann).toEqual(['a']);
  });

  it('gets the heart back with a word when a call fails', async () => {
    const server = serve({ user: 'ann', writeFails: 503 });
    open('/product/a');
    const button = await heart();
    await press(button);
    expect(await screen.findByText('That was not saved. Try again.')).toBeTruthy();
    expect(pressed(button)).toBe('false');
    expect(server.lists.ann).toEqual([]);
    expect(stored()).toEqual([]);
  });

  it('removes a family from the account with one of its products', async () => {
    const server = serve({ user: 'ann', families: { a: 'fa', a2: 'fa' }, lists: { ann: ['a2'] } });
    open('/product/a');
    const button = await heart();
    await waitFor(() => expect(pressed(button)).toBe('true'));
    await press(button);
    await waitFor(() => expect(server.lists.ann).toEqual([]));
    expect(pressed(button)).toBe('false');
  });

  it('keeps hearts in the browser on a server without wishes', async () => {
    const server = serve({ user: 'ann', wishes: false });
    keep('b');
    open('/product/a');
    const button = await heart();
    await press(button);
    await waitFor(() => expect(copy().kept).toEqual({ ann: ['a', 'b'] }));
    expect(stored()).toEqual([]);
    expect(pressed(button)).toBe('true');
    expect(server.calls.filter((call) => call.url.startsWith('/wishes/') && call.method !== 'GET')).toEqual([]);
  });

  it('shows and hands over what was left behind to its own account only', async () => {
    const server = serve({ user: 'ann', families: { a: 'fa', b: 'fb', c: 'fc' }, lists: { ann: ['c'] }, room: 1 });
    // A copy stored before there were marks.
    keep('a');
    open('/wishlist');
    await waitFor(() => expect(copy().kept).toEqual({ ann: ['a'] }));
    expect(stored()).toEqual([]);

    await signOut();
    expect(await main().findByText('Nothing saved yet')).toBeTruthy();
    // What a visitor hearts now carries no mark.
    await act(async () => void (await app.setWish(target('fb', 'b'), true)));
    expect(stored()).toEqual(['b']);

    await signIn('bob');
    await waitFor(() => expect(server.lists.bob).toEqual(['b']));
    await waitFor(() => expect(rows()).toHaveLength(1));
    expect(main().queryByText('Name fa')).toBeNull();
    expect(copy()).toMatchObject({ ids: [], kept: { ann: ['a'] } });

    await signOut();
    server.room = 100;
    await signIn('ann');
    await waitFor(() => expect(server.lists.ann).toEqual(['a', 'c']));
    await waitFor(() => expect(copy().kept).toEqual({}));
  });

  it('drops the presses still waiting when another user has signed in by their turn', async () => {
    const put = gate();
    const server = serve({ user: 'ann', families: { a: 'fa', b: 'fb', c: 'fc' }, lists: { ann: ['c'], bob: ['c'] }, held: put.held });
    open('/cart');
    await modeIs('account');
    const first = app.setWish(target('fa', 'a'), true);
    await waitFor(() => expect(sent(server, '/wishes/mine/a')).toHaveLength(1));
    const second = app.setWish(target('fb', 'b'), true);
    const removal = app.setWish(target('fc', 'c'), false);
    await signOut();
    await signIn('bob');
    await act(async () => put.release());

    await first;
    expect(await second).toBe('failed');
    expect(await removal).toBe('failed');
    await modeIs('account');
    expect(server.lists.bob).toEqual(['c']);
    expect(copy()).toMatchObject({ ids: [], kept: {} });
    expect(app.useWishes.getState().account).toEqual(['c']);
  });

  it.each([false, true])("keeps a late answer out of the next user's list (their profile fails: %s)", async (fails) => {
    const put = gate();
    const server = serve({ user: 'ann', lists: { bob: [] }, held: put.held, meFails: new Set(fails ? ['bob'] : []) });
    open('/cart');
    await modeIs('account');
    const first = app.setWish(target('fa', 'a'), true);
    await waitFor(() => expect(sent(server, '/wishes/mine/a')).toHaveLength(1));
    await signOut();
    await signIn('bob');
    await act(async () => {
      put.release();
      await first;
    });

    await modeIs(fails ? 'failed' : 'account');
    expect(server.lists.ann).toEqual(['a']);
    expect(app.useWishes.getState().account ?? []).toEqual([]);
    expect(screen.getByRole('link', { name: 'Wishlist' })).toBeTruthy();
  });

  it('puts back into the browser what Undo finds no room for', async () => {
    const server = serve({ user: 'ann', families: { a: 'fa', c: 'fc', d: 'fd' }, lists: { ann: ['c', 'd'] }, room: 2 });
    keep('a');
    open('/wishlist');
    await waitFor(() => expect(rows()).toHaveLength(3));
    const remove = (family: string) => press(main().getByRole('button', { name: `Remove Name ${family} from wishlist` }));
    const undo = async () => press((await screen.findAllByRole('button', { name: 'Undo' })).at(-1)!);

    await remove('fa');
    await waitFor(() => expect(rows()).toHaveLength(2));
    await undo();
    await waitFor(() => expect(rows()).toHaveLength(3));
    expect(copy().kept).toEqual({ ann: ['a'] });

    // The hand-over gives the freed place to the one that waited.
    await remove('fc');
    await waitFor(() => expect(server.lists.ann).toEqual(['a', 'd']));
    await undo();
    await waitFor(() => expect(copy().kept).toEqual({ ann: ['c'] }));
    await waitFor(() => expect(rows()).toHaveLength(3));
    expect(screen.getByText('Saved here and not added to your account: 1. They stay in this browser.')).toBeTruthy();
  });

  it.each([403, 404])('keeps the hearts of an account whose list answers %i for that account', async (status) => {
    const server = serve({ user: 'ann', families: { a: 'fa', b: 'fb' }, lists: { bob: [] }, readFails: status });
    keep('b');
    open('/product/a');
    await modeIs('browser');
    await press(await heart());
    await waitFor(() => expect(copy()).toMatchObject({ ids: [], kept: { ann: ['a', 'b'] } }));

    await signOut();
    await modeIs('browser');
    await waitFor(async () => expect(pressed(await heart())).toBe('false'));
    expect(screen.getByRole('link', { name: 'Wishlist' })).toBeTruthy();

    server.readFails = undefined;
    await signIn('bob');
    await modeIs('account');
    expect(pressed(await heart())).toBe('false');
    expect(server.lists.bob).toEqual([]);

    await signOut();
    await signIn('ann');
    await waitFor(() => expect(server.lists.ann).toEqual(['a', 'b']));
    await waitFor(() => expect(copy().kept).toEqual({}));
  });

  it.each([undefined, 503])('has the copy marked already when the user leaves while the list is read (then answered %s)', async (status) => {
    const read = gate();
    const server = serve({ user: 'ann', families: { a: 'fa', b: 'fb' }, heldRead: read.held, readFails: status });
    keep('a');
    open('/cart');
    await waitFor(() => expect(sent(server, '/wishes/mine')).toHaveLength(1));
    expect(copy()).toMatchObject({ ids: [], kept: { ann: ['a'] } });
    await signOut();
    // A visitor hearts in another tab.
    localStorage.setItem(KEY, JSON.stringify({ version: 1, ...copy(), ids: ['b'] }));
    await act(async () => read.release());
    await modeIs('browser');
    expect(copy()).toMatchObject({ ids: ['b'], kept: { ann: ['a'] } });
    expect(sent(server, '/wishes/mine/import')).toEqual([]);
  });

  it("leaves a visitor's heart of another tab out of the hand-over that is under way", async () => {
    const read = gate();
    const server = serve({ user: 'ann', families: { a: 'fa', b: 'fb' }, heldRead: read.held });
    keep('a');
    open('/cart');
    await waitFor(() => expect(sent(server, '/wishes/mine')).toHaveLength(1));
    localStorage.setItem(KEY, JSON.stringify({ version: 1, ...copy(), ids: ['b'] }));
    await act(async () => read.release());
    await waitFor(() => expect(copy().kept).toEqual({}));
    expect(server.lists.ann).toEqual(['a']);
    expect(stored()).toEqual(['b']);
  });

  it('hands over again, to the same account only, what was marked when the page closed', async () => {
    serve({ user: 'ann', heldRead: new Promise(() => undefined) });
    keep('a');
    open('/cart');
    await waitFor(() => expect(copy().kept).toEqual({ ann: ['a'] }));
    cleanup();
    app.session.close();

    await reload();
    const server = serve({ user: 'ann' });
    open('/cart');
    await waitFor(() => expect(server.lists.ann).toEqual(['a']));
    await waitFor(() => expect(copy().kept).toEqual({}));
  });
});

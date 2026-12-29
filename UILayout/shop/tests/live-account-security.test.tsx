import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { createMemoryRouter, RouterProvider } from 'react-router';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { describeAgent } from '../src/live/account/agent';
import { browserLock, LEASE_MS } from '../src/live/account/lock';
import type { Session } from '../src/live/account/session';
import { useSettings } from '../src/state/settings';
import { json, refuse, refuseAt } from './live-fixtures';

const FIREFOX = 'Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:140.0) Gecko/20100101 Firefox/140.0';
const SAFARI = 'Mozilla/5.0 (iPhone; CPU iPhone OS 19_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/19.0 Mobile/15E148 Safari/604.1';

const b64 = (value: object) => btoa(JSON.stringify(value)).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');

/**
 * accounts as the pages see it: sessions with ids, one cookie for every tab, access tokens that
 * name their session and die with it.
 */
function accounts({ provider = 'password' } = {}) {
  let minted = 0;
  const server = {
    cookie: '',
    password: 'Old-password-1',
    deleted: false,
    sessions: new Map<string, { user: string; agent: string }>(),
    calls: [] as { url: string; body: unknown }[],
    /** A status a url answers instead, or 0 for no answer at all. */
    fail: {} as Record<string, number | undefined>,
    /** Urls carried out with their answer lost on the way back. */
    lose: new Set<string>(),
    /** The connection is gone: nothing answers, `config.json` included. */
    down: false,
    hold: {} as Record<string, Promise<void> | undefined>,
    ticket: 'ticket-1',
    count: (url: string) => server.calls.filter((c) => c.url === url).length,
    open(user: string, agent = FIREFOX) {
      const id = `sid-${(minted += 1)}`;
      server.sessions.set(id, { user, agent });
      return id;
    },
  };
  const signedIn = (sid: string) => {
    const { user } = server.sessions.get(sid)!;
    server.cookie = sid;
    return json({ user_id: user, token: `h.${b64({ sid, sub: user })}.s`, access_expires_in_secs: 900 });
  };
  const bearer = (init: RequestInit) => {
    const token = (init.headers as Record<string, string>).Authorization?.split('.')[1];
    const sid = token && (JSON.parse(atob(token.replace(/-/g, '+').replace(/_/g, '/'))) as { sid: string }).sid;
    return sid && server.sessions.has(sid) ? server.sessions.get(sid)!.user : undefined;
  };
  const end = (user: string) => {
    for (const [id, entry] of server.sessions) if (entry.user === user) server.sessions.delete(id);
  };
  function carry(url: string, init: RequestInit, sent: string): Response {
    const body = (init.body ? JSON.parse(init.body as string) : {}) as Record<string, string>;
    if (url === '/accounts/session/refresh') return server.sessions.has(sent) ? signedIn(sent) : json({}, 401);
    if (url === '/accounts/session/logout') {
      server.sessions.delete(sent);
      server.cookie = '';
      return new Response(null, { status: 204 });
    }
    if (url === '/accounts/session/login') return signedIn(server.open(body.email!.split('@')[0]!));
    const user = bearer(init);
    if (!user) return refuse(401);
    if (url === '/accounts/session/password') {
      if (body.current_password !== server.password) return json({ err: 'the current password is wrong' }, 403);
      server.password = body.new_password!;
      end(user);
      return signedIn(server.open(user));
    }
    if (url === '/accounts/me') return json({ identities: [{ provider, subject: `${user}@example.com` }] });
    if (url === '/accounts/sessions') {
      const at = '2026-12-20T10:00:00Z';
      return json([...server.sessions].filter(([, s]) => s.user === user).map(([id, s]) => ({ id, client_name: 'Shop', user_agent: s.agent, ip: '10.0.0.7', created_at: at, last_used_at: at })));
    }
    if (url === '/accounts/sessions/revoke') return json({ revoked: server.sessions.delete(body.family_id!) });
    if (url === '/accounts/delete/begin') return json({ ticket: server.ticket, expires_at: '2026-12-22T10:10:00Z' });
    if (url === '/accounts/delete') {
      if (body.ticket !== server.ticket) return refuse(404);
      server.deleted = true;
      end(user);
      return json({});
    }
    if (url === '/accounts/customer-profile') return json({ contact_email: `${user}@example.com`, contact_email_read_only: true, first_name: user, last_name: '', phone: '', language: '' });
    return refuse(404);
  }
  vi.stubGlobal('fetch', async (url: string, init: RequestInit = {}) => {
    if (server.down) throw new TypeError('offline');
    if (url === 'config.json') return json({ api_key: 'browser-key' });
    server.calls.push({ url, body: init.body ? JSON.parse(init.body as string) : undefined });
    const sent = server.cookie;
    await server.hold[url];
    const fail = server.fail[url];
    if (fail === 0) throw new TypeError('timed out');
    if (fail !== undefined) return refuseAt(url, fail);
    const answer = carry(url, init, sent);
    if (server.lose.has(url)) {
      // Its cookie is lost with it.
      server.cookie = sent;
      throw new TypeError('timed out');
    }
    return answer;
  });
  return server;
}

const PASSWORD = '/accounts/session/password';
const DOUBT = 'kovan-delete-unanswered';
const tabs: Session[] = [];
async function tab() {
  vi.resetModules();
  const { createSession, session } = await import('../src/live/account/session');
  const made = createSession();
  session.close();
  tabs.push(made);
  return made;
}
async function open(path: string) {
  vi.resetModules();
  const { routes } = await import('../src/live/routes');
  const { session } = await import('../src/live/account/session');
  const { useSettings: settings } = await import('../src/state/settings');
  settings.setState({ lang: 'en' });
  tabs.push(session);
  const router = createMemoryRouter(routes, { initialEntries: [path] });
  render(<RouterProvider router={router} />);
  return router;
}
const heading = (name: string) => screen.findByRole('heading', { level: 1, name });
const fill = (label: string, value: string) => fireEvent.change(screen.getByLabelText(label, { selector: 'input' }), { target: { value } });
const field = (label: string) => screen.getByLabelText(label, { selector: 'input' }) as HTMLInputElement;
const press = (name: string | RegExp) => act(async () => void fireEvent.click(screen.getByRole('button', { name })));
const state = (s: Session) => s.state.getState();

beforeEach(() => {
  localStorage.clear();
  sessionStorage.clear();
});
afterEach(async () => {
  cleanup();
  vi.useRealTimers();
  for (const t of tabs.splice(0)) t.close();
  await new Promise((done) => setTimeout(done, 100));
  vi.unstubAllGlobals();
  useSettings.setState({ lang: 'en' });
});

describe('the sessions page', () => {
  it('marks this session by its sid and revokes another after a confirmation', async () => {
    const server = accounts();
    const other = server.open('ann', SAFARI);
    server.cookie = server.open('ann');
    await open('/account/sessions');
    const list = await screen.findByRole('list', { name: 'Your sessions' });
    const mine = within(list).getByRole('heading', { name: 'Firefox on Windows' }).closest('li')!;
    expect(mine.textContent).toContain('This session');
    expect(mine.textContent).toContain('Address 10.0.0.7');
    expect(within(list).getByRole('heading', { name: 'Safari on iOS' }).closest('li')!.textContent).not.toContain('This session');
    await press('Sign out of Safari on iOS');
    expect(server.count('/accounts/sessions/revoke')).toBe(0);
    const dialog = screen.getByRole('dialog', { name: 'End this session?' });
    await act(async () => void fireEvent.click(within(dialog).getByRole('button', { name: 'Sign out' })));
    await waitFor(() => expect(screen.queryByText('Safari on iOS')).toBeNull());
    expect(server.calls.find((c) => c.url === '/accounts/sessions/revoke')!.body).toEqual({ family_id: other });
    expect(screen.getByText('Firefox on Windows')).toBeTruthy();
  });

  it('drops a revoked session from the list even when the list cannot be read again', async () => {
    const server = accounts();
    server.open('ann', SAFARI);
    server.cookie = server.open('ann');
    await open('/account/sessions');
    await screen.findByRole('list', { name: 'Your sessions' });
    server.fail['/accounts/sessions'] = 503;
    await press('Sign out of Safari on iOS');
    await act(async () => void fireEvent.click(within(screen.getByRole('dialog')).getByRole('button', { name: 'Sign out' })));
    await waitFor(() => expect(screen.queryByText('Safari on iOS')).toBeNull());
    expect(screen.getByText('Firefox on Windows')).toBeTruthy();
  });

  it('signs out here and in the other tabs when this session is ended', async () => {
    const server = accounts();
    server.cookie = server.open('ann');
    const elsewhere = await tab();
    elsewhere.start();
    await waitFor(() => expect(state(elsewhere).status).toBe('signedIn'));
    await open('/account/sessions');
    await screen.findByRole('list', { name: 'Your sessions' });
    await press('Sign out of Firefox on Windows');
    const dialog = screen.getByRole('dialog');
    expect(dialog.textContent).not.toContain('guest');
    await act(async () => void fireEvent.click(within(dialog).getByRole('button', { name: 'Sign out' })));
    await heading('Sign in');
    expect(server.sessions.size).toBe(0);
    await waitFor(() => expect(state(elsewhere).status).toBe('signedOut'));
  });

  it('warns a guest that signing out loses the account', async () => {
    const server = accounts({ provider: 'guest' });
    server.cookie = server.open('ann');
    await open('/account/sessions');
    await screen.findByRole('list', { name: 'Your sessions' });
    await press('Sign out of Firefox on Windows');
    await waitFor(() => expect(screen.getByRole('dialog').textContent).toContain('You are a guest'));
  });

  it('claims nothing while it is still being asked who this is, and ends nothing before', async () => {
    const server = accounts({ provider: 'guest' });
    server.cookie = server.open('ann');
    let answer!: () => void;
    server.hold['/accounts/me'] = new Promise((done) => (answer = done));
    await open('/account/sessions');
    await screen.findByRole('list', { name: 'Your sessions' });
    await press('Sign out of Firefox on Windows');
    const dialog = within(screen.getByRole('dialog'));
    const end = dialog.getByRole<HTMLButtonElement>('button', { name: 'Sign out' });
    expect(dialog.queryByText(/We could not check/)).toBeNull();
    expect(dialog.getByText(/Checking your session/)).toBeTruthy();
    expect(end.disabled).toBe(true);
    await act(async () => answer());
    await waitFor(() => expect(dialog.getByText(/You are a guest/)).toBeTruthy());
    expect(end.disabled).toBe(false);
  });

  it('reads browsers and systems out of the header', () => {
    expect(describeAgent('Mozilla/5.0 (Linux; Android 16) AppleWebKit/537.36 Chrome/141.0 Mobile Safari/537.36')).toEqual({ browser: 'Chrome', system: 'Android' });
    expect(describeAgent('Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 Chrome/141.0 Safari/537.36 Edg/141.0')).toEqual({ browser: 'Edge', system: 'macOS' });
    expect(describeAgent('lore-cli/0.14')).toEqual({ browser: 'lore-cli', system: undefined });
  });
});

async function changePassword(current: string) {
  fill('Current password', current);
  fill('New password', 'New-password-2');
  await press('Change password');
}

describe('the password change', () => {
  async function page() {
    const server = accounts();
    server.cookie = server.open('ann');
    await open('/account/password');
    await screen.findByLabelText('New password', { selector: 'input' });
    return server;
  }

  it('hints the rule, marks a wrong current password and then changes it, on a new session other tabs pick up', async () => {
    const server = await page();
    const elsewhere = await tab();
    elsewhere.start();
    await waitFor(() => expect(state(elsewhere).status).toBe('signedIn'));
    const before = state(elsewhere).sid;
    expect(field('Current password').autocomplete).toBe('current-password');
    expect(field('New password').autocomplete).toBe('new-password');
    await changePassword('nope');
    await waitFor(() => expect(document.activeElement).toBe(field('Current password')));
    expect(screen.getByRole('list', { name: 'Password rules' }).textContent).toContain('At least 10 characters');
    expect(server.password).toBe('Old-password-1');
    await changePassword('Old-password-1');
    await screen.findByText('Your password is changed. Your other sessions have ended.');
    expect(server.password).toBe('New-password-2');
    expect(field('New password').value).toBe('');
    await waitFor(() => expect(state(elsewhere).sid).not.toBe(before));
    expect(state(elsewhere).status).toBe('signedIn');
  });

  it.each([
    [409, 'signs in without a password'],
    [429, 'Too many attempts'],
    [503, 'did not answer'],
  ])('keeps the session and says what happened on %i', async (status, words) => {
    const server = await page();
    server.fail[PASSWORD] = status;
    await changePassword('Old-password-1');
    expect((await screen.findByRole('alert')).textContent).toContain(words);
    expect(server.count(PASSWORD)).toBe(1);
    expect(screen.getByRole('link', { name: 'My account' })).toBeTruthy();
  });

  it.each([0, 502])('sends it once when the answer is lost (%i), signs out and says to use the new password', async (answer) => {
    const server = await page();
    if (answer === 0) server.lose.add(PASSWORD);
    else server.fail[PASSWORD] = answer;
    await changePassword('Old-password-1');
    await heading('Sign in');
    expect(screen.getByRole('alert').textContent).toContain('Sign in with the new password');
    expect(server.count(PASSWORD)).toBe(1);
  });

  it('sends nothing when the session cannot be refreshed first', async () => {
    const server = await page();
    server.fail['/accounts/session/refresh'] = 503;
    await changePassword('Old-password-1');
    expect((await screen.findByRole('alert')).textContent).toContain('did not answer');
    expect(server.count(PASSWORD)).toBe(0);
  });

  it('waits for a refresh of another tab, so the old cookie cannot clear the new one', async () => {
    const server = accounts();
    server.cookie = server.open('ann');
    const one = await tab();
    const two = await tab();
    await two.signIn('login', { email: 'ann@example.com', password: 'x' });
    await waitFor(() => expect(state(one).status).toBe('signedIn'));
    let release = () => {};
    server.hold['/accounts/session/refresh'] = new Promise<void>((done) => (release = done));
    const late = one.retry();
    await new Promise((done) => setTimeout(done, 100));
    const changed = two.changePassword('Old-password-1', 'New-password-2');
    await new Promise((done) => setTimeout(done, 100));
    expect(server.count(PASSWORD)).toBe(0);
    server.hold['/accounts/session/refresh'] = undefined;
    release();
    await late;
    expect(await changed).toBe(200);
    expect(server.sessions.has(server.cookie)).toBe(true);
  });

  it('does not change the password of a user another tab signed in', async () => {
    const server = accounts();
    server.cookie = server.open('ann');
    const one = await tab();
    one.start();
    await waitFor(() => expect(state(one).status).toBe('signedIn'));
    server.cookie = server.open('bob');
    expect(await one.changePassword('Old-password-1', 'New-password-2')).toBe(401);
    expect(server.count(PASSWORD)).toBe(0);
    expect(state(one).userId).toBe('bob');
  });

  it.each([
    ['guest', 'You are a guest'],
    ['google', 'signs in without a password'],
  ])('offers no form to an account of provider %s', async (provider, words) => {
    const server = accounts({ provider });
    server.cookie = server.open('ann');
    await open('/account/password');
    await screen.findByText(new RegExp(words));
    expect(screen.queryByRole('button', { name: 'Change password' })).toBeNull();
  });
});

describe('deleting the account', () => {
  async function page() {
    const server = accounts();
    server.cookie = server.open('ann');
    const router = await open('/account/delete');
    await heading('Delete account');
    return { server, router };
  }
  async function confirm() {
    await press('Delete my account');
    fireEvent.click(screen.getByLabelText('I understand that this cannot be undone.'));
    await press('Delete permanently');
  }

  it('takes two steps and an explicit tick, then says farewell and signs out every tab', async () => {
    const { server, router } = await page();
    const elsewhere = await tab();
    elsewhere.start();
    await waitFor(() => expect(state(elsewhere).status).toBe('signedIn'));
    expect(screen.getByText(/without their delivery address/)).toBeTruthy();
    await press('Delete my account');
    await press('Delete permanently');
    expect(screen.getByRole('alert').textContent).toContain('Tick the box');
    expect(server.count('/accounts/delete')).toBe(0);
    fireEvent.click(screen.getByLabelText('I understand that this cannot be undone.'));
    await press('Delete permanently');
    await heading('Your account is deleted');
    expect(router.state.location.pathname).toBe('/goodbye');
    expect(server.deleted).toBe(true);
    expect(screen.getByRole('link', { name: 'Sign in' })).toBeTruthy();
    await waitFor(() => expect(state(elsewhere).status).toBe('signedOut'));
    await act(async () => void router.navigate('/account'));
    await heading('Sign in');
  });

  it('starts again when the ticket expired', async () => {
    const { server } = await page();
    await press('Delete my account');
    server.ticket = 'ticket-2';
    fireEvent.click(screen.getByLabelText('I understand that this cannot be undone.'));
    await press('Delete permanently');
    expect((await screen.findByRole('alert')).textContent).toContain('The confirmation expired');
    expect(screen.queryByRole('button', { name: 'Delete permanently' })).toBeNull();
    await confirm();
    await heading('Your account is deleted');
  });

  it('finds out by itself after a lost answer: deleted', async () => {
    const { server } = await page();
    server.lose.add('/accounts/delete');
    await confirm();
    await heading('You are signed out');
    expect(server.count('/accounts/delete')).toBe(1);
  });

  it('finds out by itself after a lost answer: still there', async () => {
    const { server } = await page();
    server.fail['/accounts/delete'] = 0;
    await confirm();
    expect((await screen.findByRole('alert')).textContent).toContain('still signed in');
    expect(server.deleted).toBe(false);
  });

  const REFRESH = '/accounts/session/refresh';
  /** The deletion happens, and both its answer and the refreshes after it are lost. */
  async function loseEverything(server: ReturnType<typeof accounts>) {
    await press('Delete my account');
    fireEvent.click(screen.getByLabelText('I understand that this cannot be undone.'));
    let release = () => {};
    server.hold['/accounts/delete'] = new Promise<void>((done) => (release = done));
    server.lose.add('/accounts/delete');
    await press('Delete permanently');
    await waitFor(() => expect(server.count('/accounts/delete')).toBe(1));
    server.fail[REFRESH] = 0;
    await act(async () => release());
  }

  it('says the outcome is unknown when nothing answers, and the next 401 leads to the unsure farewell', async () => {
    const { server } = await page();
    await loseEverything(server);
    const alert = await screen.findByRole('alert');
    expect(alert.textContent).toContain('We do not know whether your account was deleted');
    expect(alert.textContent).not.toContain('not deleted');
    // Still nothing: a retry sends nothing and claims nothing.
    await press('Delete permanently');
    expect((await screen.findByRole('alert')).textContent).toContain('We do not know');
    server.fail[REFRESH] = undefined;
    await press('Delete permanently');
    await heading('You are signed out');
    expect(server.count('/accounts/delete')).toBe(1);
  });

  it('claims nothing while the connection stays down, on either step, and ends on the unsure farewell', async () => {
    const { server } = await page();
    await loseEverything(server);
    await screen.findByRole('alert');
    server.down = true;
    const unknown = async () => {
      await waitFor(() => expect(screen.getByRole('alert').textContent).toContain('We do not know whether your account was deleted'));
      expect(document.body.textContent).not.toContain('Your account was not deleted');
    };
    await press('Delete permanently');
    await unknown();
    await press('Cancel');
    await press('Delete my account');
    await unknown();
    server.down = false;
    server.fail[REFRESH] = undefined;
    await press('Delete my account');
    await heading('You are signed out');
    expect(server.count('/accounts/delete')).toBe(1);
  });

  it('keeps that doubt over a reload, as a flag and nothing else', async () => {
    const { server } = await page();
    await loseEverything(server);
    await screen.findByRole('alert');
    expect(localStorage.getItem(DOUBT)).toBe('1');
    cleanup();
    server.fail[REFRESH] = undefined;
    await open('/account/delete');
    await heading('You are signed out');
    expect(localStorage.getItem(DOUBT)).toBeNull();
  });

  it('claims nothing in a second tab either, which was not the one that tried', async () => {
    const { server } = await page();
    const second = await tab();
    second.start();
    await waitFor(() => expect(state(second).status).toBe('signedIn'));
    await loseEverything(server);
    await screen.findByRole('alert');
    server.down = true;
    // jsdom gives both tabs one sessionStorage; a browser does not.
    sessionStorage.clear();
    expect(await second.deleteAccount(503)).toBe('unknown');
    expect(await second.deleteAccount({ key: 'browser-key', ticket: 'ticket-1' })).toBe('unknown');
  });

  it('drops the doubt once a refresh shows the account is there', async () => {
    const { server } = await page();
    server.fail['/accounts/delete'] = 0;
    await confirm();
    await screen.findByRole('alert');
    expect(localStorage.getItem(DOUBT)).toBeNull();
  });

  it('moves the focus to the confirmation and holds Cancel while the deletion runs', async () => {
    const { server } = await page();
    await press('Delete my account');
    const tick = screen.getByLabelText('I understand that this cannot be undone.');
    expect(document.activeElement).toBe(tick);
    fireEvent.click(tick);
    let release = () => {};
    server.hold['/accounts/delete'] = new Promise<void>((done) => (release = done));
    await press('Delete permanently');
    expect((screen.getByRole('button', { name: 'Cancel' }) as HTMLButtonElement).disabled).toBe(true);
    await act(async () => release());
    await heading('Your account is deleted');
  });

  it('shows no farewell to someone who only types its address', async () => {
    accounts();
    const router = await open('/goodbye');
    await waitFor(() => expect(router.state.location.pathname).toBe('/'));
  });
});

describe('an account page left open', () => {
  it('shows the new user’s data, not the old one’s, when another tab signs in as someone else', async () => {
    const server = accounts();
    server.cookie = server.open('ann');
    await open('/account/profile');
    await screen.findByDisplayValue('ann');
    fill('Last name', 'typed by ann');
    const elsewhere = await tab();
    await elsewhere.signIn('login', { email: 'bob@example.com', password: 'x' });
    await screen.findByDisplayValue('bob');
    expect(screen.queryByDisplayValue('ann')).toBeNull();
    expect(screen.queryByDisplayValue('typed by ann')).toBeNull();
  });
});

describe('the lease of a browser without Web Locks', () => {
  const held = () => JSON.parse(localStorage.getItem('kovan-session-lock') ?? 'null') as { owner: string; until: number } | null;

  async function hold() {
    vi.useFakeTimers();
    let finish = () => {};
    const run = browserLock(() => new Promise<void>((done) => (finish = done)));
    await vi.advanceTimersByTimeAsync(100);
    return { run, finish: () => finish() };
  }

  it('is renewed for as long as the task runs, so no other tab gets in', async () => {
    const first = await hold();
    await vi.advanceTimersByTimeAsync(LEASE_MS * 3);
    expect(held()!.until).toBeGreaterThan(Date.now());
    let second = false;
    const other = browserLock(async () => void (second = true));
    await vi.advanceTimersByTimeAsync(200);
    expect(second).toBe(false);
    first.finish();
    await vi.advanceTimersByTimeAsync(200);
    await Promise.all([first.run, other]);
    expect(second).toBe(true);
    expect(held()).toBeNull();
  });

  it('once lost, is neither taken back nor removed', async () => {
    const first = await hold();
    localStorage.setItem('kovan-session-lock', JSON.stringify({ owner: 'other', until: Date.now() + LEASE_MS }));
    const theirs = held();
    await vi.advanceTimersByTimeAsync(LEASE_MS / 2);
    expect(held()).toEqual(theirs);
    first.finish();
    await first.run;
    expect(held()).toEqual(theirs);
  });
});

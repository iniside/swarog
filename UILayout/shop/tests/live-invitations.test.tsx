import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { createMemoryRouter, RouterProvider } from 'react-router';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { json, refuse } from './live-fixtures';

type Role = 'manager' | 'buyer' | 'accountant';
interface Invitation {
  id: string;
  name: string;
  email: string;
  role: Role;
  order_limit?: { amount: number; currency: string } | null;
  invited_by: string;
  invited_at: string;
  expires_at: string;
}
const invitation = (id: string, invited_by: string, extra: Partial<Invitation> = {}): Invitation => ({ id, name: id[0]!.toUpperCase() + id.slice(1), email: `${id}@example.com`, role: 'buyer', invited_by, invited_at: '2026-12-28T10:00:00Z', expires_at: '2027-01-04T10:00:00Z', ...extra });
const word = (reason: string, status: number) => refuse(status, `${reason}: words: with colons`);

/** `companies` as far as the invitations of acme need it; ann reads. */
class Shop {
  user = 'ann';
  people: Record<string, Role> = { ann: 'manager', max: 'manager', bob: 'buyer' };
  open: Invitation[] = [invitation('dan', 'ann', { order_limit: { amount: 200050, currency: 'EUR' } }), invitation('eve', 'max', { role: 'accountant' })];
  canInvite = true;
  membershipsDown?: number;
  /** Answered by the calls of the invitations instead: by the list, and by the changes. */
  refuseList?: () => Response;
  refuse?: () => Response;
  /** The next change is carried out and its answer is lost. */
  lose = false;
  reads = 0;
  changes: { route: string; body: unknown }[] = [];

  private change(method: string, id: string | undefined, body: Record<string, unknown>): Response {
    if (this.refuse) return this.refuse();
    const role = this.people[this.user];
    if (role === undefined) return refuse(404, 'no such company');
    if (role !== 'manager') return word('not_a_manager', 403);
    if (method === 'POST') {
      const made = invitation(String(body.email).split('@')[0]!, this.user, body);
      this.open = [...this.open.filter((one) => one.email !== made.email), made];
      return json(made, 201);
    }
    if (!this.open.some((one) => one.id === id)) return word('no_invitation', 404);
    this.open = this.open.filter((one) => one.id !== id);
    return new Response(null, { status: 204 });
  }

  fetch = async (url: string, init: RequestInit = {}): Promise<Response> => {
    const method = init.method ?? 'GET';
    if (url === 'config.json') return json({ api_key: 'browser-key' });
    if (url.startsWith('/accounts/session/')) return this.user ? json({ user_id: this.user, token: this.user }) : json({}, 401);
    if (url === '/companies/mine') return json({ items: [] });
    if (url === '/companies/memberships') {
      if (this.membershipsDown) return refuse(this.membershipsDown);
      const role = this.people[this.user];
      return json({ items: role ? [{ company: { id: 'acme', name: 'Acme', tax_number: '', address: {} }, role }] : [] });
    }
    if (url === '/companies/acme/people') return json({ items: Object.entries(this.people).map(([user_id, role]) => ({ user_id, name: `Name of ${user_id}`, role, since: '2026-12-01T10:00:00Z' })) });
    if (url === '/store/delivery-methods') return json([{ key: 'courier', names: {}, price: 1500, currency: 'EUR', estimated_days: 2 }]);
    const [, id] = /^\/companies\/acme\/invitations(?:\/([^/]+))?$/.exec(url) ?? [];
    if (!url.startsWith('/companies/acme/invitations')) return refuse(404);
    if (method === 'GET') {
      this.reads += 1;
      return this.refuseList?.() ?? json({ items: this.open, can_invite: this.canInvite });
    }
    const body = init.body ? (JSON.parse(init.body as string) as Record<string, unknown>) : {};
    this.changes.push({ route: `${method} ${url}`, body });
    const answer = this.change(method, id, body);
    if (this.lose) {
      this.lose = false;
      throw new TypeError('network');
    }
    return answer;
  };
}

let shop: Shop;
let session: { close: () => void } | undefined;
async function open(lang: 'en' | 'pl' = 'en') {
  vi.resetModules();
  const { routes } = await import('../src/live/routes');
  ({ session } = await import('../src/live/account/session'));
  const { useSettings } = await import('../src/state/settings');
  useSettings.setState({ lang });
  const router = createMemoryRouter(routes, { initialEntries: ['/account/company'] });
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

const press = async (name: string) => {
  // Found first: inside `act` nothing is drawn while it waits.
  const button = await screen.findByRole('button', { name });
  await act(async () => void fireEvent.click(button));
};
const inDialog = (name: string) => act(async () => void fireEvent.click(within(screen.getByRole('dialog')).getByRole('button', { name })));
const type = (label: string | RegExp, value: string) => fireEvent.change(screen.getByLabelText(label), { target: { value } });
const section = () => screen.queryByRole('region', { name: 'Open invitations' });
const row = async (email: string) => (await screen.findByText(email, { selector: 'td span' })).closest('tr')!.textContent;
const closed = () => waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
const settle = () => act(() => new Promise((done) => setTimeout(done, 30)));
async function fill(name: string, email: string) {
  await press('Invite a person');
  type('Name in the company', name);
  type('Email', email);
}

it('a manager sees the open invitations with their role, limit, sender and expiry', async () => {
  await open();
  const dan = await row('dan@example.com');
  for (const text of ['Dan', 'Buyer', '€2,000.50 net, with delivery', '4 Jan 2027']) expect(dan).toContain(text);
  await waitFor(async () => expect(await row('eve@example.com')).toContain('Name of max'));
  expect(await row('eve@example.com')).toContain('Accountant');
});

it.each(['buyer', 'accountant'] as const)('a %s sees none and none is asked for', async (role) => {
  shop.people.ann = role;
  await open();
  await screen.findByText(role === 'buyer' ? 'Your limit for one order' : 'Name of bob');
  await settle();
  expect(section()).toBeNull();
  expect(shop.reads).toBe(0);
});

it.each([
  ['demoted', () => void (shop.people.max = 'buyer'), 'Name of max'],
  ['removed', () => void delete shop.people.max, 'a former person'],
])('an invitation whose sender was %s is marked as not working', async (_how, change, sender) => {
  change();
  await open();
  await waitFor(async () => expect(await row('eve@example.com')).toContain('Whoever sent it is no longer a manager.'));
  expect(await row('eve@example.com')).toContain(sender);
  expect(await row('dan@example.com')).not.toContain('Does not work');
});

it('invites with the language of the page and no limit, and says nothing of an account', async () => {
  await open();
  await fill(' Fay\u{200b} Lee ', ' fay@example.com ');
  expect(screen.getByLabelText<HTMLSelectElement>('Language of the mail').value).toBe('en');
  await inDialog('Invite a person');
  const said = await screen.findByText('The invitation for fay@example.com is made.');
  expect(document.activeElement!.contains(said)).toBe(true);
  await row('fay@example.com');
  expect(shop.changes).toEqual([{ route: 'POST /companies/acme/invitations', body: { name: 'Fay Lee', email: 'fay@example.com', role: 'buyer', language: 'en' } }]);
  expect(document.body.textContent).not.toMatch(/(has|have) an account|no account/);
});

it('invites in Polish with a limit, and in another language when asked', async () => {
  await open('pl');
  await press('Zaproś osobę');
  type('Nazwa w firmie', 'Fay');
  type('E-mail', 'fay@example.com');
  fireEvent.click(await screen.findByLabelText('Bez limitu'));
  type('Najwięcej na jedno zamówienie, netto, z dostawą, w EUR', '2.000');
  await inDialog('Zaproś osobę');
  expect(shop.changes).toEqual([]);
  type('Najwięcej na jedno zamówienie, netto, z dostawą, w EUR', '2 000,50');
  await inDialog('Zaproś osobę');
  await screen.findByText('Zaproszenie dla fay@example.com jest gotowe.');
  await press('Zaproś osobę');
  type('Nazwa w firmie', 'Gil');
  type('E-mail', 'gil@example.com');
  type('Rola w firmie', 'manager');
  expect(screen.queryByLabelText('Bez limitu')).toBeNull();
  type('Język e-maila', 'en');
  await inDialog('Zaproś osobę');
  await screen.findByText('Zaproszenie dla gil@example.com jest gotowe.');
  expect(shop.changes.map(({ body }) => body)).toEqual([
    { name: 'Fay', email: 'fay@example.com', role: 'buyer', order_limit: { amount: 200050, currency: 'EUR' }, language: 'pl' },
    { name: 'Gil', email: 'gil@example.com', role: 'manager', language: 'en' },
  ]);
});

it('asks for a name and one address before anything is sent, and takes the focus to one the shop refused', async () => {
  await open();
  await fill(' ', 'fay@example.com, gil@example.com');
  await inDialog('Invite a person');
  screen.getByText('Write a name.');
  screen.getByText('Write one email address, for example ann@example.com.');
  expect(shop.changes).toEqual([]);
  type('Name in the company', 'Fay');
  type('Email', 'fay@example.com');
  shop.refuse = () => refuse(400, 'email must be one email address');
  await inDialog('Invite a person');
  await screen.findByText('The shop did not take this address. Check it.');
  expect(document.activeElement).toBe(screen.getByLabelText('Email'));
});

it.each([
  ['company_full', 409, /as many people and open invitations as it may have/],
  ['too_many_invitations', 409, /as many invitations today as it may/],
  ['invitation_mails_spent', 409, /no more invitations in this hour/],
  ['other', 429, 'Too many attempts. Wait a moment and try again.'],
  ['other', 503, 'The shop did not answer. Try again.'],
  ['other', 409, 'The shop did not take this change. Check it and try again.'],
])('refused with %s (%i) says why, keeps what was typed and may be sent again', async (reason, status, words) => {
  await open();
  await fill('Fay', 'fay@example.com');
  shop.refuse = () => word(reason, status);
  await inDialog('Invite a person');
  const said = await screen.findByText(words);
  screen.getByText('Nobody was invited');
  expect(document.activeElement!.contains(said)).toBe(true);
  shop.refuse = undefined;
  await inDialog('Invite a person');
  await screen.findByText('The invitation for fay@example.com is made.');
});

it('without an answer does not claim either, and reads the list again', async () => {
  await open();
  await fill('Fay', 'fay@example.com');
  shop.lose = true;
  await inDialog('Invite a person');
  await screen.findByText('We do not know whether the invitation was made');
  await row('fay@example.com');
  screen.getByRole('dialog');
});

it('a shop that sends no invitations says so plainly and still lets an old one be withdrawn', async () => {
  shop.canInvite = false;
  await open();
  await screen.findByText('This shop sends no invitations now');
  expect(screen.queryByRole('button', { name: 'Invite a person' })).toBeNull();
  screen.getByRole('button', { name: 'Withdraw the invitation: dan@example.com' });
});

it('invitations switched off meanwhile end the dialog', async () => {
  await open();
  await fill('Fay', 'fay@example.com');
  shop.canInvite = false;
  shop.refuse = () => word('invitations_off', 409);
  await inDialog('Invite a person');
  await closed();
  await waitFor(() => expect(screen.queryByRole('button', { name: 'Invite a person' })).toBeNull());
  expect(screen.getAllByText('This shop sends no invitations now').length).toBeGreaterThan(0);
});

it('withdraws only after it asked', async () => {
  await open();
  await press('Withdraw the invitation: dan@example.com');
  await inDialog('Cancel');
  await closed();
  expect(shop.changes).toEqual([]);
  await press('Withdraw the invitation: dan@example.com');
  await inDialog('Withdraw');
  await screen.findByText('The invitation for dan@example.com is withdrawn.');
  await waitFor(() => expect(screen.queryByRole('button', { name: /: dan@/ })).toBeNull());
  expect(shop.changes).toEqual([{ route: 'DELETE /companies/acme/invitations/dan', body: {} }]);
});

it('one accepted meanwhile is said to be over, and its person is in the list', async () => {
  await open();
  await press('Withdraw the invitation: dan@example.com');
  shop.open.shift();
  shop.people.dan = 'buyer';
  await inDialog('Withdraw');
  await screen.findByText(/^The invitation for dan@example.com is not open any more/);
  await screen.findByText('Name of dan');
  await closed();
});

it.each([undefined, 503])('a manager demoted meanwhile invites nobody and loses the list, also when their role answers %s', async (status) => {
  await open();
  await fill('Fay', 'fay@example.com');
  shop.people.ann = 'accountant';
  shop.membershipsDown = status;
  await inDialog('Invite a person');
  await screen.findByText('You are not a manager of this company any more.');
  await closed();
  expect(section()).toBeNull();
  expect(screen.queryByRole('button', { name: /^(Change|Remove)/ })).toBeNull();
});

it.each([404, 403])('an older service or key that answers %i has no invitations, no error, and is asked once', async (status) => {
  shop.refuseList = () => refuse(status);
  await open();
  await screen.findByText('Name of bob');
  await waitFor(() => expect(section()).toBeNull());
  await settle();
  expect(shop.reads).toBe(1);
  expect(screen.queryByRole('alert')).toBeNull();
});

it('nothing of them is left after signing out', async () => {
  const router = await open();
  await row('dan@example.com');
  shop.user = '';
  const other = new BroadcastChannel('kovan-session');
  await act(async () => other.postMessage('out'));
  await waitFor(() => expect(router.state.location.pathname).toBe('/signin'));
  other.close();
  expect(document.body.textContent).not.toMatch(/dan@|eve@/);
  expect(JSON.stringify([{ ...localStorage }, { ...sessionStorage }])).not.toMatch(/dan|eve|acme/i);
});

it('a list that did not load says so and is read again', async () => {
  shop.refuseList = () => refuse(503);
  await open();
  await screen.findByText('The invitations did not load');
  shop.refuseList = undefined;
  await press('Try again');
  await row('dan@example.com');
});

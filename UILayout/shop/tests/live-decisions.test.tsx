import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { createMemoryRouter, RouterProvider } from 'react-router';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { approval, json, refuse, SOON } from './live-fixtures';

type Role = 'manager' | 'buyer' | 'accountant';
type Body = { state?: string; cursor?: string; limit?: number; seen_revision?: number; verdict?: string; comment?: string };
const word = (reason: string, status: number) => refuse(status, `${reason}: words: with colons`);

/** `store` and `companies` as far as those who oversee a company need them; mia is its manager and reads. */
class Shop {
  user = 'mia';
  people: Record<string, Role> = { mia: 'manager', max: 'manager', acc: 'accountant', bob: 'buyer' };
  requests = [approval('r3', { user_id: 'bob', note: 'For the new kitchen' }), approval('r2', { user_id: 'gone', state: 'rejected', expires_at: undefined, decision: { verdict: 'rejected', decided_by: 'max', decided_at: SOON, comment: 'Not this year' } })];
  /** Answered by the calls of the requests instead. */
  refuse?: (url: string) => Response | undefined;
  membershipsDown?: number;
  peopleDown = false;
  loseDecision = false;
  /** One request is answered when this settles. */
  held?: Promise<void>;
  calls: { route: string; body: Body }[] = [];
  made = (part: string) => this.calls.filter(({ route }) => route.includes(part)).map(({ body }) => body);

  private decide(id: string, { seen_revision: seen, verdict, comment }: Body) {
    const found = this.requests.find((one) => one.id === id);
    if (this.people[this.user] !== 'manager') return word('company_approvals_not_allowed', 403);
    if (verdict !== 'approved' && !comment) return refuse(400, 'comment is needed for any verdict but an approval');
    if (!found) return refuse(404, 'no such request');
    if (found.user_id === this.user) return word('company_approval_own', 403);
    const was = (found as { decision?: { verdict: string; decided_by: string; comment?: string } }).decision;
    const again = was?.verdict === verdict && was?.decided_by === this.user && was?.comment === comment && found.revision === seen;
    if (!again && (found.state !== 'waiting' || found.revision !== seen)) return refuse(409, `company_approval_changed: the request is ${found.state} at revision ${found.revision}`);
    Object.assign(found, { state: verdict, decision: { verdict, comment, decided_by: this.user, decided_at: SOON } });
    if (this.loseDecision) {
      this.loseDecision = false;
      throw new TypeError('network');
    }
    return json(found);
  }

  fetch = async (url: string, init: RequestInit = {}): Promise<Response> => {
    const body = (init.body ? JSON.parse(init.body as string) : {}) as Body;
    this.calls.push({ route: `${init.method ?? 'GET'} ${url}`, body });
    if (url === 'config.json') return json({ api_key: 'browser-key' });
    if (url === '/accounts/session/login') this.user = 'mia';
    if (url.startsWith('/accounts/session/')) return this.user ? json({ user_id: this.user, token: this.user }) : json({}, 401);
    const role = this.people[this.user];
    const company = { id: 'c1', name: 'Acme' };
    if (url === '/companies/mine') return json({ items: role === undefined || role === 'accountant' ? [] : [company] });
    if (url === '/companies/memberships') return this.membershipsDown ? refuse(this.membershipsDown) : json({ items: role ? [{ company, role }] : [] });
    const oversees = role === 'manager' || role === 'accountant';
    if (url === '/companies/c1/people') {
      if (this.peopleDown) return refuse(503);
      return oversees ? json({ items: Object.entries(this.people).map(([user_id, its]) => ({ user_id, name: `Name of ${user_id}`, role: its, since: SOON })) }) : refuse(403);
    }
    const [, part, id, action] = /^\/store\/companies\/c1\/(approvals|waiting-approvals|my-approvals)(?:\/([^/]+))?(?:\/(\w+))?$/.exec(url) ?? [];
    if (!part) return refuse(404);
    const refused = this.refuse?.(url);
    if (refused) return refused;
    const mine = part === 'my-approvals';
    if (!mine && !oversees) return word('company_approvals_not_allowed', 403);
    const seen = this.requests.filter((one) => !mine || one.user_id === this.user);
    if (part === 'waiting-approvals') return json({ count: seen.filter(({ state }) => state === 'waiting').length });
    if (id === 'list') return json({ items: seen.filter(({ state }) => !body.state || state === body.state), next_cursor: '' });
    if (action === 'decide') return this.decide(id!, body);
    await this.held;
    const found = seen.find((one) => one.id === id);
    return found ? json(found) : refuse(404, 'no such request');
  };
}

const loadApp = async () => ({
  ...(await import('../src/live/routes')),
  ...(await import('../src/live/account/session')),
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
const PAGE = '/account/company/c1/requests/r3';
const main = () => within(screen.getByRole('main'));
const press = async (name: string) => {
  const button = await main().findByRole('button', { name });
  await act(async () => void fireEvent.click(button));
};
/** Opens the question with the button of the page. */
const ask = async (name: string) => {
  await press(name);
  return within(await screen.findByRole('dialog'));
};
const confirm = (name: string) => act(async () => void fireEvent.click(within(screen.getByRole('dialog')).getByRole('button', { name })));
const comment = (value: string) => fireEvent.change(screen.getByLabelText('Comment for the buyer'), { target: { value } });
const closed = () => waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
const DECISIONS = ['Approve', 'Ask for changes', 'Reject'];

describe('a decision', () => {
  it.each([
    ['Approve', 'approved', '', 'The request was approved', 'Approved'],
    ['Ask for changes', 'changes_wanted', ' Fewer, please ', 'The request went back to the buyer', 'Changes wanted'],
    ['Reject', 'rejected', 'Not now', 'The request was rejected', 'Rejected'],
  ])('to %s is asked once more, sent and shown', async (name, verdict, words, told, state) => {
    open(PAGE);
    const dialog = await ask(name);
    dialog.getByText('You cannot undo this decision.');
    if (verdict === 'approved') dialog.getByText(/at most €105\.00 gross, within 7 days\. The buyer pays for the order\. Nothing is reserved/);
    expect(shop.made('/decide')).toEqual([]);
    comment(words);
    await confirm(name);
    const banner = (await main().findByText(told)).closest('[tabindex]');
    expect(document.activeElement).toBe(banner);
    expect(shop.made('/decide')).toEqual([{ seen_revision: 1, verdict, ...(words && { comment: words.trim() }) }]);
    main().getByText(state);
    await main().findByText('Decided by: Name of mia (you)');
    for (const gone of DECISIONS) expect(main().queryByRole('button', { name: gone })).toBeNull();
    await closed();
  });

  it.each(['Ask for changes', 'Reject'])('to %s needs a comment, and none is too long', async (name) => {
    open(PAGE);
    const dialog = await ask(name);
    comment('   ');
    await confirm(name);
    dialog.getByText('Write why, or what to change.');
    expect(document.activeElement).toBe(screen.getByLabelText('Comment for the buyer'));
    comment('ż'.repeat(501));
    await confirm(name);
    dialog.getByText('This comment is too long.');
    expect(shop.made('/decide')).toEqual([]);
  });

  it('after somebody else was faster is not saved, and the request is shown as it stands', async () => {
    open(PAGE);
    await ask('Approve');
    Object.assign(shop.requests[0]!, { state: 'rejected', decision: { verdict: 'rejected', decided_by: 'max', decided_at: SOON, comment: 'Too much' } });
    await confirm('Approve');
    await main().findByText('The request changed meanwhile, so your decision was not saved');
    main().getByText('This is how it stands now.');
    main().getByText('Too much');
    await main().findByText('Decided by: Name of max');
    await closed();
  });

  it('about a request that changed and does not load again does not say how it stands', async () => {
    open(PAGE);
    await ask('Approve');
    shop.refuse = (url) => (url.endsWith('/decide') ? word('company_approval_changed', 409) : refuse(503));
    await confirm('Approve');
    await main().findByText('The request changed meanwhile');
    main().getByText('This request may be out of date');
    expect(main().queryByText(/This is how it stands now|was not saved/)).toBeNull();
  });

  /** The buyer has sent revision 2, which the page has not read yet. */
  const revise = () => (shop.requests[0] = approval('r3', { user_id: 'bob', revision: 2 }, [{ product_id: 'z', quantity: 90 }]));
  /** Makes the next reads wait. */
  const hold = () => {
    let go = () => {};
    shop.held = new Promise<void>((done) => (go = done));
    return () => act(async () => go());
  };

  it.each([
    [
      'cancelled after no answer',
      async () => {
        const dialog = await ask('Reject');
        comment('First');
        shop.refuse = () => word('company_no_answer', 503);
        await confirm('Reject');
        await dialog.findByText('The company could not be checked. Try again in a moment.');
        shop.refuse = undefined;
        const go = hold();
        await confirm('Cancel');
        await closed();
        return go;
      },
    ],
    [
      'tried again from the stale banner',
      async () => {
        await ask('Reject');
        comment('First');
        shop.refuse = (url) => (url.endsWith('/decide') ? word('company_approval_changed', 409) : refuse(503));
        await confirm('Reject');
        await main().findByText('This request may be out of date');
        await closed();
        shop.refuse = undefined;
        const go = hold();
        await press('Try again');
        return go;
      },
    ],
  ])('is never about a revision that a read %s brings under the open question', async (_name, before) => {
    open(PAGE);
    await main().findByRole('button', { name: 'Reject' });
    revise();
    const go = await before();
    const sent = shop.made('/decide').length;
    await ask('Reject');
    comment('Too many');
    await go();
    await main().findByText('The request changed meanwhile, so your decision was not saved');
    main().getByText(/^Version 2/);
    main().getByText(/Knife z/);
    await closed();
    expect(shop.made('/decide')).toHaveLength(sent);
    // What was typed waits for the next question, which is about what is shown now.
    await ask('Reject');
    expect(screen.getByLabelText<HTMLTextAreaElement>('Comment for the buyer').value).toBe('Too many');
    await confirm('Reject');
    await main().findByText('The request was rejected');
    expect(shop.made('/decide').at(-1)).toEqual({ seen_revision: 2, verdict: 'rejected', comment: 'Too many' });
  });

  it('refused for a newer revision keeps the comment', async () => {
    open(PAGE);
    await ask('Reject');
    comment('Too many');
    revise();
    await confirm('Reject');
    await main().findByText('The request changed meanwhile, so your decision was not saved');
    main().getByText('This is how it stands now.');
    await closed();
    await ask('Ask for changes');
    expect(screen.getByLabelText<HTMLTextAreaElement>('Comment for the buyer').value).toBe('Too many');
  });

  it('saved without an answer and sent again with another comment is told as saved', async () => {
    shop.loseDecision = true;
    open(PAGE);
    const dialog = await ask('Reject');
    comment('First');
    await confirm('Reject');
    await dialog.findByText('We do not know whether the decision was saved');
    comment('Second');
    await confirm('Reject');
    await main().findByText('You have already decided about this request');
    main().getByText('First');
    expect(main().queryByText(/was not saved/)).toBeNull();
    expect(shop.requests[0]!.state).toBe('rejected');
  });

  it('without an answer can be sent again', async () => {
    shop.loseDecision = true;
    open(PAGE);
    const dialog = await ask('Approve');
    await confirm('Approve');
    await dialog.findByText('We do not know whether the decision was saved');
    await confirm('Approve');
    await main().findByText('The request was approved');
  });

  it('without an answer and then left is read again', async () => {
    shop.loseDecision = true;
    open(PAGE);
    const dialog = await ask('Approve');
    await confirm('Approve');
    await dialog.findByText('We do not know whether the decision was saved');
    await confirm('Cancel');
    await main().findByText('Approved');
  });

  it.each([
    ['accountant', /^It waits for the decision/],
    ['buyer', 'There is no such request here'],
  ] as const)('of a manager who is %s meanwhile is refused, and the page follows the role', async (role, words) => {
    open(PAGE);
    const dialog = await ask('Approve');
    shop.people.mia = role;
    await confirm('Approve');
    await dialog.findByText(/Only a manager of the company decides/);
    await confirm('Cancel');
    await waitFor(() => expect(main().queryByRole('button', { name: 'Approve' })).toBeNull());
    await main().findByText(words);
    expect(shop.requests[0]!.state).toBe('waiting');
  });
});

describe('one request', () => {
  it('shows who sent it, the note, the limit and what comes next, and an accountant decides nothing', async () => {
    shop.user = 'acc';
    open(PAGE);
    await main().findByText('Sent by: Name of bob');
    main().getByText('The note of the buyer');
    main().getByText('For the new kitchen');
    main().getByText('The limit of the buyer then: €50.00 net for one order, with delivery.');
    main().getByText(/Nothing is reserved: the buyer pays after the approval/);
    expect(main().queryAllByRole('button')).toEqual([]);
  });

  it('that was ordered leads to the order of the company', async () => {
    Object.assign(shop.requests[0]!, { state: 'ordered', order_id: 'o7' });
    open(PAGE);
    expect((await main().findByRole('link', { name: 'See the order' })).getAttribute('href')).toBe('/account/company/c1/orders/o7');
  });

  it('of the manager opens as its buyer has it', async () => {
    shop.requests[0]!.user_id = 'mia';
    open(PAGE);
    await main().findByRole('button', { name: 'Withdraw it' });
    for (const name of DECISIONS) expect(main().queryByRole('button', { name })).toBeNull();
  });

  it('opened signed out is there after the sign-in', async () => {
    shop.user = '';
    const router = open(PAGE);
    await waitFor(() => expect(router.state.location.pathname).toBe('/signin'));
    fireEvent.change(await screen.findByLabelText('Email'), { target: { value: 'mia@example.com' } });
    fireEvent.change(screen.getByLabelText('Password'), { target: { value: 'a long password' } });
    await press('Sign in');
    await main().findByRole('button', { name: 'Approve' });
    expect(router.state.location.pathname).toBe(PAGE);
  });

  it('says that it did not load, also when the role is not known, and is read again', async () => {
    shop.membershipsDown = 503;
    open(PAGE);
    await main().findByText('The request did not load');
    shop.membershipsDown = undefined;
    shop.refuse = () => refuse(503);
    await press('Try again');
    await waitFor(() => expect(shop.made('GET /store/companies/c1/approvals/r3')).toHaveLength(1));
    await main().findByText('The request did not load');
    shop.refuse = undefined;
    await press('Try again');
    await main().findByRole('button', { name: 'Approve' });
  });

  it('stands without the names when the people do not load', async () => {
    shop.peopleDown = true;
    open(PAGE);
    await main().findByText('Sent by: the name did not load');
    await main().findByRole('button', { name: 'Approve' });
  });
});

describe('the list', () => {
  const rows = () => main().findAllByRole('article').then((all) => all.map((one) => one.textContent));

  it.each([
    ['/account/company/c1/requests', 'acc'],
    ['/account/company/requests', 'mia'],
  ])('at %s starts from those that wait and shows all, with who sent them', async (path, user) => {
    shop.user = user;
    localStorage.setItem('kovan-live-company', JSON.stringify({ userId: user, companyId: 'c1' }));
    const router = open(path);
    await main().findByText('Sent by: Name of bob');
    expect(await rows()).toHaveLength(1);
    fireEvent.click(main().getByRole('radio', { name: 'All' }));
    await main().findByText('Sent by: a former person');
    expect(await rows()).toEqual([expect.stringContaining('Waiting for a manager'), expect.stringContaining('Rejected')]);
    expect(router.state.location.search).toBe('?show=all');
    expect(shop.made('/approvals/list')).toEqual([{ state: 'waiting', cursor: '', limit: 10 }, { cursor: '', limit: 10 }]);
    expect(shop.made('/my-approvals')).toEqual([]);
  });

  it.each([
    ['an older service', () => refuse(404), 'This shop shows no requests for approval now'],
    ['no answer', () => word('company_no_answer', 503), 'The requests did not load'],
    ['a refusal', () => word('company_approvals_not_allowed', 403), 'The shop does not show you the requests of this company now'],
  ])('with %s says so', async (_name, answer, words) => {
    shop.refuse = answer;
    open('/account/company/c1/requests');
    await main().findByText(words);
  });

  it('is not for a buyer', async () => {
    shop.user = 'bob';
    open('/account/company/c1/requests');
    await main().findByText('You do not see the requests of this company');
    expect(shop.made('/approvals/list')).toEqual([]);
  });
});

describe('the page of the company', () => {
  const way = async (name: string | RegExp) => within(await main().findByRole('navigation', { name: 'What you can do for the company' })).findByRole('link', { name });

  it('tells a manager how many wait, and only there', async () => {
    const router = open('/account');
    await screen.findByRole('link', { name: 'Company' });
    expect(shop.made('waiting-approvals')).toEqual([]);
    await act(() => router.navigate('/account/company'));
    expect((await way(/^Requests for approval\s*1 waiting$/)).getAttribute('href')).toBe('/account/company/c1/requests');
    expect(shop.made('waiting-approvals')).toHaveLength(1);
  });

  it.each([
    [503, /^Requests for approval\s*\(number not loaded\)$/],
    [404, 'Requests for approval'],
  ])('keeps the way without the number when it is answered %i', async (status, name) => {
    shop.refuse = () => refuse(status);
    open('/account/company');
    await way(name);
  });

  it('gives an accountant the way without the number', async () => {
    shop.user = 'acc';
    open('/account/company');
    await way('Requests for approval');
    expect(shop.made('waiting-approvals')).toEqual([]);
  });
});

it('is all in Polish too', async () => {
  app.useSettings.setState({ lang: 'pl' });
  open(PAGE);
  await main().findByText('Wysyła: Name of bob');
  await press('Odrzuć');
  await confirm('Odrzuć');
  within(screen.getByRole('dialog')).getByText('Napisz dlaczego albo co zmienić.');
  within(screen.getByRole('dialog')).getByText('Tej decyzji nie można cofnąć.');
});

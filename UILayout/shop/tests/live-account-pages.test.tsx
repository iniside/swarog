import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { createMemoryRouter, RouterProvider } from 'react-router';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { SavedAddress } from '../src/live/account/addresses';
import type { Session } from '../src/live/account/session';
import { json, refuse } from './live-fixtures';

const saved = (id: string, is_default = false): SavedAddress => ({
  id,
  label: `Label ${id}`,
  is_default,
  address: { recipient: `Name ${id}`, line1: 'Prosta 1', line2: '', postal_code: '00-001', city: 'Warsaw', country: 'PL', phone: '' },
});

/** A signed-in customer in front of the profile and address operations. */
function shop({ book = [] as SavedAddress[], readOnly = true } = {}) {
  const server = {
    book,
    profile: { contact_email: 'ann@example.com', contact_email_read_only: readOnly, contact_email_verified_at: null, first_name: 'Ann', last_name: '', phone: '', language: 'pl', nickname: 'kept' } as Record<string, unknown>,
    /** The status the next write answers instead. */
    refuse: 0,
    /** The server's words beside a refusal. */
    words: '',
    /** Holds the answer of the next write until released. */
    hold: undefined as Promise<void> | undefined,
    /** How many writes are carried out with their answer lost, and whether reads fail. */
    lost: 0,
    down: false,
    writes: [] as { method: string; url: string; body: unknown }[],
  };
  vi.stubGlobal('fetch', async (url: string, init: RequestInit = {}) => {
    if (url === 'config.json') return json({ api_key: 'browser-key' });
    if (url.startsWith('/accounts/session/')) return json({ user_id: 'ann', token: 'access', access_expires_in_secs: 900 });
    const method = init.method ?? 'GET';
    expect((init.headers as Record<string, string>)['X-Api-Key']).toBe('browser-key');
    if (method === 'GET' && server.down) throw new TypeError('timed out');
    if (method === 'GET') return json(url === '/accounts/customer-profile' ? server.profile : server.book);
    const body = init.body ? (JSON.parse(init.body as string) as { details?: object; entry?: object }) : undefined;
    server.writes.push({ method, url, body });
    const held = server.hold;
    server.hold = undefined;
    await held;
    if (server.refuse) {
      const status = server.refuse;
      server.refuse = 0;
      return refuse(status, server.words);
    }
    const entry = (body as { entry?: SavedAddress } | undefined)?.entry;
    if (method === 'POST' && entry) server.book = [...server.book, { ...entry, id: `new-${server.writes.length}` }];
    if (method === 'PUT' && entry) server.book = server.book.map((a) => (url.endsWith(a.id) ? { ...entry, id: a.id, is_default: a.is_default || entry.is_default } : a));
    if (server.lost > 0) {
      server.lost -= 1;
      throw new TypeError('timed out');
    }
    if (body?.details) Object.assign(server.profile, body.details);
    if (method === 'DELETE') {
      server.book = server.book.filter((a) => !url.endsWith(a.id));
      return new Response(null, { status: 204 });
    }
    return json(server.profile);
  });
  return server;
}

const tabs: Session[] = [];
async function open(path: string) {
  vi.resetModules();
  const { routes } = await import('../src/live/routes');
  const { session } = await import('../src/live/account/session');
  const { useSettings } = await import('../src/state/settings');
  useSettings.setState({ lang: 'en' });
  tabs.push(session);
  render(<RouterProvider router={createMemoryRouter(routes, { initialEntries: [path] })} />);
}
const fill = (label: string, value: string) => fireEvent.change(screen.getByLabelText(label), { target: { value } });
const press = (name: string | RegExp) => fireEvent.click(screen.getByRole('button', { name }));
const field = (label: string) => screen.getByLabelText(label) as HTMLInputElement;

beforeEach(() => localStorage.clear());
afterEach(() => {
  cleanup();
  for (const t of tabs.splice(0)) t.close();
  vi.unstubAllGlobals();
});

describe('the profile page', () => {
  it('saves every field under details, those it does not show included, with hidden marks gone', async () => {
    const server = shop();
    await open('/account/profile');
    await screen.findByLabelText('First name');
    expect(field('Contact email').readOnly).toBe(true);
    fill('Last name', ' \u{202e}Smith\u{200b} ');
    press('Save');
    await screen.findByText('Your profile is saved.');
    expect(server.writes).toEqual([
      { method: 'POST', url: '/accounts/customer-profile', body: { details: { contact_email: 'ann@example.com', first_name: 'Ann', last_name: 'Smith', phone: '', language: 'pl', nickname: 'kept' } } },
    ]);
  });

  it('keeps what was typed on a refusal and focuses the first wrong field', async () => {
    const server = shop({ readOnly: false });
    await open('/account/profile');
    await screen.findByLabelText('First name');
    fill('Phone', 'call me');
    fill('Contact email', 'nobody');
    press('Save');
    expect(document.activeElement).toBe(field('Contact email'));
    expect(server.writes).toEqual([]);
    fill('Contact email', 'ann@localhost');
    fill('Phone', '+48 600');
    server.refuse = 400;
    press('Save');
    const alert = await screen.findByRole('alert');
    expect(alert.parentElement).toBe(document.activeElement);
    expect(field('Phone').value).toBe('+48 600');
  });
});

describe('what arrives late', () => {
  const later = () => {
    let release = () => {};
    return { held: new Promise<void>((done) => (release = done)), release: () => act(async () => release()) };
  };
  const fillAddress = () => {
    for (const [label, value] of [['Recipient', 'Ann'], ['Street and number', 'Prosta 2'], ['Postal code', '00-002'], ['City', 'Lodz']] as const) fill(label, value);
  };

  it('a save that was cancelled leaves the next dialog and its typing alone', async () => {
    const server = shop({ book: [saved('a', true)] });
    await open('/account/addresses');
    await screen.findByText('Label a');
    press('Add address');
    fillAddress();
    const slow = later();
    server.hold = slow.held;
    press('Save');
    press('Cancel');
    press('Add address');
    fill('Recipient', 'Bob');
    await slow.release();
    await screen.findByText('Ann');
    expect(field('Recipient').value).toBe('Bob');
  });

  it('a delete that was cancelled leaves the next confirmation open', async () => {
    const server = shop({ book: [saved('a', true), saved('b')] });
    await open('/account/addresses');
    await screen.findByText('Label b');
    press('Delete the address Label a');
    const slow = later();
    server.hold = slow.held;
    const dialog = () => screen.getByRole('dialog', { name: 'Delete this address?' });
    fireEvent.click(within(dialog()).getByRole('button', { name: 'Delete' }));
    fireEvent.click(within(dialog()).getByRole('button', { name: 'Cancel' }));
    press('Delete the address Label b');
    await slow.release();
    await waitFor(() => expect(screen.queryByText('Label a')).toBeNull());
    expect(dialog().textContent).toContain('Label b');
  });

  it('an add whose answer was lost is found in the list and not offered again', async () => {
    const server = shop();
    await open('/account/addresses');
    await screen.findByText('No saved addresses yet');
    press('Add address');
    fillAddress();
    server.lost = 1;
    await act(async () => void press('Save'));
    await screen.findByText('Ann');
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
    expect(server.writes).toHaveLength(1);
  });

  it('an add in doubt is not sent again until the list can be read', async () => {
    const server = shop();
    await open('/account/addresses');
    await screen.findByText('No saved addresses yet');
    press('Add address');
    fillAddress();
    server.lost = 1;
    server.down = true;
    await act(async () => void press('Save'));
    await screen.findByRole('alert');
    await act(async () => void press('Save'));
    expect(server.writes).toHaveLength(1);
    server.down = false;
    await act(async () => void press('Save'));
    await screen.findByText('Ann');
    expect(server.writes).toHaveLength(1);
  });

  it('an add in doubt is brought up to what the form says once it is found', async () => {
    const server = shop();
    await open('/account/addresses');
    await screen.findByText('No saved addresses yet');
    press('Add address');
    fillAddress();
    server.lost = 1;
    server.down = true;
    await act(async () => void press('Save'));
    await screen.findByRole('alert');
    fill('Street and number', 'Krzywa 9');
    server.down = false;
    await act(async () => void press('Save'));
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
    expect(server.writes.map((w) => w.method)).toEqual(['POST', 'PUT']);
    expect(server.writes[1]).toMatchObject({ url: '/shipping/addresses/new-1', body: { entry: { address: { line1: 'Krzywa 9' } } } });
  });

  const box = () => screen.getByLabelText('Use as my default address') as HTMLInputElement;
  const lostTitle = () => screen.findByText('We could not confirm the save');

  it('a value typed back after a lost update is written again, not taken as saved', async () => {
    const server = shop({ book: [saved('a', true)] });
    await open('/account/addresses');
    await screen.findByText('Label a');
    press('Add address');
    fillAddress();
    server.lost = 1;
    server.down = true;
    press('Save');
    await lostTitle();
    server.down = false;
    // Found in the book, and the change to it goes unanswered.
    fill('City', 'Gdansk');
    server.lost = 1;
    press('Save');
    await waitFor(() => expect(server.book[1]!.address.city).toBe('Gdansk'));
    await lostTitle();
    fill('City', 'Lodz');
    press('Save');
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
    expect(server.book[1]!.address.city).toBe('Lodz');
  });

  it.each(['add', 'update'])('a default unticked after a lost %s is not reported as saved', async (how) => {
    const server = shop({ book: [saved('a', true), saved('b')] });
    await open('/account/addresses');
    await screen.findByText('Label b');
    if (how === 'add') {
      press('Add address');
      fillAddress();
      server.down = true;
    } else press('Edit the address Label b');
    fireEvent.click(box());
    server.lost = 1;
    press('Save');
    await lostTitle();
    server.down = false;
    fireEvent.click(box());
    press('Save');
    expect((await screen.findByText(/stays the default/)).textContent).toBeTruthy();
    expect(screen.getByRole('dialog')).toBeTruthy();
    // It shows what the book holds, and saving that closes.
    expect(box().checked).toBe(true);
    press('Save');
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
  });

  it('a saved profile keeps what was typed while it was on its way', async () => {
    const server = shop();
    await open('/account/profile');
    await screen.findByLabelText('First name');
    fill('First name', ' Anna ');
    const slow = later();
    server.hold = slow.held;
    press('Save');
    fill('Last name', 'Smith');
    await slow.release();
    await waitFor(() => expect(field('First name').value).toBe('Anna'));
    expect(field('Last name').value).toBe('Smith');
    expect(screen.queryByText('Your profile is saved.')).toBeNull();
  });

  it.each([
    ['phone is not a phone number', 'Phone', 'Use only digits'],
    ['contact email too long', 'Contact email', 'This is too long.'],
    ['contact email is not an email address', 'Contact email', 'does not look like'],
  ])('the refusal "%s" marks its field', async (words, label, said) => {
    const server = shop({ readOnly: false });
    await open('/account/profile');
    await screen.findByLabelText('First name');
    fill('Phone', '+-');
    server.refuse = 400;
    server.words = words;
    await act(async () => void press('Save'));
    await waitFor(() => expect(document.activeElement).toBe(field(label)));
    expect(field(label).getAttribute('aria-invalid')).toBe('true');
    expect(document.body.textContent).toContain(said);
  });
});

describe('the address page', () => {
  it('adds the first address, starting from an empty book', async () => {
    const server = shop();
    await open('/account/addresses');
    await screen.findByText('No saved addresses yet');
    press('Add address');
    expect(screen.queryByLabelText('Use as my default address')).toBeNull();
    press('Save');
    expect(document.activeElement).toBe(field('Recipient'));
    fill('Recipient', 'Ann\u{200f} Smith');
    fill('Street and number', 'Prosta\t2');
    fill('Postal code', '00-002');
    fill('City', 'Warsaw');
    fill('Country code', 'pl');
    server.book = [saved('a', true)];
    press('Save');
    await screen.findByText('Label a');
    expect(server.writes[0]).toEqual({
      method: 'POST',
      url: '/shipping/addresses',
      body: { entry: { label: '', is_default: false, address: { recipient: 'Ann Smith', line1: 'Prosta 2', line2: '', postal_code: '00-002', city: 'Warsaw', country: 'PL', phone: '' } } },
    });
  });

  it('keeps the dialog and its values when the book is full', async () => {
    const server = shop({ book: [saved('a', true)] });
    await open('/account/addresses');
    await screen.findByText('Label a');
    press('Add address');
    for (const [label, value] of [['Recipient', 'Ann'], ['Street and number', 'Prosta 2'], ['Postal code', '00-002'], ['City', 'Lodz']] as const) fill(label, value);
    server.refuse = 409;
    press('Save');
    expect((await screen.findByRole('alert')).textContent).toContain('Your address book is full');
    expect(field('City').value).toBe('Lodz');
  });

  it('offers no eleventh address', async () => {
    shop({ book: Array.from({ length: 10 }, (_, i) => saved(String(i), i === 0)) });
    await open('/account/addresses');
    await screen.findByText('Label 9');
    expect(screen.queryByRole('button', { name: 'Add address' })).toBeNull();
    expect(screen.getByText(/Your address book is full/)).toBeTruthy();
  });

  it('reads the list again when the edited address is gone', async () => {
    const server = shop({ book: [saved('a', true), saved('b')] });
    await open('/account/addresses');
    await screen.findByText('Label b');
    press('Edit the address Label b');
    server.book = [saved('a', true)];
    server.refuse = 404;
    press('Save');
    expect((await screen.findByRole('alert')).textContent).toContain('no longer exists');
    await waitFor(() => expect(screen.queryByText('Label b')).toBeNull());
  });

  it('takes the default over with the whole entry, and deletes after a confirmation', async () => {
    const server = shop({ book: [saved('a', true), saved('b')] });
    await open('/account/addresses');
    await screen.findByText('Label b');
    await act(async () => void press('Make Label b the default address'));
    const { label, address } = saved('b');
    expect(server.writes[0]).toEqual({ method: 'PUT', url: '/shipping/addresses/b', body: { entry: { label, address, is_default: true } } });
    press('Delete the address Label a');
    const dialog = screen.getByRole('dialog', { name: 'Delete this address?' });
    expect(dialog.textContent).toContain('Another saved address becomes the default.');
    expect(server.writes).toHaveLength(1);
    await act(async () => void fireEvent.click(within(dialog).getByRole('button', { name: 'Delete' })));
    expect(server.writes[1]).toMatchObject({ method: 'DELETE', url: '/shipping/addresses/a' });
    await waitFor(() => expect(screen.queryByText('Label a')).toBeNull());
  });
});

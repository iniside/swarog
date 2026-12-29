import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { createMemoryRouter, RouterProvider } from 'react-router';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { Session } from '../src/live/account/session';
import { json, refuse } from './live-fixtures';

const order = (id: string, more: Record<string, unknown> = {}) => ({
  id,
  number: `N-${id}`,
  state: 'paid',
  currency: 'EUR',
  total: 2500,
  lines: [{ product_id: 'a', title: 'Knife', quantity: 1, unit_price: 2500 }],
  attention: [],
  created_at: '2026-12-20T10:00:00Z',
  ...more,
});

function shop(pages: unknown[][] = [[]]) {
  const server = {
    pages,
    /** The status the next list read answers instead. */
    refuse: 0,
    signedIn: true,
    asked: [] as { cursor: string; limit: number }[],
  };
  vi.stubGlobal('fetch', async (url: string, init: RequestInit = {}) => {
    if (url === 'config.json') return json({ api_key: 'browser-key' });
    if (url.startsWith('/accounts/session/')) {
      if (url.endsWith('/login')) server.signedIn = true;
      return server.signedIn ? json({ user_id: 'ann', token: 'access' }) : refuse(401);
    }
    expect(url).toBe('/store/orders/list');
    const body = JSON.parse(init.body as string) as { cursor: string; limit: number };
    server.asked.push(body);
    if (server.refuse) {
      const status = server.refuse;
      server.refuse = 0;
      return refuse(status);
    }
    const at = Number(body.cursor || 0);
    return json({ items: server.pages[at], next_cursor: at + 1 < server.pages.length ? String(at + 1) : '' });
  });
  return server;
}

const tabs: Session[] = [];
async function open(path = '/account/orders', lang: 'en' | 'pl' = 'en') {
  vi.resetModules();
  const { routes } = await import('../src/live/routes');
  const { session } = await import('../src/live/account/session');
  const { useSettings } = await import('../src/state/settings');
  useSettings.setState({ lang });
  tabs.push(session);
  const router = createMemoryRouter(routes, { initialEntries: [path] });
  render(<RouterProvider router={router} />);
  return router;
}
const rows = () => within(screen.getByRole('list', { name: 'Your orders' })).getAllByRole('article');
const links = () => within(screen.getByRole('list', { name: 'Your orders' })).getAllByRole('link');
const showMore = () => screen.getByRole('button', { name: 'Show more' });

beforeEach(() => localStorage.clear());
afterEach(() => {
  cleanup();
  for (const t of tabs.splice(0)) t.close();
  vi.unstubAllGlobals();
});

describe('my orders', () => {
  it('shows each order with its number, amount, two products and state, and leads to it', async () => {
    const lines = ['One', 'Two', 'Three', 'Four'].map((title) => ({ product_id: title, title, quantity: 2, unit_price: 100 }));
    shop([
      [
        order('o5', { state: 'pending', payable_until: '2026-12-22T12:00:00Z', lines }),
        order('o4', { refund_requested_at: '2026-12-21T10:00:00Z' }),
        order('o3', { state: 'refunded', refund_requested_at: '2026-12-21T10:00:00Z', refunded_at: '2026-12-21T11:00:00Z' }),
        order('o2', { state: 'pending' }),
        order('o1', { state: 'cancelled', number: undefined }),
        order('o0', { state: 'pending', recurring: { percent: 10, list_price: 2000 } }),
        order('o-1', { state: 'pending', recurring: { percent: 10, list_price: 2000, charging: false } }),
      ],
    ]);
    await open();
    await screen.findByRole('list', { name: 'Your orders' });
    const [payable, refunding, refunded, expired, cancelled, charging, unpaid] = rows().map((row) => row.textContent);
    expect(payable).toContain('Order N-o5');
    expect(payable).toContain('€25.00');
    expect(payable).toContain('One × 2Two × 2and 2 more');
    expect(payable).not.toContain('Three');
    expect(payable).toContain('The payment is not confirmed yet');
    expect(payable).toContain('You can pay until');
    expect(refunding).toContain('Refund in progress');
    expect(refunding).not.toContain('Paid');
    expect(refunded).toContain('Refunded');
    expect(refunded).not.toContain('Refund in progress');
    expect(expired).toContain('Not paid in time');
    expect(expired).not.toContain('You can pay until');
    expect(cancelled).toContain('Cancelled');
    expect(charging).toContain('We are charging your card');
    expect(charging).toContain('A delivery of your subscription, 10% off');
    expect(expired).not.toContain('subscription');
    expect(unpaid).toContain('Not paid in time');
    expect(links().map((link) => link.getAttribute('href'))).toEqual(['/orders/o5', '/orders/o4', '/orders/o3', '/orders/o2', '/orders/o1', '/orders/o0', '/orders/o-1']);
    expect(screen.queryByRole('button', { name: 'Show more' })).toBeNull();
    expect(screen.getByRole('link', { name: 'My orders' }).getAttribute('aria-current')).toBe('page');
  });

  it('does not call an order over while the payment opened here may still arrive', async () => {
    const attempt = (orderId: string) => JSON.stringify({ key: 'k', userId: 'ann', lines: [], method: null, at: 0, orderId, opened: true });
    for (const state of ['pending', 'cancelled']) {
      localStorage.setItem('kovan-live-order', attempt('o1'));
      shop([[order('o1', { state })]]);
      await open();
      await screen.findByRole('list', { name: 'Your orders' });
      expect(rows()[0]!.textContent).toContain('The payment is not confirmed yet');
      expect(rows()[0]!.textContent).not.toMatch(/Not paid in time|Cancelled/);
      cleanup();
    }
  });

  it('adds the next pages, keeping the rows and the focus', async () => {
    const server = shop([[order('o4'), order('o3')], [order('o3'), order('o2')], [order('o1')]]);
    await open();
    await screen.findByRole('list', { name: 'Your orders' });
    showMore().focus();
    fireEvent.click(showMore());
    fireEvent.click(showMore());
    await waitFor(() => expect(rows()).toHaveLength(3));
    expect(document.activeElement).toBe(showMore());
    fireEvent.click(showMore());
    await waitFor(() => expect(rows()).toHaveLength(4));
    expect(document.activeElement).toBe(links()[3]);
    expect(server.asked.map((body) => body.cursor)).toEqual(['', '1', '2']);
    expect(server.asked.every((body) => body.limit === 10)).toBe(true);
  });

  it('keeps what is shown when more do not load, and tries again', async () => {
    const server = shop([[order('o2')], [order('o1')]]);
    await open();
    await screen.findByRole('list', { name: 'Your orders' });
    server.refuse = 500;
    fireEvent.click(showMore());
    await screen.findByText('More orders did not load');
    expect(rows()).toHaveLength(1);
    fireEvent.click(showMore());
    await waitFor(() => expect(rows()).toHaveLength(2));
    expect(screen.queryByText('More orders did not load')).toBeNull();
  });

  it('says that the orders did not load and reads them again', async () => {
    const server = shop([[order('o1')]]);
    server.refuse = 503;
    await open();
    await screen.findByText('Your orders did not load');
    expect(screen.queryByText('No orders yet')).toBeNull();
    fireEvent.click(screen.getByRole('button', { name: 'Try again' }));
    await screen.findByRole('list', { name: 'Your orders' });
  });

  it('says there are none yet, in the shopper\'s language', async () => {
    shop();
    await open('/account/orders', 'pl');
    await screen.findByText('Nie masz jeszcze zamówień');
    expect(screen.getByRole('heading', { level: 1, name: 'Moje zamówienia' })).toBeTruthy();
  });

  it('asks a signed-out visitor to sign in and brings them back', async () => {
    const server = shop([[order('o1')]]);
    server.signedIn = false;
    const router = await open();
    await screen.findByLabelText('Password');
    expect(server.asked).toEqual([]);
    fireEvent.change(screen.getByLabelText('Email'), { target: { value: 'ann@example.com' } });
    fireEvent.change(screen.getByLabelText('Password'), { target: { value: 'Correct-horse-1' } });
    fireEvent.click(screen.getByRole('button', { name: 'Sign in' }));
    await screen.findByRole('list', { name: 'Your orders' });
    expect(router.state.location.pathname).toBe('/account/orders');
  });
});

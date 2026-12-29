import { cleanup, render, screen } from '@testing-library/react';
import { MemoryRouter, Route, Routes } from 'react-router';
import { afterEach, expect, it } from 'vitest';
import { mockControl } from '../src/api/mock/control';
import { seedLoyalty } from '../src/api/mock/seed/account';
import { useOrderStore } from '../src/api/orders';
import { accountStates } from '../src/demo/states/account';
import { checkoutStates } from '../src/demo/states/checkout';
import { Loyalty } from '../src/pages/account/Loyalty';
import { Confirmed } from '../src/pages/checkout/Confirmed';
import { loyaltyPoints } from '../src/state/checkout';
import { useSettings } from '../src/state/settings';

afterEach(() => {
  cleanup();
  mockControl.fault = 'none';
});

it.each([
  ['account-loyalty', ['690', 'after the delivery', 'Missing to the level Master smith: 297', 'Corrected by the shop']],
  ['account-loyalty-near-tier', ['Missing to the level Master smith: 50']],
  ['account-loyalty-below-zero', ['-120', /More points were taken off/]],
  ['account-loyalty-empty', ['No points yet', 'No points wait now.']],
])('the mockup shows %s and offers nothing to spend points on', async (id, said) => {
  accountStates.find((state) => state.id === id)!.setup?.();
  useSettings.setState({ lang: 'en' });
  render(
    <MemoryRouter>
      <Loyalty />
    </MemoryRouter>,
  );
  await screen.findByText('Levels', undefined, { timeout: 5_000 });
  for (const words of said) expect(screen.getAllByText(words).length).toBeGreaterThan(0);
  expect(screen.queryAllByRole('button')).toEqual([]);
});

const showConfirmed = (id: string) => {
  const path = checkoutStates.find((state) => state.id === id)!.setup!() as string;
  useSettings.setState({ lang: 'en' });
  render(
    <MemoryRouter initialEntries={[path]}>
      <Routes>
        <Route path="/checkout/confirmed/:orderId" element={<Confirmed />} />
      </Routes>
    </MemoryRouter>,
  );
  return useOrderStore.getState().orders.find((order) => path.endsWith(`/${order.id}`))!;
};

it.each([
  ['confirmed', 125],
  ['confirmed-guest', 100],
])('%s: the points count without the delivery, at the rate of the level, and wait', (id, rate) => {
  const { totals } = showConfirmed(id);
  const points = Math.floor((Math.floor((totals.amount_due - totals.delivery) / 100) * rate) / 100);
  expect(screen.getByText(`This order brings ${points.toLocaleString('en-GB')} pts.`)).toBeTruthy();
  expect(screen.getByText(/once 30 days have passed after the day of its delivery/)).toBeTruthy();
  expect(screen.queryAllByText('Create an account to keep them.')).toHaveLength(id === 'confirmed' ? 0 : 1);
});

it('an order brings none for its delivery, nor for a company', () => {
  const order = showConfirmed('confirmed');
  const { standing } = seedLoyalty(order.customer_id, order.placed_at);
  const points = loyaltyPoints(order, standing);
  expect(points).toBeGreaterThan(0);
  const { totals } = order;
  expect(loyaltyPoints({ ...order, totals: { ...totals, delivery: 1500, amount_due: totals.amount_due + 1500 } }, standing)).toBe(points);
  expect(loyaltyPoints({ ...order, address: { ...order.address, vat_id: '5260250274' } }, standing)).toBe(0);
});

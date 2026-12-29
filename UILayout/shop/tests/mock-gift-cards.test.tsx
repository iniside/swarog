import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { MemoryRouter, Route, Routes } from 'react-router';
import { afterEach, expect, it } from 'vitest';
import { useOrderStore } from '../src/api/orders';
import { checkoutStates } from '../src/demo/states/checkout';
import { CheckoutPayment } from '../src/pages/checkout/CheckoutPayment';
import { quote } from '../src/state/cart';
import { useSettings } from '../src/state/settings';

afterEach(cleanup);

it('counts a gift card as a payment: the total and the discounts stay', () => {
  const items = [{ product_id: 'chef-210-oak-satin', quantity: 1 }];
  const plain = quote(items, 'KUZNIA10', 1500);
  const paid = quote(items, 'KUZNIA10', 1500, false, 'KOVAN-GIFT-50');
  expect(plain.amount_due).toBeGreaterThan(5000);
  expect(paid).toEqual({ ...plain, gift_card: 5000 });
});

it.each([
  ['checkout-payment-card-part', true],
  ['checkout-payment-card-all', false],
])('%s: asks for another payment only for what is left', (id, asks) => {
  checkoutStates.find((state) => state.id === id)!.setup?.();
  useSettings.setState({ lang: 'en' });
  render(
    <MemoryRouter initialEntries={['/checkout/payment']}>
      <Routes>
        <Route path="/checkout/payment" element={<CheckoutPayment />} />
        <Route path="/checkout/confirmed/:orderId" element={<p>confirmed</p>} />
      </Routes>
    </MemoryRouter>,
  );
  expect(screen.getAllByText('From the gift card').length).toBeGreaterThan(0);
  expect(screen.queryAllByRole('radio').length > 0).toBe(asks);
  if (asks) return;
  fireEvent.click(screen.getByRole('checkbox', { name: /terms/i }));
  fireEvent.click(screen.getByRole('button', { name: 'Order and pay with the gift card' }));
  expect(screen.getByText('confirmed')).toBeTruthy();
  const { state, totals } = useOrderStore.getState().orders[0]!;
  expect([state, totals.gift_card]).toEqual(['paid', totals.amount_due]);
});

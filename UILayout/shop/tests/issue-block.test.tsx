import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { MemoryRouter } from 'react-router';
import { afterEach, expect, it } from 'vitest';
import { ToastProvider } from '@kovan/ds/components/Overlay';
import { findOrder, resetOrders, useOrderStore } from '../src/api/orders';
import { IssueBlock } from '../src/features/orders/IssueBlock';
import { useSettings } from '../src/state/settings';

function Shown({ id }: { id: string }) {
  const order = useOrderStore((s) => s.orders.find((o) => o.id === id))!;
  return <IssueBlock order={order} />;
}
function open(id: string) {
  useSettings.setState({ lang: 'en' });
  resetOrders();
  render(<MemoryRouter><ToastProvider dismissLabel="Dismiss"><Shown id={id} /></ToastProvider></MemoryRouter>);
}
afterEach(cleanup);

it('the mockup gives the whole order back, after a question', async () => {
  open('o-1008');
  fireEvent.click(screen.getByRole('button', { name: 'Take the money back' }));
  expect(findOrder('o-1008')!.issue).toBe('out_of_stock_after_payment');
  fireEvent.click(within(screen.getByRole('dialog')).getByRole('button', { name: /^Take back/ }));
  await waitFor(() => expect(findOrder('o-1008')!.issue).toBe('refund_in_progress'), { timeout: 3000 });
  const { totals } = findOrder('o-1008')!;
  expect(totals.amount_refunded).toBe(totals.amount_paid);
});

it('the mockup returns a mismatched payment and offers no way to pay the rest', async () => {
  open('o-1011');
  expect(screen.getAllByRole('button')).toHaveLength(1);
  fireEvent.click(screen.getByRole('button', { name: 'Ask for this payment back' }));
  expect(await screen.findByText('Return asked for', {}, { timeout: 3000 })).toBeTruthy();
  expect(findOrder('o-1011')!.state).toBe('pending');
});

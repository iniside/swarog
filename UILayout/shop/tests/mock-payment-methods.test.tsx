import { act, cleanup, fireEvent, render, screen, within } from '@testing-library/react';
import { afterEach, expect, it } from 'vitest';
import { ToastProvider } from '@kovan/ds/components/Overlay';
import { MemoryRouter } from 'react-router';
import { mockControl } from '../src/api/mock/control';
import { accountStates } from '../src/demo/states/account';
import { PaymentMethods } from '../src/pages/account/PaymentMethods';
import { useSettings } from '../src/state/settings';

afterEach(() => {
  cleanup();
  mockControl.fault = 'none';
});

const show = (id: string) => {
  accountStates.find((state) => state.id === id)!.setup?.();
  useSettings.setState({ lang: 'en' });
  render(
    <MemoryRouter>
      <ToastProvider dismissLabel="Dismiss">
        <PaymentMethods />
      </ToastProvider>
    </MemoryRouter>,
  );
};
const dialog = (name: string) => within(screen.getByRole('dialog', { name }));

it('the mockup adds a card after the consent and warns before one is removed', async () => {
  show('account-payment-methods');
  await screen.findByText('Mastercard ending in 4444', undefined, { timeout: 5_000 });
  fireEvent.click(screen.getByRole('button', { name: 'Remove Visa ending in 1881' }));
  expect(dialog('Remove this card?').getByText(/2 repeated payments use it/)).toBeTruthy();
  fireEvent.click(dialog('Remove this card?').getByRole('button', { name: 'Cancel' }));
  fireEvent.click(screen.getByRole('button', { name: 'Add a card' }));
  expect((dialog('Add a card').getByRole('button', { name: 'Go to the provider' }) as HTMLButtonElement).disabled).toBe(true);
  fireEvent.click(screen.getByLabelText('I have read this and I agree'));
  await act(async () => void fireEvent.click(dialog('Add a card').getByRole('button', { name: 'Go to the provider' })));
  await screen.findByRole('button', { name: 'Remove Visa ending in 4242' }, { timeout: 5_000 });
});

it('the mockup shows an account without cards', async () => {
  show('account-payment-methods-empty');
  await screen.findByText('No saved cards yet', undefined, { timeout: 5_000 });
});

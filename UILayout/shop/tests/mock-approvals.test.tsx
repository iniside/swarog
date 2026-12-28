import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { ToastProvider } from '@kovan/ds/components/Overlay';
import { afterEach, expect, it } from 'vitest';
import { Approvals } from '../src/pages/b2b/Approvals';
import { useSettings } from '../src/state/settings';

afterEach(cleanup);

it('the mockup asks before an approval, says that the buyer pays, and offers no way back', async () => {
  useSettings.setState({ lang: 'en' });
  render(
    <ToastProvider dismissLabel="Dismiss">
      <Approvals />
    </ToastProvider>,
  );
  const [approve, ...others] = await screen.findAllByRole('button', { name: 'Approve' }, { timeout: 5000 });
  fireEvent.click(approve!);
  const dialog = within(screen.getByRole('dialog', { name: 'Approve the request' }));
  dialog.getByText(/pays for the order\. Nothing is reserved/);
  expect(screen.getAllByRole('button', { name: 'Approve' })).toHaveLength(others.length + 1);
  await act(async () => void fireEvent.click(dialog.getByRole('button', { name: 'Approve the request' })));
  await waitFor(() => expect(screen.getAllByRole('button', { name: 'Approve' })).toHaveLength(others.length), { timeout: 5000 });
  expect(screen.queryByRole('button', { name: 'Undo' })).toBeNull();
});

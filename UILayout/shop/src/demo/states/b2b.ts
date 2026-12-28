import { resetB2b, useB2b } from '../../api/b2b';
import { useSession } from '../../state/session';
import { useSettings } from '../../state/settings';
import type { DemoState } from '../types';

const group = { en: 'Business', pl: 'Firma' };

function company() {
  resetB2b();
  useSession.getState().signIn('c-marek');
  useSettings.getState().set({ view: 'b2b' });
}

const state = (id: string, en: string, pl: string, path: string, setup: () => void = company): DemoState => ({ id, group, label: { en, pl }, path, setup });

export const b2bStates: DemoState[] = [
  state('b2b-gate', 'Business entry prompt', 'Zaproszenie do konta firmowego', '/b2b', () => {
    resetB2b();
    useSession.getState().signOut();
    useSettings.getState().set({ view: 'b2c' });
  }),
  state('b2b-company', 'Company overview', 'Przegląd firmy', '/b2b'),
  state('b2b-users', 'Company users', 'Użytkownicy firmy', '/b2b/users'),
  state('b2b-bulk', 'Bulk order', 'Zamówienie hurtowe', '/b2b/bulk'),
  state('b2b-bulk-clean', 'Bulk order, clean list', 'Zamówienie hurtowe, poprawna lista', '/b2b/bulk?sample=clean'),
  state('b2b-bulk-errors', 'Bulk order, list with errors', 'Zamówienie hurtowe, lista z błędami', '/b2b/bulk?sample=errors'),
  state('b2b-bulk-more', 'Bulk order, choice, no VAT rate and cart limits', 'Zamówienie hurtowe, wybór, brak VAT i limity koszyka', '/b2b/bulk?sample=more'),
  state('b2b-bulk-checking', 'Bulk order, codes being checked', 'Zamówienie hurtowe, sprawdzanie kodów', '/b2b/bulk?sample=clean&state=checking'),
  state('b2b-bulk-failed', 'Bulk order, codes not checked', 'Zamówienie hurtowe, kody niesprawdzone', '/b2b/bulk?sample=clean&state=failed'),
  state('b2b-bulk-no-prices', 'Bulk order without prices', 'Zamówienie hurtowe bez cen', '/b2b/bulk?sample=clean&state=no-prices'),
  state('b2b-bulk-limit', 'Bulk order over the limit', 'Zamówienie hurtowe ponad limit', '/b2b/bulk?sample=clean&state=over-limit'),
  state('b2b-bulk-accountant', 'Bulk order as an accountant', 'Zamówienie hurtowe jako księgowa', '/b2b/bulk', () => {
    company();
    resetB2b({ users: useB2b.getState().users.map((user) => (user.id === 'c-marek' ? { ...user, role: 'accountant' } : user)) });
  }),
  state('b2b-catalogue', 'Company catalogue', 'Katalog firmowy', '/b2b/catalogue'),
  state('b2b-invoices', 'Invoices', 'Faktury', '/b2b/invoices'),
  state('b2b-invoices-overdue', 'Overdue invoices', 'Faktury po terminie', '/b2b/invoices?status=overdue'),
  state('b2b-invoice-open', 'Invoice opened', 'Otwarta faktura', '/b2b/invoices?invoice=inv-0412'),
  state('b2b-approvals-manager', 'Approvals as the manager', 'Akceptacje jako kierownik', '/b2b/approvals'),
  state('b2b-approvals-buyer', 'Approvals as the buyer', 'Akceptacje jako kupujący', '/b2b/approvals', () => {
    company();
    resetB2b({ viewAs: 'buyer' });
  }),
  state('b2b-approvals-empty', 'Approvals, nothing waiting', 'Akceptacje, nic nie czeka', '/b2b/approvals', () => {
    company();
    resetB2b({ approvals: useB2b.getState().approvals.filter((a) => a.status !== 'pending') });
  }),
  state('b2b-orders', 'Company orders', 'Zamówienia firmy', '/account/orders'),
  state('b2b-order', 'Company order details', 'Szczegóły zamówienia firmy', '/account/orders/o-2001'),
];

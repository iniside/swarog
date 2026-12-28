import { create } from 'zustand';
import { clock } from '../state/clock';
import type { Approval, B2bApi, CompanyUser, Invoice, InvoiceStatus } from './contract/b2b';
import { respond } from './mock/control';
import { ApiError } from './error';
import * as seed from './mock/seed/b2b';

export { COMPANY_DISCOUNT, COMPANY_VAT, companyNet } from './mock/seed/b2b';

export const DEMO_BUYER_ID = 'c-kasia';

interface B2bState {
  users: CompanyUser[];
  invoices: Invoice[];
  approvals: Approval[];
  viewAs: 'manager' | 'buyer';
  setViewAs: (viewAs: 'manager' | 'buyer') => void;
}

const fresh = () => ({
  users: seed.users.map((u) => ({ ...u })),
  invoices: seed.invoices.map((i) => ({ ...i })),
  approvals: seed.approvals.map((a) => ({ ...a })),
  viewAs: 'manager' as const,
});

export const useB2b = create<B2bState>((set) => ({
  ...fresh(),
  setViewAs: (viewAs) => set({ viewAs }),
}));

export function resetB2b(patch?: Partial<Omit<B2bState, 'setViewAs'>>) {
  useB2b.setState({ ...fresh(), ...patch });
}

export function invoiceStatus(invoice: Invoice, now = clock.now()): InvoiceStatus {
  if (invoice.paid_at !== undefined && invoice.paid_at <= now) return 'paid';
  return now > invoice.due_at ? 'overdue' : 'due';
}

export function invoiceTotals(invoice: Invoice) {
  const groups = new Map<number, number>();
  for (const line of invoice.lines) groups.set(line.vat_rate, (groups.get(line.vat_rate) ?? 0) + line.unit_net * line.quantity);
  const vat = [...groups.entries()].map(([rate, net]) => ({ rate, net, vat: Math.round((net * rate) / 100) }));
  const net = vat.reduce((s, g) => s + g.net, 0);
  const tax = vat.reduce((s, g) => s + g.vat, 0);
  return { net, vat: tax, gross: net + tax, groups: vat };
}

export function approvalTotal(approval: Approval) {
  return approval.lines.reduce((s, l) => s + l.unit_net * l.quantity, 0);
}

export function creditUsed(invoices: Invoice[], now = clock.now()) {
  return invoices.filter((i) => invoiceStatus(i, now) !== 'paid').reduce((s, i) => s + invoiceTotals(i).gross, 0);
}

const state = () => useB2b.getState();

export const b2b: B2bApi = {
  company: () => respond(() => seed.company),
  users: () => respond(() => state().users, []),
  invoices: () => respond(() => state().invoices, []),
  approvals: () => respond(() => state().approvals, []),
  invite: (input) =>
    respond(() => {
      const email = input.email.trim().toLowerCase();
      if (state().users.some((u) => u.email.toLowerCase() === email)) throw new ApiError('Conflict', 'This email already belongs to a company user.');
      const user: CompanyUser = { id: `c-${Date.now().toString(36)}`, name: input.name.trim(), email, role: input.role, status: 'invited', spending_limit: input.role === 'buyer' ? input.spending_limit : undefined };
      useB2b.setState({ users: [...state().users, user] });
      return user;
    }),
  updateUser: (id, patch) =>
    respond(() => {
      const current = state().users.find((u) => u.id === id);
      if (!current) throw new ApiError('NotFound', `No user ${id}`);
      const next: CompanyUser = { ...current, ...patch };
      if (next.role !== 'buyer') next.spending_limit = undefined;
      useB2b.setState({ users: state().users.map((u) => (u.id === id ? next : u)) });
      return next;
    }),
  removeUser: (id) =>
    respond(() => {
      if (!state().users.some((u) => u.id === id)) throw new ApiError('NotFound', `No user ${id}`);
      useB2b.setState({ users: state().users.filter((u) => u.id !== id) });
    }),
  decide: (id, status, comment) =>
    respond(() => {
      const current = state().approvals.find((a) => a.id === id);
      if (!current) throw new ApiError('NotFound', `No approval ${id}`);
      if (current.status !== 'pending') throw new ApiError('Conflict', 'This request was already decided.');
      const text = comment?.trim();
      const next: Approval = { ...current, status, decision: { by: 'Marek Nowak', at: clock.now(), comment: text ? { en: text, pl: text } : undefined } };
      useB2b.setState({ approvals: state().approvals.map((a) => (a.id === id ? next : a)) });
      return next;
    }),
};

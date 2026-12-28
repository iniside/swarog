import type { Text } from './catalog';

export type CompanyRole = 'manager' | 'buyer' | 'accountant';
export type UserStatus = 'active' | 'invited';
export type InvoiceStatus = 'paid' | 'due' | 'overdue';
export type ApprovalStatus = 'pending' | 'approved' | 'rejected' | 'changes_requested';

export interface CompanyAddress {
  label: Text;
  lines: string[];
}

export interface CompanyOrderSummary {
  id: string;
  number: string;
  placed_at: number;
  placed_by: string;
  total_net: number;
  state: Text;
}

export interface Company {
  id: string;
  name: string;
  legal_form: string;
  nip: string;
  regon: string;
  addresses: CompanyAddress[];
  payment_terms_days: number;
  credit_limit: number;
  discount_percent: number;
  price_list: Text;
  account_manager: { name: string; role: Text; phone: string; email: string };
  recent_orders: CompanyOrderSummary[];
}

export interface CompanyUser {
  id: string;
  name: string;
  email: string;
  role: CompanyRole;
  status: UserStatus;
  spending_limit?: number;
  last_active?: number;
}

export interface InvoiceLine {
  product_id: string;
  name: Text;
  quantity: number;
  unit_net: number;
  vat_rate: number;
}

export interface Invoice {
  id: string;
  number: string;
  issued_at: number;
  sold_at: number;
  due_at: number;
  paid_at?: number;
  order_id?: string;
  order_number: string;
  lines: InvoiceLine[];
}

export interface ApprovalLine {
  product_id: string;
  quantity: number;
  unit_net: number;
}

export interface ApprovalDecision {
  by: string;
  at: number;
  comment?: Text;
}

export interface Approval {
  id: string;
  buyer_id: string;
  created_at: number;
  lines: ApprovalLine[];
  note?: Text;
  status: ApprovalStatus;
  decision?: ApprovalDecision;
}

export interface InviteInput {
  name: string;
  email: string;
  role: CompanyRole;
  spending_limit?: number;
}

export interface B2bApi {
  company(): Promise<Company>;
  users(): Promise<CompanyUser[]>;
  invoices(): Promise<Invoice[]>;
  approvals(): Promise<Approval[]>;
  invite(input: InviteInput): Promise<CompanyUser>;
  updateUser(id: string, patch: Partial<Pick<CompanyUser, 'role' | 'spending_limit'>>): Promise<CompanyUser>;
  removeUser(id: string): Promise<void>;
  decide(id: string, status: Exclude<ApprovalStatus, 'pending'>, comment?: string): Promise<Approval>;
}

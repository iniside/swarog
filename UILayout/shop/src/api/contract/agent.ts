import type { CategoryId, Family, Text } from './catalog';

export type PassageKind = 'spec' | 'care' | 'review' | 'description';

export interface Passage {
  id: string;
  family_id: string;
  kind: PassageKind;
  index: number;
  text: Text;
  source: Text;
}

export type ConstraintKind = 'budget' | 'recipient' | 'use' | 'occasion' | 'category';

export interface Constraint {
  kind: ConstraintKind;
  value: string;
  label: Text;
}

export interface RetrievedPassage {
  passage: Passage;
  score: number;
  terms: string[];
}

export interface ScoreParts {
  relevance: number;
  fit: number;
  rating: number;
  price: number;
}

export interface RankedFamily {
  family: Family;
  score: number;
  parts: ScoreParts;
  reason: Text;
  sources: Passage[];
}

export interface SearchResult {
  query: string;
  rewritten: Text;
  constraints: Constraint[];
  terms: string[];
  retrieved: RetrievedPassage[];
  ranked: RankedFamily[];
  excluded: { family_id: string; why: Text }[];
  empty?: Text;
}

export type AgentStatus = 'active' | 'paused';

export interface AgentLimits {
  monthly_budget: number;
  per_order_limit: number;
  categories: CategoryId[];
  approval_required: boolean;
  approval_above: number;
}

export interface AgentAccount {
  id: string;
  name: string;
  key_prefix: string;
  created_at: number;
  last_call_at: number;
  status: AgentStatus;
  spent_this_month: number;
  limits: AgentLimits;
}

export type ActivityKind = 'connected' | 'searched' | 'compared' | 'added_to_cart' | 'proposed' | 'refused_limit' | 'approved' | 'rejected' | 'placed_order' | 'paused' | 'resumed' | 'limits_changed';

export interface AgentActivity {
  id: string;
  at: number;
  kind: ActivityKind;
  summary: Text;
  family_id?: string;
  order_id?: string;
  amount?: number;
}

export interface ApprovalLine {
  product_id: string;
  quantity: number;
}

export type ApprovalState = 'pending' | 'approved' | 'rejected';

export interface ApprovalRequest {
  id: string;
  created_at: number;
  lines: ApprovalLine[];
  total: number;
  why: Text;
  state: ApprovalState;
  reject_reason?: string;
}

export interface MyAgentView {
  account: AgentAccount | null;
  approvals: ApprovalRequest[];
  activity: AgentActivity[];
}

export interface AgentSearchApi {
  search(query: string): Promise<SearchResult>;
}

export interface MyAgentApi {
  get(): Promise<MyAgentView>;
  create(name: string): Promise<{ account: AgentAccount; token: string }>;
  saveLimits(limits: AgentLimits): Promise<AgentAccount>;
  setStatus(status: AgentStatus): Promise<AgentAccount>;
  revoke(): Promise<void>;
  approve(id: string): Promise<ApprovalRequest>;
  reject(id: string, reason: string): Promise<ApprovalRequest>;
}

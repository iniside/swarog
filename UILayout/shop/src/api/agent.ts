import { create } from 'zustand';
import type { AgentAccount, AgentActivity, AgentSearchApi, MyAgentApi, MyAgentView } from './contract/agent';
import type { Text } from './contract/catalog';
import { respond } from './mock/control';
import { ApiError } from './error';
import { priceOf, seedView } from './mock/seed/agent';
import { search } from '../features/agent/rag';
import { clock } from '../state/clock';

export const agentSearch: AgentSearchApi = {
  search: (query) => respond(() => search(query), { ...search(''), ranked: [], retrieved: [] }),
};

interface AgentStore extends MyAgentView {
  seq: number;
}

export const useAgentStore = create<AgentStore>(() => ({ ...seedView(clock.now()), seq: 0 }));

const t = (en: string, pl: string): Text => ({ en, pl });

function log(kind: AgentActivity['kind'], summary: Text, extra?: Partial<AgentActivity>) {
  const state = useAgentStore.getState();
  const seq = state.seq + 1;
  useAgentStore.setState({ seq, activity: [{ id: `act-new-${seq}`, at: clock.now(), kind, summary, ...extra }, ...state.activity] });
}

function account(): AgentAccount {
  const current = useAgentStore.getState().account;
  if (!current) throw new ApiError('NotFound', 'No agent is connected.');
  return current;
}

function token(seed: number): string {
  const alphabet = 'ABCDEFGHJKLMNPQRSTUVWXYZ23456789';
  let n = seed;
  let out = '';
  for (let i = 0; i < 24; i++) {
    n = (n * 1103515245 + 12345) % 2147483648;
    out += alphabet[n % alphabet.length];
  }
  return `kvn_demo_${out.slice(0, 4)}_${out.slice(4)}`;
}

export const myAgent: MyAgentApi = {
  get: () => respond<MyAgentView>(() => useAgentStore.getState(), { account: null, approvals: [], activity: [] }),
  create: (name) =>
    respond(() => {
      const now = clock.now();
      const secret = token(now);
      const created: AgentAccount = {
        id: `ag-${now}`,
        name: name.trim() || 'My agent',
        key_prefix: secret.slice(0, 14),
        created_at: now,
        last_call_at: now,
        status: 'active',
        spent_this_month: 0,
        limits: { monthly_budget: 100000, per_order_limit: 50000, categories: ['knives', 'pans', 'home'], approval_required: true, approval_above: 0 },
      };
      useAgentStore.setState({ account: created, approvals: [] });
      log('connected', t('Connected with a new API key', 'Połączony nowym kluczem API'));
      return { account: created, token: secret };
    }),
  saveLimits: (limits) =>
    respond(() => {
      const next = { ...account(), limits };
      useAgentStore.setState({ account: next });
      log('limits_changed', t('You changed the budget and limits', 'Zmieniono budżet i limity'));
      return next;
    }),
  setStatus: (status) =>
    respond(() => {
      const next = { ...account(), status };
      useAgentStore.setState({ account: next });
      log(status === 'paused' ? 'paused' : 'resumed', status === 'paused' ? t('You paused the agent', 'Agent wstrzymany') : t('You resumed the agent', 'Agent wznowiony'));
      return next;
    }),
  revoke: () =>
    respond(() => {
      account();
      useAgentStore.setState({ account: null, approvals: [] });
    }),
  approve: (id) =>
    respond(() => {
      const found = useAgentStore.getState().approvals.find((a) => a.id === id);
      if (!found || found.state !== 'pending') throw new ApiError('Conflict', 'This request was already decided.');
      const next = { ...found, state: 'approved' as const };
      useAgentStore.setState({ approvals: useAgentStore.getState().approvals.map((a) => (a.id === id ? next : a)) });
      log('approved', t('You approved a proposed purchase; it waits for you at checkout', 'Zatwierdzono proponowany zakup; czeka na płatność w kasie'), { amount: found.total });
      return next;
    }),
  reject: (id, reason) =>
    respond(() => {
      const found = useAgentStore.getState().approvals.find((a) => a.id === id);
      if (!found || found.state !== 'pending') throw new ApiError('Conflict', 'This request was already decided.');
      const next = { ...found, state: 'rejected' as const, reject_reason: reason };
      useAgentStore.setState({ approvals: useAgentStore.getState().approvals.map((a) => (a.id === id ? next : a)) });
      const quoted = reason.trim() ? `: “${reason.trim()}”` : '';
      log('rejected', { en: `You rejected a proposed purchase${quoted}`, pl: `Odrzucono proponowany zakup${quoted}` }, { amount: found.total });
      return next;
    }),
};

export type AgentScenario = 'pending' | 'normal' | 'none' | 'over';

export function setAgentScenario(scenario: AgentScenario) {
  const now = clock.now();
  const view = seedView(now);
  if (scenario === 'none') {
    useAgentStore.setState({ account: null, approvals: [], activity: [], seq: 0 });
    return;
  }
  if (scenario === 'normal') {
    view.approvals = view.approvals.map((a, i) => (i === 0 ? { ...a, state: 'approved' } : { ...a, state: 'rejected', reject_reason: 'Not this month' }));
  }
  if (scenario === 'over' && view.account) {
    view.account = { ...view.account, spent_this_month: 116400 };
    view.approvals = view.approvals.map((a) => ({ ...a, state: 'rejected', reject_reason: 'Over budget' }));
    view.activity = [
      {
        id: 'act-over',
        at: now - 2 * 60 * 1000,
        kind: 'refused_limit',
        summary: t('Tried to propose the Hatchet for 469 zł; refused, only 36 zł of this month’s budget is left', 'Próbował zaproponować Toporek za 469 zł; odmowa, z budżetu na ten miesiąc zostało 36 zł'),
        family_id: 'hatchet',
        amount: priceOf('hatchet-oak'),
      },
      ...view.activity,
    ];
  }
  useAgentStore.setState({ ...view, seq: 0 });
}

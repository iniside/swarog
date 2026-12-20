import { useState } from 'react';
import type { FormEvent } from 'react';
import { Panel } from '@kovan/ds/components/Account';
import { BudgetMeter, LimitField, budgetLevel } from '@kovan/ds/components/AgentAccount';
import { Button } from '@kovan/ds/components/Button';
import { Checkbox, Switch } from '@kovan/ds/components/Choice';
import { Banner } from '@kovan/ds/components/Feedback';
import { useToast } from '@kovan/ds/components/Overlay';
import { HoodMarker } from '@kovan/ds/components/Platform';
import { myAgent } from '../../../api/agent';
import type { AgentAccount, AgentLimits } from '../../../api/contract/agent';
import type { CategoryId } from '../../../api/contract/catalog';
import { useT, useText } from '../../../i18n';
import { myAgentText } from '../../../i18n/myAgent';
import { useSettings } from '../../../state/settings';
import { fromZl, report, toZl, useFailToast } from './shared';

const ALL: CategoryId[] = ['knives', 'pans', 'fire', 'home'];
const MAX_ZL = 5000;

interface Draft {
  budget: number;
  perOrder: number;
  askAbove: number;
  ask: boolean;
  categories: CategoryId[];
}

const toDraft = (l: AgentLimits): Draft => ({ budget: toZl(l.monthly_budget), perOrder: toZl(l.per_order_limit), askAbove: toZl(l.approval_above), ask: l.approval_required, categories: l.categories });
const toLimits = (d: Draft): AgentLimits => ({ monthly_budget: fromZl(d.budget), per_order_limit: fromZl(d.perOrder), approval_above: fromZl(d.askAbove), approval_required: d.ask, categories: ALL.filter((c) => d.categories.includes(c)) });
const same = (a: Draft, b: Draft) => JSON.stringify(toLimits(a)) === JSON.stringify(toLimits(b));

export function BudgetPanel({ account }: { account: AgentAccount }) {
  const x = useText(myAgentText);
  const { money } = useT();
  const hood = useSettings((s) => s.hood);
  const { spent_this_month: spent, limits } = account;
  const over = budgetLevel(spent, limits.monthly_budget) === 'over';
  return (
    <div className="flex flex-col gap-4">
      <HoodMarker on={hood} label="shop.agent.budget">
        <BudgetMeter
          label={x.meter.label}
          spent={spent}
          budget={limits.monthly_budget}
          spentText={money(spent)}
          budgetText={money(limits.monthly_budget)}
          status={{ normal: x.meter.normal, near: x.meter.near, over: x.meter.over }}
        />
      </HoodMarker>
      {over ? (
        <Banner tone="danger" title={x.meter.overTitle}>
          {x.meter.overBody}
        </Banner>
      ) : (
        <p className="type-small text-muted">{x.meter.left(money(limits.monthly_budget - spent))}</p>
      )}
    </div>
  );
}

export function Limits({ account }: { account: AgentAccount }) {
  return <LimitsForm key={JSON.stringify(account.limits)} account={account} />;
}

function LimitsForm({ account }: { account: AgentAccount }) {
  const x = useText(myAgentText).limits;
  const toast = useToast();
  const fail = useFailToast();
  const saved = toDraft(account.limits);
  const [draft, setDraft] = useState<Draft>(saved);
  const [busy, setBusy] = useState(false);
  const set = (patch: Partial<Draft>) => setDraft((d) => ({ ...d, ...patch }));

  const errors = {
    perOrder: draft.perOrder > draft.budget ? x.perOrderOver : undefined,
    askAbove: draft.askAbove > draft.perOrder ? x.askOver : undefined,
    categories: draft.categories.length === 0 ? x.noCategory : undefined,
  };
  const invalid = Object.values(errors).some(Boolean);
  const dirty = !same(draft, saved);

  const apply = async (limits: AgentLimits) => {
    const next = await myAgent.saveLimits(limits);
    report('shop.agent_limits_saved', { en: 'The shop stored the new agent limits; the API checks them on every call', pl: 'Sklep zapisał nowe limity agenta; API sprawdza je przy każdym wywołaniu' }, next.limits, true);
    return next;
  };

  const save = async (e: FormEvent) => {
    e.preventDefault();
    if (invalid || !dirty) return;
    const previous = account.limits;
    setBusy(true);
    try {
      await apply(toLimits(draft));
      toast({
        title: x.saved,
        body: x.savedBody,
        tone: 'success',
        actionLabel: x.undo,
        onAction: () => {
          apply(previous).then(
            () => toast({ title: x.undone }),
            () => fail(x.failed),
          );
        },
      });
    } catch {
      fail(x.failed);
    } finally {
      setBusy(false);
    }
  };

  const toggleCategory = (id: CategoryId, on: boolean) => set({ categories: on ? [...draft.categories, id] : draft.categories.filter((c) => c !== id) });

  return (
    <Panel title={x.title}>
      <BudgetPanel account={account} />
      <form onSubmit={save} className="flex flex-col gap-6 border-t-hairline border-line pt-6" noValidate>
        <LimitField label={x.budget} hint={x.budgetHint} value={draft.budget} min={0} max={MAX_ZL} step={50} unit={x.unit} onChange={(budget) => set({ budget })} />
        <LimitField label={x.perOrder} hint={x.perOrderHint} error={errors.perOrder} value={draft.perOrder} min={0} max={MAX_ZL} step={10} unit={x.unit} onChange={(perOrder) => set({ perOrder })} />
        <Switch label={x.approvalRequired} hint={x.approvalRequiredHint} checked={draft.ask} onChange={(e) => set({ ask: e.target.checked })} />
        <LimitField label={x.askAbove} hint={x.askAboveHint} error={errors.askAbove} value={draft.askAbove} min={0} max={MAX_ZL} step={10} unit={x.unit} onChange={(askAbove) => set({ askAbove })} />
        <fieldset className="flex flex-col gap-3" aria-describedby={errors.categories ? 'agent-cat-error' : undefined}>
          <legend className="mb-2 type-small font-semibold">{x.categories}</legend>
          <div className="grid gap-2 sm:grid-cols-2">
            {ALL.map((id) => (
              <Checkbox key={id} label={x.category[id]} checked={draft.categories.includes(id)} onChange={(e) => toggleCategory(id, e.target.checked)} />
            ))}
          </div>
          {errors.categories ? (
            <p id="agent-cat-error" className="type-caption text-danger">
              {errors.categories}
            </p>
          ) : null}
        </fieldset>
        <div className="flex flex-wrap gap-3">
          <Button type="submit" loading={busy} disabled={invalid || !dirty}>
            {x.save}
          </Button>
          {dirty ? (
            <Button type="button" variant="ghost" onClick={() => setDraft(saved)}>
              {x.discard}
            </Button>
          ) : null}
        </div>
      </form>
    </Panel>
  );
}

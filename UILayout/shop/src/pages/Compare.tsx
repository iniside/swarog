import { useState } from 'react';
import { Button } from '@kovan/ds/components/Button';
import { Switch } from '@kovan/ds/components/Choice';
import { CompareTable } from '@kovan/ds/components/Configure';
import { Skeleton } from '@kovan/ds/components/Feedback';
import { Select } from '@kovan/ds/components/Field';
import { ImageSlot } from '@kovan/ds/components/Product';
import { catalog } from '../api/catalog';
import type { Family } from '../api/contract/catalog';
import { Empty, StateView } from '../app/StateView';
import { AgentCompare } from '../features/agent/slots';
import { CompareHeader, useCompareRows } from '../features/configure/CompareColumn';
import { useT, useText } from '../i18n';
import { compareText } from '../i18n/configure';
import { useAsync } from '../lib/useAsync';
import { COMPARE_LIMIT, useLists } from '../state/lists';

const PAIRS: [string, string][] = [
  ['chef-210', 'santoku-165'],
  ['pan-carbon', 'pan-crepe'],
  ['axe-splitting', 'hatchet'],
];

function Picker({ all, chosen }: { all: Family[]; chosen: string[] }) {
  const { pick } = useT();
  const k = useText(compareText);
  const toggleCompare = useLists((s) => s.toggleCompare);
  const full = chosen.length >= COMPARE_LIMIT;
  const rest = all.filter((f) => !chosen.includes(f.id));
  return (
    <Select
      label={k.add}
      hint={full ? k.full : undefined}
      disabled={full}
      value=""
      onChange={(event) => event.target.value && toggleCompare(event.target.value)}
      options={[{ value: '', label: k.addPlaceholder }, ...rest.map((f) => ({ value: f.id, label: pick(f.name) }))]}
      className="max-w-sm"
    />
  );
}

function Pairs({ all }: { all: Family[] }) {
  const { pick } = useT();
  const k = useText(compareText);
  const pairs = PAIRS.map((ids, i) => ({ ids, hint: k.pairHint[i] ?? '', items: ids.map((id) => all.find((f) => f.id === id)).filter((f): f is Family => Boolean(f)) })).filter((p) => p.items.length === 2);
  return (
    <section aria-labelledby="pairs-title" className="flex flex-col gap-4">
      <h2 id="pairs-title" className="type-heading">{k.pairsTitle}</h2>
      <ul className="grid gap-4 md:grid-cols-3">
        {pairs.map((pair) => (
          <li key={pair.ids.join('-')}>
            <button
              type="button"
              onClick={() => useLists.setState({ compare: [...pair.ids] })}
              className="focus-ring flex min-h-11 w-full flex-col gap-3 rounded-skin border-skin border-line bg-surface p-4 text-left transition motion-strike duration-quick hover:border-accent hover:shadow-2"
            >
              <span className="grid grid-cols-2 gap-2">
                {pair.items.map((f) => (
                  <ImageSlot key={f.id} shape={f.shape} alt="" />
                ))}
              </span>
              <span className="type-title">{k.pairVs(pick(pair.items[0]!.name), pick(pair.items[1]!.name))}</span>
              <span className="type-caption text-muted">{pair.hint}</span>
            </button>
          </li>
        ))}
      </ul>
    </section>
  );
}

function Board({ all, chosen }: { all: Family[]; chosen: Family[] }) {
  const k = useText(compareText);
  const [onlyDiff, setOnlyDiff] = useState(false);
  const rows = useCompareRows(chosen);
  const differing = rows.filter((r) => r.differs).length;
  const shown = onlyDiff ? rows.filter((r) => r.differs) : rows;
  return (
    <div className="flex flex-col gap-6">
      <AgentCompare families={chosen} />
      <div className="flex flex-wrap items-end justify-between gap-4">
        <Picker all={all} chosen={chosen.map((f) => f.id)} />
        <div className="flex flex-col gap-1">
          <Switch label={k.onlyDiff} hint={k.onlyDiffHint(differing)} checked={onlyDiff} onChange={(event) => setOnlyDiff(event.target.checked)} />
        </div>
      </div>
      <CompareTable
        caption={k.caption}
        corner={k.corner}
        differsLabel={k.differs}
        columns={chosen.map((f) => ({ key: f.id, header: <CompareHeader family={f} /> }))}
        rows={shown}
      />
      {onlyDiff && shown.length === 0 ? <p className="text-muted">{k.noDiff}</p> : null}
    </div>
  );
}

function CompareSkeleton() {
  const { t } = useT();
  return (
    <div role="status" aria-label={t.state.loading} className="grid grid-cols-3 gap-4">
      {[0, 1, 2].map((i) => (
        <div key={i} className="flex flex-col gap-3">
          <Skeleton className="aspect-square w-full" />
          <Skeleton className="h-6 w-3/4" />
          <Skeleton className="h-5 w-1/2" />
          <Skeleton className="h-10 w-full" />
        </div>
      ))}
    </div>
  );
}

export function Compare() {
  const { pick } = useT();
  const k = useText(compareText);
  const ids = useLists((s) => s.compare);
  const clearCompare = useLists((s) => s.clearCompare);
  const state = useAsync(() => catalog.families(), []);
  return (
    <div className="flex flex-col gap-8">
      <div className="flex flex-wrap items-end justify-between gap-4">
        <div className="flex flex-col gap-2">
          <h1 className="type-display-lg">{k.title}</h1>
          <p className="type-body-lg text-muted">{k.intro}</p>
        </div>
        {ids.length > 0 ? (
          <Button variant="ghost" onClick={clearCompare}>
            {k.clear}
          </Button>
        ) : null}
      </div>
      <StateView state={state} reload={state.reload} skeleton={<CompareSkeleton />}>
        {(all) => {
          const chosen = ids.map((id) => all.find((f) => f.id === id)).filter((f): f is Family => Boolean(f));
          if (chosen.length === 0) {
            return (
              <div className="flex flex-col gap-8">
                <Empty title={k.emptyTitle} body={k.emptyBody} />
                <Pairs all={all} />
              </div>
            );
          }
          if (chosen.length === 1) {
            return (
              <div className="grid gap-8 md:grid-cols-3">
                <CompareHeader family={chosen[0]!} />
                <div className="flex flex-col gap-4 rounded-skin border-skin border-dashed border-line p-6 md:col-span-2">
                  <h2 className="type-heading">{k.oneTitle}</h2>
                  <p className="text-muted">{k.oneBody(pick(chosen[0]!.name))}</p>
                  <Picker all={all} chosen={ids} />
                </div>
              </div>
            );
          }
          return <Board all={all} chosen={chosen} />;
        }}
      </StateView>
    </div>
  );
}

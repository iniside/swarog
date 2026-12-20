import { useEffect, useMemo, useRef, useState, type FormEvent } from 'react';
import { AgentBlock, Thinking } from '@kovan/ds/components/AgentUI';
import { Button } from '@kovan/ds/components/Button';
import { Badge, Chip } from '@kovan/ds/components/Feedback';
import { Input } from '@kovan/ds/components/Field';
import { SourceCitation } from '@kovan/ds/components/Platform';
import { Icon } from '@kovan/ds/icons';
import { cx } from '@kovan/ds/lib/cx';
import type { Family } from '../../api/contract/catalog';
import { useT, useText } from '../../i18n';
import { agentAskText } from '../../i18n/agentAsk';
import { emit } from '../../state/hood';
import { compareOn, criteria, detectCriterion, type CompareResult, type CriterionId } from './answers';
import { useStream, useThinking } from './useStream';

interface Asked {
  id: number;
  criterion: CriterionId | null;
}

function Table({ result, families }: { result: CompareResult; families: Family[] }) {
  const x = useText(agentAskText);
  const { pick } = useT();
  const label = criteria.find((c) => c.id === result.criterion)!.label;
  return (
    <div className="overflow-x-auto rounded-skin border-skin border-line">
      <table className="w-full border-collapse type-small">
        <caption className="sr-only">{x.tableCaption(pick(label))}</caption>
        <thead>
          <tr className="bg-raised">
            <th scope="col" className="p-3 text-left type-caption text-muted">
              {x.fact}
            </th>
            {families.map((f) => (
              <th key={f.id} scope="col" className="p-3 text-left font-semibold">
                {pick(f.name)}
              </th>
            ))}
          </tr>
        </thead>
        <tbody>
          {result.rows.map((row) => (
            <tr key={row.label.en} className="border-t-hairline border-line">
              <th scope="row" className="p-3 text-left font-normal text-muted">
                {pick(row.label)}
              </th>
              {row.cells.map((cell, i) => (
                <td key={families[i]!.id} className={cx('p-3', i === row.winner && 'bg-raised font-semibold text-accent')}>
                  <span className="inline-flex items-center gap-2">
                    {cell ? pick(cell) : <span className="text-muted">{x.notInData}</span>}
                    {i === row.winner ? (
                      <>
                        <Icon name="check" size="sm" />
                        <span className="sr-only">{x.winner}</span>
                      </>
                    ) : null}
                  </span>
                </td>
              ))}
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}

export function AgentCompare({ families }: { families: Family[] }) {
  const x = useText(agentAskText);
  const { pick } = useT();
  const [draft, setDraft] = useState('');
  const [asked, setAsked] = useState<Asked | null>(null);
  const seq = useRef(0);
  const landed = useRef(-1);

  const thinking = useThinking(asked?.id ?? 'idle', 800);
  const result = useMemo(() => (asked?.criterion && families.length >= 2 ? compareOn(families, asked.criterion) : null), [asked, families]);
  const verdict = result ? pick(result.verdict) : '';
  const { shown, done } = useStream(verdict, Boolean(result) && !thinking);

  useEffect(() => {
    if (!asked || !result || !done || landed.current === asked.id) return;
    landed.current = asked.id;
    emit({
      name: 'agent.compare_built',
      plain: { en: agentAskText.en.hoodCompare, pl: agentAskText.pl.hoodCompare },
      source: 'shop',
      destination: 'swarog',
      path: ['shop', 'swarog'],
      payload: { criterion: result.criterion, family_ids: families.map((f) => f.id), winner: families[result.rows[0]!.winner]?.id ?? null },
      proposed: true,
    });
  }, [asked, result, done, families]);

  const run = (criterion: CriterionId | null) => {
    seq.current += 1;
    setAsked({ id: seq.current, criterion });
  };

  const submit = (event: FormEvent) => {
    event.preventDefault();
    if (!draft.trim()) return;
    run(detectCriterion(draft));
  };

  const list = criteria.map((c) => pick(c.label).toLowerCase()).join(', ');

  return (
    <AgentBlock title={x.compareTitle} badge={<Badge tone="accent">{x.badge}</Badge>}>
      {families.length < 2 ? (
        <p className="text-muted">{x.needTwo}</p>
      ) : (
        <>
          <div role="group" aria-label={x.criteria} className="flex flex-wrap gap-2">
            {criteria.map((c) => (
              <Chip key={c.id} selected={asked?.criterion === c.id} onClick={() => run(c.id)}>
                {pick(c.label)}
              </Chip>
            ))}
          </div>

          <form onSubmit={submit} className="flex flex-col gap-3 sm:flex-row sm:items-end">
            <Input label={x.compareLabel} value={draft} onChange={(e) => setDraft(e.target.value)} placeholder={x.comparePlaceholder} className="flex-1" autoComplete="off" />
            <Button type="submit" variant="secondary" disabled={!draft.trim()}>
              {x.compare}
            </Button>
          </form>

          <div aria-live="polite" className="flex flex-col gap-4">
            {asked && thinking ? <Thinking label={x.thinking} /> : null}
            {asked && !thinking && !asked.criterion ? <p>{x.canCompareOn(list)}</p> : null}
            {result && !thinking ? (
              <>
                <Table result={result} families={families} />
                <div className="flex flex-col gap-1">
                  <h3 className="type-caption uppercase text-muted">{x.verdict}</h3>
                  <p aria-hidden="true" className="type-body-lg">
                    {shown}
                  </p>
                  <p className="sr-only">{done ? verdict : ''}</p>
                </div>
                {done ? (
                  <div className="flex flex-col gap-3">
                    <h3 className="type-caption uppercase text-muted">{x.sources}</h3>
                    <div className="grid gap-3 md:grid-cols-2">
                      {result.sources.map((s) => (
                        <SourceCitation key={`${s.family.en}-${s.source.en}`} source={`${pick(s.family)}, ${pick(s.source)}`} passage={pick(s.passage)} />
                      ))}
                    </div>
                  </div>
                ) : null}
              </>
            ) : null}
          </div>
        </>
      )}
    </AgentBlock>
  );
}

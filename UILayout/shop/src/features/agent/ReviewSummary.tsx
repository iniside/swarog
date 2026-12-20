import { useEffect, useMemo } from 'react';
import { AgentBlock } from '@kovan/ds/components/AgentUI';
import { Badge } from '@kovan/ds/components/Feedback';
import type { Family } from '../../api/contract/catalog';
import { useT, useText } from '../../i18n';
import { agentAskText } from '../../i18n/agentAsk';
import { emit } from '../../state/hood';
import { summarizeReviews, type ReviewPoint } from './answers';
import { chipButton } from './AskAgent';
import type { Cite } from './types';

const short = (s: string) => (s.length > 64 ? `${s.slice(0, 62).trimEnd()}…` : s);

function Points({ title, points, total, empty, onCite }: { title: string; points: ReviewPoint[]; total: number; empty?: string; onCite?: (cite: Cite) => void }) {
  const x = useText(agentAskText);
  const { pick } = useT();
  return (
    <div className="flex flex-col gap-3">
      <h3 className="type-caption uppercase text-muted">{title}</h3>
      {points.length === 0 && empty ? <p className="type-small text-muted">{empty}</p> : null}
      <ul className="flex flex-col gap-4">
        {points.map((point) => (
          <li key={point.theme} className="flex flex-col gap-2">
            <div className="flex flex-wrap items-baseline justify-between gap-2">
              <span className="font-semibold">{pick(point.label)}</span>
              <span className="type-caption text-muted">{x.mention(point.count, total)}</span>
            </div>
            <div className="flex flex-wrap gap-2">
              {point.quotes.map((quote) => (
                <button
                  key={quote.index}
                  type="button"
                  className={chipButton}
                  aria-label={`${x.quote(quote.author)}: ${pick(quote.text)}`}
                  onClick={() => onCite?.({ kind: 'review', index: quote.index })}
                >
                  “{short(pick(quote.text))}”
                </button>
              ))}
            </div>
          </li>
        ))}
      </ul>
    </div>
  );
}

export function ReviewSummary({ family, onCite }: { family: Family; onCite?: (cite: Cite | null) => void }) {
  const x = useText(agentAskText);
  const summary = useMemo(() => summarizeReviews(family), [family]);

  useEffect(() => {
    if (!summary) return;
    emit({
      name: 'agent.review_summary',
      plain: { en: agentAskText.en.hoodSummary, pl: agentAskText.pl.hoodSummary },
      source: 'shop',
      destination: 'swarog',
      path: ['shop', 'swarog'],
      payload: { family_id: family.id, reviews: summary.total, praised: summary.praised.map((p) => p.theme), concerns: summary.concerns.map((p) => p.theme) },
      proposed: true,
    });
  }, [family.id, summary]);

  if (!summary) return null;

  return (
    <AgentBlock title={x.summaryTitle} badge={<Badge tone="accent">{x.badge}</Badge>}>
      <div className="grid gap-6 md:grid-cols-2">
        <Points title={x.praised} points={summary.praised} total={summary.total} onCite={onCite} />
        <Points title={x.concerns} points={summary.concerns} total={summary.total} empty={x.noConcerns} onCite={onCite} />
      </div>
      <p className="type-caption text-muted">{x.generated(summary.total, family.review_count)}</p>
    </AgentBlock>
  );
}

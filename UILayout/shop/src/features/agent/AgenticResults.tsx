import { useEffect, useRef } from 'react';
import { Link } from 'react-router';
import { AgentBlock, Thinking } from '@kovan/ds/components/AgentUI';
import { PassageRow, ReasonCard, RetrievalTrace, ScoreBar } from '@kovan/ds/components/AgentSearch';
import { Button, buttonClass } from '@kovan/ds/components/Button';
import { Badge, Banner, Skeleton, Tag } from '@kovan/ds/components/Feedback';
import { useToast } from '@kovan/ds/components/Overlay';
import { HoodMarker, SourceCitation } from '@kovan/ds/components/Platform';
import { ImageSlot, Price, StockIndicator } from '@kovan/ds/components/Product';
import { Icon } from '@kovan/ds/icons';
import { agentSearch } from '../../api/agent';
import { minPrice, totalStock } from '../../lib/family';
import type { RankedFamily, RetrievedPassage, SearchResult } from '../../api/contract/agent';
import { families } from '../../api/mock/seed/catalog';
import { useT, useText } from '../../i18n';
import { agentSearchText } from '../../i18n/agentSearch';
import { useAsync } from '../../lib/useAsync';
import { useCart } from '../../state/cart';
import { emit } from '../../state/hood';
import { useSettings } from '../../state/settings';
import { usePrice } from '../price';
import { useStock } from '../stock';
import { useThinking } from './useStream';

type X = (typeof agentSearchText)['en'];

export function AgenticResults({ query }: { query: string }) {
  const x = useText(agentSearchText);
  const hood = useSettings((s) => s.hood);
  const state = useAsync(() => agentSearch.search(query), [query]);
  const thinking = useThinking(query, 900);
  const emitted = useRef<string | null>(null);
  const data = state.status === 'ready' ? state.data : undefined;

  useEffect(() => {
    if (!hood || !data || emitted.current === query) return;
    emitted.current = query;
    emitEvents(data, x);
  }, [hood, data, query, x]);

  return (
    <AgentBlock title={x.title} badge={<Badge tone="accent">{x.badge}</Badge>}>
      {state.status === 'loading' || thinking ? (
        <Loading label={x.thinking} />
      ) : state.status === 'error' ? (
        <Banner tone="danger" title={x.errorTitle} action={<Button variant="secondary" size="sm" onClick={state.reload}>{x.retry}</Button>}>
          {x.errorBody}
        </Banner>
      ) : (
        <Results result={state.data} hood={hood} x={x} />
      )}
    </AgentBlock>
  );
}

function emitEvents(data: SearchResult, x: X) {
  emit({
    name: 'rag.query_rewritten',
    plain: x.ev.rewritten,
    source: 'shop',
    destination: 'swarog',
    path: ['shop', 'swarog'],
    payload: { query: data.query, rewritten: data.rewritten.en, terms: data.terms, constraints: data.constraints.map((c) => ({ kind: c.kind, value: c.value })) },
    proposed: true,
  });
  emit({
    name: 'rag.passages_retrieved',
    plain: x.ev.retrieved(data.retrieved.length),
    source: 'shop',
    destination: 'swarog',
    path: ['shop', 'swarog'],
    payload: { count: data.retrieved.length, top: data.retrieved.slice(0, 8).map((r) => ({ id: r.passage.id, kind: r.passage.kind, family_id: r.passage.family_id, score: r.score, terms: r.terms })) },
    proposed: true,
  });
  emit({
    name: 'rag.ranked',
    plain: x.ev.ranked(data.ranked.length),
    source: 'shop',
    destination: 'swarog',
    path: ['shop', 'swarog'],
    payload: { ranking: data.ranked.map((r) => ({ family_id: r.family.id, score: r.score, parts: r.parts })), excluded: data.excluded.map((e) => e.family_id) },
    proposed: true,
  });
}

function Loading({ label }: { label: string }) {
  return (
    <div className="flex flex-col gap-4" aria-busy="true">
      <Thinking label={label} />
      <div className="flex flex-wrap gap-2">
        <Skeleton className="h-8 w-40 rounded-pill" />
        <Skeleton className="h-8 w-28 rounded-pill" />
        <Skeleton className="h-8 w-32 rounded-pill" />
      </div>
      <div className="grid gap-4 lg:grid-cols-2">
        {[0, 1].map((i) => (
          <div key={i} className="flex flex-col gap-4 rounded-skin border-skin border-line p-4 sm:flex-row">
            <Skeleton className="aspect-square w-full sm:w-36" />
            <div className="flex flex-1 flex-col gap-3">
              <Skeleton className="h-6 w-3/4" />
              <Skeleton className="h-4 w-1/3" />
              <Skeleton className="h-16 w-full" />
              <Skeleton className="h-11 w-36" />
            </div>
          </div>
        ))}
      </div>
    </div>
  );
}

function Results({ result, hood, x }: { result: SearchResult; hood: boolean; x: X }) {
  const { pick } = useT();
  const empty = result.ranked.length === 0;
  const scores = new Map(result.retrieved.map((r) => [r.passage.id, r.score]));
  return (
    <div className="flex flex-col gap-6">
      <section aria-label={x.understood} className="flex flex-col gap-3">
        <h3 className="type-caption text-muted">{x.understood}</h3>
        <p className="type-body-lg">{pick(result.rewritten)}</p>
        {result.constraints.length > 0 ? (
          <ul aria-label={x.constraints} className="flex flex-wrap gap-2">
            {result.constraints.map((c) => (
              <li key={`${c.kind}-${c.value}`}>
                <Badge tone={c.kind === 'budget' ? 'accent' : 'neutral'}>{pick(c.label)}</Badge>
              </li>
            ))}
          </ul>
        ) : (
          <p className="type-small text-muted">{x.noConstraints}</p>
        )}
      </section>

      {empty ? (
        <NoMatch text={result.empty ? pick(result.empty) : x.noneBody} x={x} />
      ) : (
        <section aria-label={x.picks(result.ranked.length)} className="flex flex-col gap-3">
          <p aria-live="polite" className="type-small font-semibold">
            {x.picks(result.ranked.length)}
          </p>
          <ol className="grid gap-4 lg:grid-cols-2">
            {result.ranked.map((r, i) => (
              <li key={r.family.id} className="flex">
                <Pick ranked={r} rank={i + 1} hood={hood} scores={scores} x={x} />
              </li>
            ))}
          </ol>
        </section>
      )}

      {result.excluded.length > 0 ? <Excluded result={result} x={x} /> : null}

      {hood ? (
        <HoodMarker on={hood} label="swarog.rag">
          <Trace result={result} x={x} />
        </HoodMarker>
      ) : null}
    </div>
  );
}

function Pick({ ranked, rank, hood, scores, x }: { ranked: RankedFamily; rank: number; hood: boolean; scores: Map<string, number>; x: X }) {
  const { t, pick } = useT();
  const toast = useToast();
  const add = useCart((s) => s.add);
  const stockOf = useStock();
  const priceOf = usePrice();
  const { family } = ranked;
  const name = pick(family.name);
  const cheapest = family.variants.find((v) => v.price === minPrice(family)) ?? family.variants[0]!;
  const many = family.variants.length > 1;
  const view = priceOf(cheapest.price, cheapest.lowest_price);
  const stock = stockOf(totalStock(family));
  const onAdd = () => {
    const res = add(cheapest.product_id, 1);
    if (res.ok) toast({ title: x.added(name), body: x.addedBody, tone: 'success' });
    else if (res.reason === 'source') toast({ title: x.refusedSource, body: x.refusedSourceBody, tone: 'warning' });
    else toast({ title: x.refusedStock, body: x.refusedStockBody, tone: 'warning' });
  };
  return (
    <ReasonCard
      className="w-full"
      rank={rank}
      rankLabel={x.rank(rank)}
      media={<ImageSlot shape={family.shape} alt={name} lit={rank === 1} />}
      title={
        <Link to={`/product/${family.id}`} className="focus-ring rounded-sm hover:text-accent">
          {name}
        </Link>
      }
      price={<Price amount={many ? `${t.product.from} ${view.amount}` : view.amount} reduction={view.reduction} secondary={view.secondary} />}
      stock={
        <HoodMarker on={hood} label="erp.stock">
          <StockIndicator tone={stock.tone} label={stock.label} />
        </HoodMarker>
      }
      reasonLabel={x.why}
      reason={pick(ranked.reason)}
      sources={
        ranked.sources.length > 0 ? (
          <>
            <span className="type-caption text-muted">{x.sources}</span>
            {ranked.sources.map((p) => (
              <SourceCitation
                key={p.id}
                source={`${x.kind[p.kind]} · ${pick(p.source)}`}
                passage={pick(p.text)}
                score={hood ? scores.get(p.id) : undefined}
                scoreLabel={x.score}
              />
            ))}
          </>
        ) : undefined
      }
      actions={
        many ? (
          <Link to={`/product/${family.id}`} className={buttonClass({ variant: 'secondary', size: 'md' })}>
            {x.choose}
          </Link>
        ) : (
          <Button variant="primary" size="md" iconStart={<Icon name="cart" size="sm" />} disabled={totalStock(family) === 0} onClick={onAdd}>
            {x.add}
          </Button>
        )
      }
    />
  );
}

function Excluded({ result, x }: { result: SearchResult; x: X }) {
  const { pick } = useT();
  return (
    <section aria-label={x.excluded} className="flex flex-col gap-2 border-t-hairline border-line pt-4">
      <h3 className="type-body font-semibold">{x.excluded}</h3>
      <p className="type-small text-muted">{x.excludedLead}</p>
      <ul className="flex flex-col gap-1">
        {result.excluded.map((e) => {
          const family = families.find((f) => f.id === e.family_id);
          return (
            <li key={e.family_id} className="flex flex-wrap items-baseline gap-x-2 type-small">
              {family ? (
                <Link to={`/product/${family.id}`} className="focus-ring rounded-sm font-semibold underline decoration-line underline-offset-4 hover:text-accent">
                  {pick(family.name)}
                </Link>
              ) : (
                <span className="font-semibold">{e.family_id}</span>
              )}
              <span className="text-muted">{pick(e.why)}</span>
            </li>
          );
        })}
      </ul>
    </section>
  );
}

function NoMatch({ text, x }: { text: string; x: X }) {
  return (
    <section aria-label={x.noneTitle} className="flex flex-col gap-4 rounded-skin border-skin border-dashed border-line p-6">
      <h3 className="type-heading">{x.noneTitle}</h3>
      <p className="max-w-prose text-muted">{text}</p>
      <div className="flex flex-col gap-2">
        <span className="type-small font-semibold">{x.tryInstead}</span>
        <ul className="flex flex-wrap gap-2">
          {x.suggestions.map((s) => (
            <li key={s}>
              <Link to={`/search?q=${encodeURIComponent(s)}`} className="focus-ring inline-flex min-h-11 items-center rounded-pill border-skin border-line px-4 type-small hover:border-accent">
                {s}
              </Link>
            </li>
          ))}
        </ul>
      </div>
      <Link to="/products" className={buttonClass({ variant: 'ghost', size: 'md', className: 'self-start' })}>
        {x.browse}
      </Link>
    </section>
  );
}

function Trace({ result, x }: { result: SearchResult; x: X }) {
  const { pick } = useT();
  const top: RetrievedPassage[] = result.retrieved.slice(0, 8);
  const productName = (id: string) => {
    const f = families.find((fam) => fam.id === id);
    return f ? pick(f.name) : id;
  };
  return (
    <RetrievalTrace
      title={x.trace}
      lead={x.traceLead}
      steps={[
        {
          title: x.step1,
          body: (
            <dl className="grid gap-x-4 gap-y-1 type-small sm:grid-cols-4">
              <dt className="text-muted">{x.original}</dt>
              <dd className="type-mono sm:col-span-3">{result.query || '—'}</dd>
              <dt className="text-muted">{x.rewritten}</dt>
              <dd className="sm:col-span-3">{pick(result.rewritten)}</dd>
              <dt className="text-muted">{x.terms}</dt>
              <dd className="flex flex-wrap gap-1 sm:col-span-3">
                {result.terms.length > 0 ? result.terms.map((term) => <Tag key={term}>{term}</Tag>) : '—'}
              </dd>
            </dl>
          ),
        },
        {
          title: x.step2(top.length, result.retrieved.length),
          body:
            top.length > 0 ? (
              <ul className="flex flex-col">
                {top.map((r) => (
                  <PassageRow
                    key={r.passage.id}
                    kind={x.kind[r.passage.kind]}
                    product={productName(r.passage.family_id)}
                    text={pick(r.passage.text)}
                    terms={r.terms}
                    score={r.score}
                    scoreLabel={x.score}
                  />
                ))}
              </ul>
            ) : (
              <p className="type-small text-muted">{x.noPassages}</p>
            ),
        },
        {
          title: x.step3,
          body:
            result.ranked.length > 0 ? (
              <ol className="flex flex-col gap-4">
                {result.ranked.map((r, i) => (
                  <li key={r.family.id} className="flex flex-col gap-1">
                    <span className="type-small font-semibold">
                      {i + 1}. {pick(r.family.name)}
                    </span>
                    <ScoreBar label={x.total} value={r.score} strong />
                    <ScoreBar label={x.parts.relevance} value={r.parts.relevance} />
                    <ScoreBar label={x.parts.fit} value={r.parts.fit} />
                    <ScoreBar label={x.parts.rating} value={r.parts.rating} />
                    <ScoreBar label={x.parts.price} value={r.parts.price} />
                  </li>
                ))}
              </ol>
            ) : (
              <p className="type-small text-muted">{x.noneTitle}</p>
            ),
        },
      ]}
    />
  );
}

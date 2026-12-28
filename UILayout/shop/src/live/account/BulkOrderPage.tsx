/** Ordering for the company chosen in the header from a pasted list of codes and quantities. */
import { useEffect, useRef, useState } from 'react';
import { Link } from 'react-router';
import { LineIssue, Panel, SkuPasteBox } from '@kovan/ds/components/Business';
import { Button } from '@kovan/ds/components/Button';
import { Banner } from '@kovan/ds/components/Feedback';
import type { Tone } from '@kovan/ds/components/Feedback';
import { Select } from '@kovan/ds/components/Field';
import { DataTable } from '@kovan/ds/components/Structure';
import type { Column } from '@kovan/ds/components/Structure';
import { Empty } from '../../app/StateView';
import { useI18n, useText } from '../../i18n/core';
import { itemOf, MAX_LIST_LINES } from '../bulkList';
import type { CheckedLine, LineState } from '../bulkList';
import { bulkText } from '../bulkText';
import { codeOf, MAX_LINES } from '../cart';
import type { CodeMatch, CodeProduct } from '../catalog';
import type { Company } from '../company';
import { Problem, useNetGross } from '../CompanyParts';
import { COMPANY_OVER_LIMIT } from '../companyPrices';
import { companyText } from '../companyText';
import { localized } from '../family';
import { useBulkList } from '../useBulkList';
import { lineDetail, lineName } from '../useCartRows';
import { ForBuyers } from './ForBuyers';

type Bulk = ReturnType<typeof useBulkList>;

export function BulkOrderPage() {
  const x = useText(bulkText);
  return (
    <ForBuyers title={x.title} lead={x.lead}>
      {(company) => <BulkOrder company={company} />}
    </ForBuyers>
  );
}

function BulkOrder({ company }: { company: Company }) {
  const x = useText(bulkText);
  const wordsOf = useStateWords();
  const bulk = useBulkList(company.id);
  const [outcome, setOutcome] = useState<ReturnType<Bulk['add']>>();
  const told = useRef<HTMLDivElement>(null);
  const { text, list, checked, lookup } = bulk;
  useEffect(() => {
    if (outcome) told.current?.focus();
  }, [outcome]);

  const stuck = lookup !== 'going';
  const marks: { tone: Tone; label: string }[] = [];
  for (const { at, state } of checked) {
    const { tone, title } = wordsOf(state, stuck);
    marks[at] = { tone, label: title };
  }
  const write = (next: string) => {
    setOutcome(undefined);
    bulk.write(next);
  };
  const again = () => {
    told.current?.focus();
    bulk.again();
  };
  return (
    <>
      <div className="grid gap-6 xl:grid-cols-5">
        <div className="flex min-w-0 flex-col items-start gap-3 xl:col-span-3">
          <SkuPasteBox className="w-full" label={x.label} hint={x.hint} value={text} onChange={write} marks={marks} placeholder={x.placeholder} />
          {list.heading !== undefined && <p className="break-all type-small text-muted">{x.heading(list.heading)}</p>}
          {list.over > 0 && <p className="type-small text-warning">{x.over(MAX_LIST_LINES, list.over)}</p>}
          <p className="type-small text-muted">{x.cartTakes(MAX_LINES)}</p>
          <Button
            variant="ghost"
            size="sm"
            disabled={text === ''}
            onClick={() => {
              told.current?.focus();
              write('');
            }}
          >
            {x.clear}
          </Button>
        </div>
        <div ref={told} tabIndex={-1} className="focus-ring flex min-w-0 flex-col gap-4 rounded-skin xl:col-span-2">
          {outcome && (
            <Banner
              tone={outcome.refused > 0 ? 'warning' : 'success'}
              title={outcome.added > 0 ? x.added(outcome.added) : x.addedNone}
              action={
                <Link to="/cart" className="focus-ring inline-flex min-h-11 items-center rounded-sm type-small font-semibold underline hover:text-accent">
                  {x.seeCart}
                </Link>
              }
            >
              {outcome.refused > 0 ? x.refused(outcome.refused) : list.lines.length > 0 && x.left}
            </Banner>
          )}
          {lookup === 'failed' && (
            <Banner tone="danger" title={x.failed} action={<Button variant="secondary" onClick={again}>{x.retry}</Button>}>
              {x.failedBody}
            </Banner>
          )}
          {lookup === 'unsupported' && (
            <Banner tone="warning" title={x.unsupported} action={<Button variant="secondary" onClick={again}>{x.retry}</Button>}>
              {x.unsupportedBody}
            </Banner>
          )}
          <Summary bulk={bulk} again={again} add={() => setOutcome(bulk.add())} />
        </div>
      </div>
      {checked.length === 0 ? <Empty title={x.empty} body={x.emptyBody} /> : <Lines bulk={bulk} stuck={stuck} />}
    </>
  );
}

function Summary({ bulk, again, add }: { bulk: Bulk; again: () => void; add: () => void }) {
  const x = useText(bulkText);
  const y = useText(companyText);
  const { lang, moneyIn } = useI18n();
  const { checked, asking, ready, quote, lookup } = bulk;
  const bad = checked.filter(({ state }) => !['asking', 'ready', 'merged'].includes(state.kind)).length;
  const { price, obstacle, problem } = quote ?? {};
  const net = price?.company?.net;
  const money = (minor: number) => moneyIn(minor, price!.currency);
  const limit = obstacle?.limit;
  const inWay = checked.flatMap(({ state }) => (state.kind === 'ready' && obstacle?.productIds.includes(state.product.productId) ? [lineName(itemOf(state.product), lang)] : []));
  return (
    <Panel title={x.summary}>
      <p role="status" className="flex flex-col type-small">
        {asking && lookup === 'going' && <span className="text-muted">{x.asking}</span>}
        <span className={ready > 0 ? 'text-success' : 'text-muted'}>{x.readyLines(ready)}</span>
        {bad > 0 && <span className="text-warning">{x.badLines(bad)}</span>}
      </p>
      {ready > 0 && !asking && !quote && <p className="type-small text-muted">{x.counting}</p>}
      {problem && <Problem problem={problem} retry={again} />}
      {price && (
        <>
          <dl className="flex flex-col gap-2 border-t border-line pt-3 tabular-nums">
            {net !== undefined && (
              <div className="flex justify-between gap-4">
                <dt className="text-muted">{y.sumNet}</dt>
                <dd className="font-semibold">{money(net)}</dd>
              </div>
            )}
            <div className="flex justify-between gap-4">
              <dt className="text-muted">{y.sumGross}</dt>
              <dd>{money(price.productsTotal)}</dd>
            </div>
          </dl>
          <p className="type-small text-muted">{x.alone}</p>
        </>
      )}
      {price && obstacle && (
        <Banner tone="warning" title={obstacle.reason === COMPANY_OVER_LIMIT ? x.overLimit : x.obstacle}>
          {obstacle.reason !== COMPANY_OVER_LIMIT
            ? inWay.length > 0
              ? y.obstacleLines(inWay.join('; '))
              : y.obstacleOther
            : limit
              ? [y.limitIs(moneyIn(limit.amount, limit.currency)), limit.currency !== price.currency ? y.otherCurrency(price.currency) : net !== undefined && x.comesTo(money(net))].filter(Boolean).join(' ')
              : y.refused.company_over_limit}
        </Banner>
      )}
      <Button block disabled={!bulk.addable} onClick={add}>
        {x.add(ready)}
      </Button>
    </Panel>
  );
}

function Lines({ bulk, stuck }: { bulk: Bulk; stuck: boolean }) {
  const x = useText(bulkText);
  const { lang } = useI18n();
  const wordsOf = useStateWords();
  const { checked, matches, quote, choose } = bulk;
  const amounts = quote?.price?.company?.lines;
  const both = useNetGross(quote?.price?.currency);
  const amountsOf = ({ state }: CheckedLine) => (state.kind === 'ready' ? amounts?.[state.product.productId] : undefined);
  const columns: Column<CheckedLine>[] = [
    { key: 'line', header: x.line, align: 'right', cell: ({ at }) => <span className="text-muted">{at + 1}</span> },
    { key: 'code', header: x.code, cell: ({ code }) => <span className="break-all type-mono">{code || '—'}</span> },
    { key: 'quantity', header: x.quantity, align: 'right', cell: ({ quantity, typed }) => quantity ?? (typed || '—') },
    {
      key: 'product',
      header: x.product,
      cell: ({ state }) => {
        if (!('product' in state)) return '—';
        const item = itemOf(state.product);
        return (
          <span className="flex flex-col">
            <Link to={`/product/${encodeURIComponent(item.productId)}`} className="focus-ring w-fit rounded-sm font-semibold underline hover:text-accent">
              {localized(item.names, lang, item.name)}
            </Link>
            <span className="text-muted">{lineDetail(item, lang)}</span>
          </span>
        );
      },
    },
    {
      key: 'each',
      header: x.each,
      align: 'right',
      cell: (line) => {
        const amount = amountsOf(line);
        return amount ? both(amount.net, amount.price) : '—';
      },
    },
    {
      key: 'total',
      header: x.total,
      align: 'right',
      cell: (line) => {
        const amount = amountsOf(line);
        return amount ? <span className="font-semibold">{both(amount.netTotal, amount.total)}</span> : '—';
      },
    },
    {
      key: 'state',
      header: x.state,
      cell: (line) => {
        const { state, code, quantity } = line;
        const { tone, title, hint } = wordsOf(state, stuck);
        const match = matches.get(codeOf(code));
        const several = match !== undefined && match.products.length > 0 && (match.products.length > 1 || match.more);
        // The line it is added to has the choice when that has the same code.
        const repeats = state.kind === 'merged' && codeOf(checked.find(({ at }) => at === state.into)!.code) === codeOf(code);
        return (
          <div className="flex min-w-64 flex-col gap-2">
            <LineIssue tone={tone} title={title}>
              {state.kind === 'ready' && state.quantity !== quantity ? x.together(state.quantity) : hint}
            </LineIssue>
            {several && !repeats && quantity !== undefined && <Choice code={code} match={match} chosen={'product' in state ? state.product.productId : ''} choose={(id) => choose(code, id)} />}
          </div>
        );
      },
    },
  ];
  return <DataTable columns={columns} rows={checked} rowKey={({ at }) => String(at)} caption={x.caption} />;
}

function Choice({ code, match, chosen, choose }: { code: string; match: CodeMatch; chosen: string; choose: (productId: string) => void }) {
  const x = useText(bulkText);
  const { lang } = useI18n();
  const named = (one: CodeProduct) => `${one.code} · ${lineName(itemOf(one), lang)}`;
  const alike = (one: CodeProduct) => match.products.filter((other) => named(other) === named(one)).length > 1;
  return (
    <Select
      label={x.choose(code)}
      hint={match.more ? x.choiceMore : undefined}
      value={chosen}
      onChange={(event) => choose(event.target.value)}
      options={[...(chosen === '' ? [{ value: '', label: x.chooseNone, disabled: true }] : []), ...match.products.map((one) => ({ value: one.productId, label: alike(one) ? `${named(one)} (${one.source})` : named(one) }))]}
    />
  );
}

/** `stuck`: the codes that were not looked up are not being looked up now. */
function useStateWords() {
  const x = useText(bulkText);
  return (state: LineState, stuck: boolean): { tone: Tone; title: string; hint?: string } => {
    switch (state.kind) {
      case 'asking':
        return { tone: 'neutral', title: stuck ? x.notChecked : x.asking };
      case 'ready':
        return { tone: 'success', title: x.ready };
      case 'merged':
        return { tone: 'neutral', title: x.merged(state.into + 1), hint: x.mergedHint };
      case 'unknown':
        return { tone: 'danger', title: x.unknown, hint: x.unknownHint };
      case 'noQuantity':
        return { tone: 'danger', title: x.noQuantity, hint: x.noQuantityHint };
      case 'wrongQuantity':
        return { tone: 'danger', title: x.wrongQuantity(state.typed), hint: x.wrongQuantityHint };
      case 'short':
        return { tone: 'warning', title: state.held > 0 ? x.shortHeld(state.left, state.held) : x.short(state.left), hint: [x.asked(state.quantity), state.held > 0 && state.left > 0 && x.held(state.held)].filter(Boolean).join(' ') };
      case 'soldOut':
        return { tone: 'danger', title: x.soldOut };
      case 'choice':
        return { tone: 'warning', title: x.choice };
      case 'noVat':
        return { tone: 'danger', title: x.noVat, hint: x.noVatHint };
      case 'apart':
        return state.by === 'source' ? { tone: 'warning', title: x.source, hint: x.sourceHint[state.from] } : { tone: 'warning', title: x.currency(state.product.currency), hint: x.currencyHint[state.from](state.held ?? '') };
      case 'noLine':
        return { tone: 'warning', title: x.noLine, hint: x.noLineHint(state.most) };
      case 'tooMany':
        return { tone: 'warning', title: x.tooMany(state.left), hint: [x.tooManyHint(state.most), state.held > 0 && x.held(state.held)].filter(Boolean).join(' ') };
    }
  };
}

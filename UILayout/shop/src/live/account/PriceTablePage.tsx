/** All products with their codes, stock and the prices of the company chosen in the header. */
import { useRef, useState } from 'react';
import { Link, useSearchParams } from 'react-router';
import { Button } from '@kovan/ds/components/Button';
import { Checkbox, Switch } from '@kovan/ds/components/Choice';
import { Badge, Banner, Skeleton } from '@kovan/ds/components/Feedback';
import { Select } from '@kovan/ds/components/Field';
import { DataTable } from '@kovan/ds/components/Structure';
import type { Column } from '@kovan/ds/components/Structure';
import { Empty } from '../../app/StateView';
import { DidYouMean, LoadMore } from '../../features/browse/PlainFilters';
import { useI18n, useText } from '../../i18n/core';
import { useAsync } from '../../lib/useAsync';
import type { Company } from '../company';
import { Problem } from '../CompanyParts';
import type { Break } from '../companyPrices';
import { companyText } from '../companyText';
import { categoryValue, useGroups } from '../ListingFilters';
import { findByCode, priceRows } from '../priceTable';
import type { PriceRow } from '../priceTable';
import { priceTableText } from '../priceTableText';
import { hasFilters, readQuestion, unfiltered, writeQuestion } from '../question';
import type { Question } from '../question';
import { SearchBox } from '../SearchBox';
import { liveText } from '../text';
import { useCompanyPrices } from '../useCompanyPrices';
import { useListing } from '../useListing';
import { ForBuyers } from './ForBuyers';
import { useAccount } from './session';

export function PriceTablePage() {
  const x = useText(priceTableText);
  return (
    <ForBuyers title={x.title} lead={x.lead}>
      {(company) => <PriceTable company={company} />}
    </ForBuyers>
  );
}

function PriceTable({ company }: { company: Company }) {
  const x = useText(priceTableText);
  const c = useText(companyText);
  const live = useText(liveText);
  const { t, lang } = useI18n();
  const { userId } = useAccount();
  const [params, setParams] = useSearchParams();
  const [gross, setGross] = useState(false);
  const table = useRef<HTMLDivElement>(null);
  // Of what the shop's list can be asked this page asks these; anything else in the address is ignored.
  const { query, category, stock } = readQuestion(params);
  const question: Question = { query, category, stock, axes: [] };
  const search = writeQuestion(question).toString();
  const { status, shown, more, loadMore, retry } = useListing(search);
  const lookup = useAsync(() => findByCode(query), [query]);
  const found = lookup.status === 'ready' && lookup.data.query === query ? lookup.data : undefined;
  const { categories } = useGroups({ question, facets: shown?.facets });
  const rows = priceRows(found?.products ?? [], shown?.cards ?? [], lang);
  const prices = useCompanyPrices(company.id, userId, rows.map((row) => row.productId));

  const ask = (next: Question) => setParams(writeQuestion(next));
  const settled = status === 'ready' && lookup.status !== 'loading';
  const none = settled && rows.length === 0 && shown!.cursor === '';
  return (
    <>
      <SearchBox label={x.searchLabel} placeholder={x.searchPlaceholder} />
      <div className="flex flex-wrap items-end gap-x-6 gap-y-3">
        <Select
          label={x.category}
          className="w-full sm:w-64"
          value={category ? categoryValue(category) : ''}
          onChange={(event) => {
            const chosen = categories.find(({ value }) => value === event.target.value);
            ask({ ...question, category: chosen && { source: chosen.source, reference: chosen.reference } });
          }}
          options={[{ value: '', label: x.allCategories }, ...categories.map(({ value, name }) => ({ value, label: name }))]}
        />
        <Checkbox label={t.list.stock} checked={stock} onChange={(event) => ask({ ...question, stock: event.target.checked })} />
        <Switch label={x.gross} checked={gross} onChange={(event) => setGross(event.target.checked)} />
      </div>
      <p className="type-small text-muted">{c.breaksBody}</p>
      {prices.problem && (
        <Problem
          problem={prices.problem}
          retry={() => {
            table.current?.focus();
            prices.again();
          }}
        />
      )}
      {status === 'error' && (
        <Banner tone="danger" title={live.updateFailed} action={<Button variant="secondary" onClick={retry}>{t.state.retry}</Button>}>
          {shown ? live.olderShown : t.state.errorBody}
        </Banner>
      )}
      {lookup.status === 'error' && (
        <Banner tone="warning" title={x.codeFailed} action={<Button variant="secondary" onClick={lookup.reload}>{t.state.retry}</Button>}>
          {x.codeFailedBody}
        </Banner>
      )}
      <p role="status" aria-live="polite" className="type-small text-muted">
        {!settled && status !== 'error' ? t.state.loading : prices.loading ? x.pricesLoading : x.rows(rows.length)}
      </p>
      {found?.more && <p className="type-small text-warning">{x.codeMore}</p>}
      {none ? (
        <Empty
          title={t.list.emptyTitle}
          body={t.list.emptyBody}
          action={
            <div className="flex flex-col items-center gap-4">
              {shown!.suggestion ? <DidYouMean query={shown!.suggestion} to={`?${writeQuestion(unfiltered({ ...question, query: shown!.suggestion }))}`} /> : null}
              {(query !== '' || hasFilters(question)) && (
                <Button variant="primary" onClick={() => ask(hasFilters(question) ? unfiltered(question) : { ...question, query: '' })}>
                  {hasFilters(question) ? t.list.clear : live.clearSearch}
                </Button>
              )}
            </div>
          }
        />
      ) : (
        <div ref={table} tabIndex={-1} aria-busy={status === 'loading'} className={`focus-ring flex flex-col gap-6 rounded-skin ${status === 'loading' && shown ? 'opacity-60' : ''}`}>
          {rows.length > 0 ? <Rows rows={rows} company={company} prices={prices} gross={gross} /> : status === 'loading' && <Skeleton className="h-64 w-full" />}
          {more === 'error' && (
            <Banner tone="danger" title={live.moreFailed} action={<Button variant="secondary" onClick={loadMore}>{t.state.retry}</Button>}>
              {t.state.errorBody}
            </Banner>
          )}
          {shown?.cursor && status === 'ready' && more !== 'error' ? <LoadMore shown={x.rows(rows.length)} busy={more === 'loading'} onMore={loadMore} /> : null}
        </div>
      )}
    </>
  );
}

function Rows({ rows, company, prices, gross }: { rows: PriceRow[]; company: Company; prices: ReturnType<typeof useCompanyPrices>; gross: boolean }) {
  const x = useText(priceTableText);
  const c = useText(companyText);
  const live = useText(liveText);
  const { moneyIn } = useI18n();
  // An amount without a known net one is told gross, and named so.
  const amount = ({ price, net }: Break, currency: string) => (gross || net === undefined ? c.gross(moneyIn(price, currency)) : c.net(moneyIn(net, currency)));
  const columns: Column<PriceRow>[] = [
    {
      key: 'code',
      header: x.code,
      cell: ({ code, byCode }) => (
        <span className="flex flex-col items-start gap-1">
          {code !== undefined && <span className="break-all type-mono">{code}</span>}
          {byCode && <Badge>{x.byCode}</Badge>}
        </span>
      ),
    },
    {
      key: 'product',
      header: x.product,
      cell: ({ productId, name }) => (
        <Link to={`/product/${encodeURIComponent(productId)}`} className="focus-ring rounded-sm font-semibold underline hover:text-accent">
          {name}
        </Link>
      ),
    },
    { key: 'options', header: x.options, cell: ({ options }) => <span className="text-muted">{options || live.noValue}</span> },
    { key: 'stock', header: x.stock, align: 'right', cell: ({ available }) => (available > 0 ? available : <span className="text-danger">{x.soldOut}</span>) },
    {
      key: 'price',
      header: x.price,
      align: 'right',
      cell: ({ productId }) => {
        const price = prices.known.get(productId);
        if (!price) return <span className="text-muted">{prices.known.has(productId) || prices.problem ? x.noPrice : x.waiting}</span>;
        const first = price.breaks[0]!;
        return (
          <span className="flex flex-col items-end gap-1">
            <span className="font-semibold">{amount(first, price.currency)}</span>
            {first.net === undefined && <span className="type-caption text-warning">{x.noVat}</span>}
          </span>
        );
      },
    },
    {
      key: 'breaks',
      header: x.breaks,
      align: 'right',
      cell: ({ productId }) => {
        const price = prices.known.get(productId);
        return (
          <ul className="flex flex-col gap-1">
            {price?.breaks.slice(1).map((one) => (
              <li key={one.least}>{`${c.from(one.least)}: ${amount(one, price.currency)}`}</li>
            ))}
          </ul>
        );
      },
    },
  ];
  return <DataTable columns={columns} rows={rows} rowKey={(row) => row.productId} caption={x.caption(company.name)} />;
}

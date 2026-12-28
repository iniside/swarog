/** All products with their codes, stock and the prices of the company chosen in the header. */
import { useEffect, useRef, useState } from 'react';
import { Link, useSearchParams } from 'react-router';
import { Button } from '@kovan/ds/components/Button';
import { Checkbox, Switch } from '@kovan/ds/components/Choice';
import { Badge, Banner, Skeleton } from '@kovan/ds/components/Feedback';
import { Input, Select } from '@kovan/ds/components/Field';
import { DataTable } from '@kovan/ds/components/Structure';
import type { Column } from '@kovan/ds/components/Structure';
import { Empty } from '../../app/StateView';
import { DidYouMean, LoadMore } from '../../features/browse/PlainFilters';
import { useI18n, useText } from '../../i18n/core';
import { useAsync } from '../../lib/useAsync';
import { MAX_LINES, MAX_QUANTITY } from '../cart';
import { cartText } from '../cartText';
import type { Company } from '../company';
import { Problem } from '../CompanyParts';
import type { Break } from '../companyPrices';
import { companyText } from '../companyText';
import { categoryValue, useGroups } from '../ListingFilters';
import { useHolder } from '../ownHold';
import { breakAt, findByCode, listWithOwnHold, piecesOf, priceRows } from '../priceTable';
import type { PriceRow, Why } from '../priceTable';
import { priceTableText } from '../priceTableText';
import { hasFilters, readQuestion, unfiltered, writeQuestion } from '../question';
import type { Question } from '../question';
import { SearchBox } from '../SearchBox';
import { liveText } from '../text';
import { useCompanyPrices } from '../useCompanyPrices';
import { useListing } from '../useListing';
import { useTableOrder } from '../useTableOrder';
import type { TableOrder } from '../useTableOrder';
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
  const holder = useHolder();
  const { status, shown, more, loadMore, retry } = useListing(search, listWithOwnHold, holder);
  const lookup = useAsync(() => findByCode(query), [query, holder]);
  const found = lookup.status === 'ready' && lookup.data.query === query ? lookup.data : undefined;
  const { categories } = useGroups({ question, facets: shown?.facets });
  const rows = priceRows(found?.products ?? [], shown?.cards ?? [], lang);
  const order = useTableOrder();
  // With those chosen before a search: their prices may not have come yet.
  const prices = useCompanyPrices(company.id, userId, [...rows.map((row) => row.productId), ...order.chosen.keys()]);

  const ask = (next: Question) => setParams(writeQuestion(next));
  const settled = status === 'ready' && lookup.status !== 'loading';
  /** Runs what a button does that goes away with it, and keeps the focus on the page. */
  const fromTable = (act: () => void) => () => {
    table.current?.focus();
    act();
  };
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
      {prices.problem && <Problem problem={prices.problem} retry={fromTable(prices.again)} />}
      {status === 'error' && (
        <Banner tone="danger" title={live.updateFailed} action={<Button variant="secondary" onClick={fromTable(retry)}>{t.state.retry}</Button>}>
          {shown ? live.olderShown : t.state.errorBody}
        </Banner>
      )}
      {lookup.status === 'error' && (
        <Banner tone="warning" title={x.codeFailed} action={<Button variant="secondary" onClick={fromTable(lookup.reload)}>{t.state.retry}</Button>}>
          {x.codeFailedBody}
        </Banner>
      )}
      <p role="status" aria-live="polite" className="type-small text-muted">
        {!settled && status !== 'error' ? t.state.loading : prices.loading ? x.pricesLoading : x.rows(rows.length)}
      </p>
      {found?.more && <p className="type-small text-warning">{x.codeMore}</p>}
      <Outcome order={order} />
      {/* The scroll margin keeps what gets the focus above the bar that sticks to the bottom. */}
      <div ref={table} tabIndex={-1} aria-busy={status === 'loading'} className={`focus-ring flex flex-col gap-6 rounded-skin **:scroll-mb-40 ${status === 'loading' && shown ? 'opacity-60' : ''}`}>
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
          <>
            {rows.length > 0 ? <Rows rows={rows} company={company} prices={prices} gross={gross} order={order} /> : status === 'loading' && <Skeleton className="h-64 w-full" />}
            {more === 'error' && (
              <Banner tone="danger" title={live.moreFailed} action={<Button variant="secondary" onClick={fromTable(loadMore)}>{t.state.retry}</Button>}>
                {t.state.errorBody}
              </Banner>
            )}
            {shown?.cursor && status === 'ready' && more !== 'error' ? <LoadMore shown={x.rows(rows.length)} busy={more === 'loading'} onMore={loadMore} /> : null}
          </>
        )}
      </div>
      <OrderBar order={order} rows={rows} add={() => order.add(rows, prices.known)} clear={fromTable(order.clear)} />
    </>
  );
}

/** Why a quantity did not go into the cart, in words. */
function useWhy() {
  const x = useText(priceTableText);
  const cart = useText(cartText);
  return (why: Why, { item }: PriceRow): string => {
    switch (why.kind) {
      case 'stock':
        return x.short(why.left, why.held);
      case 'pieces':
        return x.tooMany(MAX_QUANTITY, why.left);
      case 'lines':
        return cart.tooManyLines(MAX_LINES);
      case 'currency':
        return cart.otherCurrency(why.held, item.currency);
      case 'source':
        return cart.otherSource;
      default:
        return x.why[why.kind];
    }
  };
}

const nameOf = ({ code, name, options }: PriceRow) => [code, name, options].filter(Boolean).join(' · ');

/** What the last adding did. It takes the focus, and stays until the next one. */
function Outcome({ order: { outcome } }: { order: TableOrder }) {
  const x = useText(priceTableText);
  const { seeCart } = useText(cartText);
  const words = useWhy();
  const told = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (outcome) told.current?.focus();
  }, [outcome]);
  if (!outcome) return null;
  const { added, refused } = outcome;
  return (
    <div ref={told} tabIndex={-1} className="focus-ring rounded-skin">
      <Banner
        tone={refused.length > 0 ? 'warning' : 'success'}
        title={added > 0 ? x.added(added) : x.addedNone}
        action={
          <Link to="/cart" className="focus-ring inline-flex min-h-11 items-center rounded-sm type-small font-semibold underline hover:text-accent">
            {seeCart}
          </Link>
        }
      >
        {refused.length > 0 && (
          <>
            <p>{x.refused(refused.length)}</p>
            <ul className="flex flex-col gap-1 pt-2">
              {refused.map(({ row, why }) => (
                <li key={row.productId} className="break-words">{`${nameOf(row)}: ${words(why, row)}`}</li>
              ))}
            </ul>
          </>
        )}
      </Banner>
    </div>
  );
}

/** How many products have a quantity, those the table does not show now too, and what can be done with them. */
function OrderBar({ order: { chosen }, rows, add, clear }: { order: TableOrder; rows: PriceRow[]; add: () => void; clear: () => void }) {
  const x = useText(priceTableText);
  const shown = new Set(rows.map((row) => row.productId));
  const away = [...chosen.keys()].filter((id) => !shown.has(id)).length;
  return (
    <div className="sticky bottom-0 z-sticky flex flex-wrap items-center justify-between gap-3 rounded-skin border-skin border-line bg-raised p-4">
      <p role="status" className="type-small">
        {[x.chosen(chosen.size), away > 0 && x.away(away)].filter(Boolean).join(' ')}
      </p>
      <div className="flex flex-wrap gap-2">
        <Button variant="ghost" disabled={chosen.size === 0} onClick={clear}>
          {x.clear}
        </Button>
        <Button disabled={chosen.size === 0} onClick={add}>
          {x.add}
        </Button>
      </div>
    </div>
  );
}

interface RowsProps {
  rows: PriceRow[];
  company: Company;
  prices: ReturnType<typeof useCompanyPrices>;
  gross: boolean;
  order: TableOrder;
}

function Rows({ rows, company, prices, gross, order }: RowsProps) {
  const x = useText(priceTableText);
  const c = useText(companyText);
  const live = useText(liveText);
  const words = useWhy();
  const { moneyIn } = useI18n();
  // An amount without a known net one is told gross, and named so.
  const amount = ({ price, net }: Break, currency: string) => (gross || net === undefined ? c.gross(moneyIn(price, currency)) : c.net(moneyIn(net, currency)));
  const columns: Column<PriceRow>[] = [
    {
      key: 'code',
      header: x.code,
      cell: ({ code, byCode }) => (
        <span className="flex min-w-36 flex-col items-start gap-1">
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
        if (!price) return <span className="text-muted">{prices.awaits(productId) ? x.waiting : x.noPrice}</span>;
        const paid = breakAt(price, piecesOf(order.chosen.get(productId)?.typed ?? '') ?? 1);
        return (
          <span className="flex flex-col items-end gap-1">
            <span className="font-semibold">{amount(paid, price.currency)}</span>
            {paid.least > 1 && <span className="type-caption text-accent">{c.from(paid.least)}</span>}
            {paid.net === undefined && <span className="type-caption text-warning">{x.noVat}</span>}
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
    {
      key: 'quantity',
      header: x.quantity,
      cell: (row) => {
        const typed = order.chosen.get(row.productId)?.typed ?? '';
        const price = prices.known.get(row.productId);
        // What is typed can always be seen and taken away.
        if (typed === '' && (row.available <= 0 || (price && price.breaks[0]!.net === undefined))) return null;
        const why = order.whyOf(row.productId);
        return (
          <Input
            label={x.quantityOf(nameOf(row))}
            hideLabel
            className="w-32"
            inputMode="numeric"
            autoComplete="off"
            value={typed}
            error={why && words(why, row)}
            onChange={(event) => order.type(row, event.target.value)}
          />
        );
      },
    },
  ];
  return <DataTable columns={columns} rows={rows} rowKey={(row) => row.productId} caption={x.caption(company.name)} />;
}

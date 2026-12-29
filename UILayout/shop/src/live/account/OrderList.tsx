/** What a list read page by page looks like: orders, the customer's own or those of a company, and points. */
import { useEffect, useRef } from 'react';
import type { ReactNode } from 'react';
import { Button } from '@kovan/ds/components/Button';
import { Banner, Skeleton } from '@kovan/ds/components/Feedback';
import type { Tone } from '@kovan/ds/components/Feedback';
import { useI18n, useText } from '../../i18n/core';
import { orderText } from '../orderText';
import type { LiveOrder } from '../orders';
import type { OrderPages } from '../useOrderPages';

/** How many of an order's products a row names. */
const LINES = 2;

/** The rows with "show more". Rows whose reading again failed stay, told as maybe old. `failed` is the title when the first page was not read, `moreFailed` when a later one was not, `empty` what stands for no rows. */
export function OrderList<T extends { id: string }>({ pages, label, failed, moreFailed, empty, row }: { pages: OrderPages<T>; label: string; failed: string; moreFailed?: string; empty: ReactNode; row: (order: T) => ReactNode }) {
  const x = useText(orderText);
  const { t } = useI18n();
  const { shown, more, loadMore, retry } = pages;
  const list = useRef<HTMLUListElement>(null);
  /** How many rows there were when more were last asked for. */
  const askedAt = useRef<number>(undefined);

  // The last page takes the button away: the focus it had goes to the first row it brought.
  useEffect(() => {
    if (askedAt.current === undefined || !shown || shown.next) return;
    const rows = list.current?.children;
    if (rows && (document.activeElement === null || document.activeElement === document.body)) {
      const first = rows[Math.min(askedAt.current, rows.length - 1)] as HTMLElement | undefined;
      (first?.querySelector('a') ?? first)?.focus();
    }
    askedAt.current = undefined;
  }, [shown]);

  if (!shown) {
    return pages.failed ? (
      <div role="alert">
        <Banner tone="danger" title={failed} action={<Button variant="secondary" onClick={retry}>{t.state.retry}</Button>}>
          {t.state.errorBody}
        </Banner>
      </div>
    ) : (
      <Skeleton className="h-40 w-full" label={t.state.loading} />
    );
  }
  const stale = pages.failed && <Banner tone="warning" title={x.stale} action={<Button variant="secondary" onClick={retry}>{t.state.retry}</Button>} />;
  if (shown.orders.length === 0 && !shown.next) {
    return (
      <>
        {stale}
        {empty}
      </>
    );
  }
  return (
    <>
      {stale}
      <ul ref={list} aria-label={label} className="flex flex-col gap-4">
        {shown.orders.map((order) => (
          <li key={order.id} tabIndex={-1} className="focus-ring rounded-skin">
            {row(order)}
          </li>
        ))}
      </ul>
      {more === 'error' && (
        <div role="alert">
          <Banner tone="danger" title={moreFailed ?? x.showMoreFailed}>
            {t.state.errorBody}
          </Banner>
        </div>
      )}
      {shown.next && (
        <Button
          variant="secondary"
          className="self-center"
          loading={more === 'loading'}
          onClick={() => {
            askedAt.current = shown.orders.length;
            loadMore();
          }}
        >
          {x.showMore}
        </Button>
      )}
    </>
  );
}

export function orderTone(order: Pick<LiveOrder, 'state' | 'payable' | 'refunding' | 'charging'>, late: boolean): Tone {
  if (order.refunding || order.charging) return 'info';
  if (order.payable || late) return 'warning';
  if (order.state === 'paid' || order.state === 'fulfilled') return 'success';
  return order.state === 'chargeback' ? 'danger' : 'neutral';
}

/** The first products of an order and how many more there are. */
export function ProductNames({ lines }: { lines: LiveOrder['lines'] }) {
  const x = useText(orderText);
  // A line split by a set is one product here.
  const products = new Map<string, { title: string; quantity: number }>();
  lines.forEach((line, at) => {
    const key = line.productId ?? String(at);
    products.set(key, { title: line.title, quantity: (products.get(key)?.quantity ?? 0) + line.quantity });
  });
  const rest = products.size - LINES;
  return (
    <>
      <ul className="flex flex-col gap-1">
        {[...products].slice(0, LINES).map(([key, line]) => (
          <li key={key} className="break-words">
            {line.title} × {line.quantity}
          </li>
        ))}
      </ul>
      {rest > 0 && <p className="type-small text-muted">{x.moreLines(rest)}</p>}
    </>
  );
}

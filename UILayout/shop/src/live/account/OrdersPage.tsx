import { useEffect, useRef } from 'react';
import { Link } from 'react-router';
import { Button, buttonClass } from '@kovan/ds/components/Button';
import { Badge, Banner, Skeleton } from '@kovan/ds/components/Feedback';
import type { Tone } from '@kovan/ds/components/Feedback';
import { OrderCard } from '@kovan/ds/components/Orders';
import { Empty } from '../../app/StateView';
import { useI18n, useText } from '../../i18n/core';
import { companyText } from '../companyText';
import { mayStillBePaid } from '../checkout/settle';
import { orderText, stateName } from '../orderText';
import type { LiveOrder } from '../orders';
import { setText } from '../setText';
import { useMyOrders } from '../useMyOrders';
import { useAccount } from './session';

/** How many of an order's products a row names. */
const LINES = 2;

export function OrdersPage() {
  const x = useText(orderText);
  const { t } = useI18n();
  const { userId } = useAccount();
  const { shown, failed, more, loadMore, retry } = useMyOrders(userId);
  const list = useRef<HTMLUListElement>(null);
  /** How many rows there were when more were last asked for. */
  const askedAt = useRef<number>(undefined);

  // The last page takes the button away: the focus it had goes to the first row it brought.
  useEffect(() => {
    if (askedAt.current === undefined || !shown || shown.next) return;
    const rows = list.current?.children;
    if (rows && (document.activeElement === null || document.activeElement === document.body)) {
      rows[Math.min(askedAt.current, rows.length - 1)]?.querySelector('a')?.focus();
    }
    askedAt.current = undefined;
  }, [shown]);

  return (
    <>
      <div className="flex flex-col gap-2">
        <h1 className="type-display-lg">{x.mine}</h1>
        <p className="text-muted">{x.mineLead}</p>
      </div>
      {!shown ? (
        failed ? (
          <div role="alert">
            <Banner tone="danger" title={x.listFailed} action={<Button variant="secondary" onClick={retry}>{t.state.retry}</Button>}>
              {t.state.errorBody}
            </Banner>
          </div>
        ) : (
          <Skeleton className="h-40 w-full" label={t.state.loading} />
        )
      ) : shown.orders.length === 0 && !shown.next ? (
        <Empty title={x.emptyTitle} body={x.emptyBody} action={<Link to="/products" className={buttonClass({ variant: 'primary' })}>{x.shop}</Link>} />
      ) : (
        <>
          <ul ref={list} aria-label={x.listLabel} className="flex flex-col gap-4">
            {shown.orders.map((order) => (
              <li key={order.id}>
                <Row order={order} />
              </li>
            ))}
          </ul>
          {more === 'error' && (
            <div role="alert">
              <Banner tone="danger" title={x.showMoreFailed}>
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
      )}
    </>
  );
}

function tone(order: LiveOrder, late: boolean): Tone {
  if (order.refunding) return 'info';
  if (order.payable || late) return 'warning';
  if (order.state === 'paid' || order.state === 'fulfilled') return 'success';
  return order.state === 'chargeback' ? 'danger' : 'neutral';
}

function Row({ order }: { order: LiveOrder }) {
  const x = useText(orderText);
  const { moneyIn, date } = useI18n();
  const s = useText(setText);
  const y = useText(companyText);
  // A line split by a set is one product here.
  const products = new Map<string, { title: string; quantity: number }>();
  order.lines.forEach((line, at) => {
    const key = line.productId ?? String(at);
    products.set(key, { title: line.title, quantity: (products.get(key)?.quantity ?? 0) + line.quantity });
  });
  const rest = products.size - LINES;
  const bySets = (order.sets ?? []).reduce((sum, set) => sum + set.takenOff, 0);
  const late = mayStillBePaid(order);
  return (
    <OrderCard
      title={
        <Link to={`/orders/${encodeURIComponent(order.id)}`} className="focus-ring inline-flex min-h-11 items-center break-all rounded-sm underline hover:text-accent">
          {x.title(order.number ?? order.id)}
        </Link>
      }
      date={order.createdAt === undefined ? '' : x.placed(date(order.createdAt))}
      pills={<Badge tone={tone(order, late)}>{stateName(x, order, late)}</Badge>}
      thumbnails={
        <div className="flex min-w-0 flex-col gap-1">
          <ul className="flex flex-col gap-1">
            {[...products].slice(0, LINES).map(([key, line]) => (
              <li key={key} className="break-words">
                {line.title} × {line.quantity}
              </li>
            ))}
          </ul>
          {rest > 0 && <p className="type-small text-muted">{x.moreLines(rest)}</p>}
          {order.company && <p className="break-words type-small">{y.listFor(order.company.name)}</p>}
          {bySets > 0 && <p className="type-small">{s.taken(moneyIn(bySets, order.currency))}</p>}
          {order.code && <p className="type-small">{x.codeTaken(order.code.code, moneyIn(order.code.takenOff, order.currency))}</p>}
          {order.refundedInParts !== undefined && <p className="type-small font-semibold">{x.refundedPart(moneyIn(order.refundedInParts, order.currency))}</p>}
          {order.payableUntil && <p className="type-small font-semibold">{x.payUntil(date(Date.parse(order.payableUntil)))}</p>}
        </div>
      }
      total={order.company ? y.gross(moneyIn(order.total, order.currency)) : moneyIn(order.total, order.currency)}
    />
  );
}

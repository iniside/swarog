import { useMemo, useState } from 'react';
import { Link } from 'react-router';
import { Button, buttonClass } from '@kovan/ds/components/Button';
import { Chip, Skeleton } from '@kovan/ds/components/Feedback';
import { OrderCard } from '@kovan/ds/components/Orders';
import { HoodMarker } from '@kovan/ds/components/Platform';
import { Icon } from '@kovan/ds/icons';
import type { Order, OrderState } from '../../api/contract/orders';
import { orders, useOrderStore } from '../../api/orders';
import { Empty, StateView } from '../../app/StateView';
import { OrderPills, OrderTags, OrderThumbs, useReorder } from '../../features/orders/OrderBits';
import { useAsync } from '../../lib/useAsync';
import { useSession } from '../../state/session';
import { useSettings } from '../../state/settings';
import { useT, useText } from '../../i18n';
import { ordersText } from '../../i18n/orders';

const FILTERS: OrderState[] = ['pending', 'paid', 'fulfilled', 'refunded', 'chargeback', 'cancelled'];

function HistorySkeleton({ label }: { label: string }) {
  return (
    <div role="status" aria-label={label} className="flex flex-col gap-4">
      {[0, 1, 2].map((i) => (
        <div key={i} className="flex flex-col gap-4 rounded-skin border-skin border-line p-5">
          <div className="flex justify-between gap-4">
            <Skeleton className="h-6 w-40" />
            <Skeleton className="h-6 w-28" />
          </div>
          <div className="flex gap-2">
            <Skeleton className="size-12" />
            <Skeleton className="size-12" />
            <Skeleton className="size-12" />
          </div>
          <Skeleton className="h-10 w-48" />
        </div>
      ))}
    </div>
  );
}

function OrderList({ list }: { list: Order[] }) {
  const tx = useText(ordersText);
  const { money, date } = useT();
  const hood = useSettings((s) => s.hood);
  const reorder = useReorder();
  const [filter, setFilter] = useState<OrderState | 'all'>('all');
  const counts = useMemo(() => {
    const c: Partial<Record<OrderState, number>> = {};
    for (const o of list) c[o.state] = (c[o.state] ?? 0) + 1;
    return c;
  }, [list]);

  if (list.length === 0) {
    return <Empty title={tx.emptyTitle} body={tx.emptyBody} action={<Link to="/products" className={buttonClass({ variant: 'primary' })}>{tx.emptyAction}</Link>} />;
  }

  const shown = filter === 'all' ? list : list.filter((o) => o.state === filter);

  return (
    <div className="flex flex-col gap-6">
      <div role="group" aria-label={tx.filterLabel} className="flex flex-wrap gap-2">
        <Chip selected={filter === 'all'} aria-pressed={filter === 'all'} onClick={() => setFilter('all')}>
          {tx.all} ({list.length})
        </Chip>
        {FILTERS.map((state) => (
          <Chip key={state} selected={filter === state} aria-pressed={filter === state} onClick={() => setFilter(state)}>
            {tx.state[state]} ({counts[state] ?? 0})
          </Chip>
        ))}
      </div>
      {shown.length === 0 ? (
        <Empty
          title={tx.filterEmptyTitle}
          body={tx.filterEmptyBody(filter === 'all' ? tx.all : tx.state[filter])}
          action={<Button variant="secondary" onClick={() => setFilter('all')}>{tx.showAll}</Button>}
        />
      ) : (
        <ul aria-live="polite" className="flex flex-col gap-4">
          {shown.map((order) => (
            <li key={order.id}>
              <HoodMarker on={hood} label="erp.sale_order">
                <OrderCard
                  title={
                    <Link to={`/account/orders/${order.id}`} className="focus-ring rounded-sm hover:text-accent">
                      {tx.orderNo(order.number)}
                    </Link>
                  }
                  date={date(order.placed_at)}
                  pills={<OrderPills order={order} />}
                  thumbnails={<OrderThumbs order={order} />}
                  tag={<OrderTags order={order} />}
                  total={money(order.totals.amount_due)}
                  actions={
                    <>
                      <Link to={`/account/orders/${order.id}`} aria-label={tx.detailsFor(order.number)} className={buttonClass({ variant: 'secondary', size: 'sm' })}>
                        {tx.details}
                      </Link>
                      <Button variant="ghost" size="sm" iconStart={<Icon name="undo" size="sm" />} aria-label={tx.reorderFor(order.number)} onClick={() => reorder(order)}>
                        {tx.reorder}
                      </Button>
                    </>
                  }
                />
              </HoodMarker>
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}

export function OrderHistory() {
  const tx = useText(ordersText);
  const customer = useSession((s) => s.customer);
  const store = useOrderStore((s) => s.orders);
  const state = useAsync(() => (customer ? orders.list(customer.id) : Promise.resolve([])), [customer?.id, store.length]);
  const live = (list: Order[]) => list.map((o) => store.find((s) => s.id === o.id) ?? o);

  return (
    <div className="flex flex-col gap-8">
      <header className="flex flex-col gap-2">
        <h1 className="type-display-lg">{tx.historyTitle}</h1>
        <p className="max-w-prose text-muted">{tx.historyLead}</p>
      </header>
      {customer ? (
        <StateView state={state} reload={state.reload} skeleton={<HistorySkeleton label={tx.loading} />}>
          {(list) => <OrderList list={live(list)} />}
        </StateView>
      ) : (
        <Empty title={tx.signedOutTitle} body={tx.signedOutBody} action={<Link to="/signin" className={buttonClass({ variant: 'primary' })}>{tx.signIn}</Link>} />
      )}
    </div>
  );
}

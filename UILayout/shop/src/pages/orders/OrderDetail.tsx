import { Link, useParams } from 'react-router';
import { Button, buttonClass } from '@kovan/ds/components/Button';
import { Skeleton } from '@kovan/ds/components/Feedback';
import { useToast } from '@kovan/ds/components/Overlay';
import { HoodMarker } from '@kovan/ds/components/Platform';
import { Icon } from '@kovan/ds/icons';
import type { Order } from '../../api/contract/orders';
import { ApiError } from '../../api/error';
import { orders, useOrderStore } from '../../api/orders';
import { Empty, StateView } from '../../app/StateView';
import { OrderExplain } from '../../features/agent/OrderExplain';
import { IssueBlock } from '../../features/orders/IssueBlock';
import { OrderPills, OrderTags, useReorder } from '../../features/orders/OrderBits';
import { OrderAddress, OrderHistoryList, OrderLines, OrderTotals } from '../../features/orders/OrderFacts';
import { Tracking } from '../../features/orders/Tracking';
import { useAsync } from '../../lib/useAsync';
import { advanceOrder } from '../../state/checkout';
import { useSettings } from '../../state/settings';
import { useT, useText } from '../../i18n';
import { ordersText } from '../../i18n/orders';

function DetailSkeleton({ label }: { label: string }) {
  return (
    <div role="status" aria-label={label} className="flex flex-col gap-6">
      <Skeleton className="h-10 w-72" />
      <Skeleton className="h-6 w-48" />
      <Skeleton className="h-32 w-full" />
      <div className="grid gap-6 lg:grid-cols-3">
        <Skeleton className="h-64 w-full lg:col-span-2" />
        <Skeleton className="h-64 w-full" />
      </div>
    </div>
  );
}

function Detail({ order }: { order: Order }) {
  const tx = useText(ordersText);
  const { date } = useT();
  const hood = useSettings((s) => s.hood);
  const toast = useToast();
  const reorder = useReorder();
  const canAdvance = hood && (order.state === 'paid' || order.state === 'fulfilled') && (order.shipment.state === 'awaiting' || order.shipment.state === 'shipped') && order.shipment.parcel !== 'returning' && order.shipment.parcel !== 'returned';

  const advance = () => {
    const next = advanceOrder(order.id);
    toast({ title: next ? tx.advanced : tx.advanceNone, tone: next ? 'success' : 'neutral' });
  };

  return (
    <div className="flex flex-col gap-8">
      <Link to="/account/orders" className="focus-ring inline-flex min-h-11 items-center gap-2 self-start rounded-sm type-small text-muted hover:text-accent">
        <Icon name="undo" size="sm" />
        {tx.back}
      </Link>
      <HoodMarker on={hood} label="erp.sale_order">
        <header className="flex flex-col gap-3">
          <h1 className="type-display-lg">{tx.orderNo(order.number)}</h1>
          <div className="flex flex-wrap items-center gap-2">
            <OrderPills order={order} />
            <OrderTags order={order} />
          </div>
          <p className="type-small text-muted">
            {tx.placedOn(date(order.placed_at))}
            {order.erp_ref ? (
              <>
                {' · '}
                {tx.erpRef}: <span className="type-mono">{order.erp_ref}</span>
              </>
            ) : null}
          </p>
        </header>
      </HoodMarker>

      <OrderExplain order_id={order.id} />
      <IssueBlock order={order} />

      <section aria-label={tx.actions} className="flex flex-wrap gap-3">
        <Button variant="primary" iconStart={<Icon name="cart" size="sm" />} onClick={() => reorder(order)}>
          {tx.reorder}
        </Button>
        {order.shipment.state === 'delivered' && !order.return_id ? (
          <Link to={`/account/orders/${order.id}/return`} className={buttonClass({ variant: 'secondary' })}>
            {tx.returnItems}
          </Link>
        ) : null}
        {order.return_id ? (
          <Link to={`/account/returns/${order.return_id}`} className={buttonClass({ variant: 'secondary' })}>
            {tx.returnOpen}
          </Link>
        ) : null}
        {order.company_id ? (
          <Link to="/b2b/invoices" className={buttonClass({ variant: 'ghost' })}>
            <Icon name="invoice" size="sm" />
            {tx.invoice}
          </Link>
        ) : null}
        {canAdvance ? (
          <Button variant="ghost" size="sm" iconStart={<Icon name="play" size="sm" />} onClick={advance}>
            {tx.advance}
          </Button>
        ) : null}
      </section>

      <Tracking order={order} />

      <div className="grid gap-6 lg:grid-cols-3">
        <div className="lg:col-span-2">
          <OrderLines order={order} />
        </div>
        <OrderTotals order={order} />
      </div>
      <OrderAddress order={order} />
      <OrderHistoryList order={order} />
    </div>
  );
}

export function OrderDetail() {
  const { id = '' } = useParams();
  const tx = useText(ordersText);
  const state = useAsync(() => orders.get(id), [id]);
  const live = useOrderStore((s) => s.orders.find((o) => o.id === id));

  if (state.status === 'error' && state.error instanceof ApiError && state.error.kind === 'NotFound') {
    return (
      <Empty
        title={tx.notFoundTitle}
        body={tx.notFoundBody}
        action={<Link to="/account/orders" className={buttonClass({ variant: 'primary' })}>{tx.toOrders}</Link>}
      />
    );
  }

  return (
    <StateView state={state} reload={state.reload} skeleton={<DetailSkeleton label={tx.loading} />}>
      {(order) => <Detail order={live ?? order} />}
    </StateView>
  );
}

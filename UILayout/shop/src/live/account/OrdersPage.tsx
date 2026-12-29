import { useCallback } from 'react';
import { Link } from 'react-router';
import { buttonClass } from '@kovan/ds/components/Button';
import { Badge } from '@kovan/ds/components/Feedback';
import { OrderCard } from '@kovan/ds/components/Orders';
import { Empty } from '../../app/StateView';
import { useI18n, useText } from '../../i18n/core';
import { ofSubscription, subscribingText } from '../../i18n/subscribing';
import { companyText } from '../companyText';
import { extrasText } from '../extrasText';
import { localized } from '../family';
import { mayStillBePaid } from '../checkout/settle';
import { orderText, stateName } from '../orderText';
import { listOrders } from '../orders';
import type { LiveOrder } from '../orders';
import { setText } from '../setText';
import { useOrderPages } from '../useOrderPages';
import { OrderList, orderTone, ProductNames } from './OrderList';
import { useAccount } from './session';

export function OrdersPage() {
  const x = useText(orderText);
  const { userId } = useAccount();
  const pages = useOrderPages(useCallback((cursor: string) => listOrders(cursor, userId), [userId]));
  return (
    <>
      <div className="flex flex-col gap-2">
        <h1 className="type-display-lg">{x.mine}</h1>
        <p className="text-muted">{x.mineLead}</p>
      </div>
      <OrderList
        pages={pages}
        label={x.listLabel}
        failed={x.listFailed}
        empty={<Empty title={x.emptyTitle} body={x.emptyBody} action={<Link to="/products" className={buttonClass({ variant: 'primary' })}>{x.shop}</Link>} />}
        row={(order) => <Row order={order} />}
      />
    </>
  );
}

function Row({ order }: { order: LiveOrder }) {
  const x = useText(orderText);
  const { lang, moneyIn, date } = useI18n();
  const s = useText(setText);
  const y = useText(companyText);
  const b = useText(subscribingText);
  const bySets = (order.sets ?? []).reduce((sum, set) => sum + set.takenOff, 0);
  const late = mayStillBePaid(order);
  const e = useText(extrasText);
  const extras = new Map<string, number>();
  for (const line of order.lines) {
    for (const { key, names } of line.extras ?? []) {
      const name = localized(names, lang, key);
      extras.set(name, (extras.get(name) ?? 0) + line.quantity);
    }
  }
  return (
    <OrderCard
      title={
        <Link to={`/orders/${encodeURIComponent(order.id)}`} className="focus-ring inline-flex min-h-11 items-center break-all rounded-sm underline hover:text-accent">
          {x.title(order.number ?? order.id)}
        </Link>
      }
      date={order.createdAt === undefined ? '' : x.placed(date(order.createdAt))}
      pills={<Badge tone={orderTone(order, late)}>{stateName(x, order, late)}</Badge>}
      thumbnails={
        <div className="flex min-w-0 flex-col gap-1">
          <ProductNames lines={order.lines} />
          {extras.size > 0 && <p className="break-words type-small">{e.inOrder([...extras].map(([name, count]) => `${name} × ${count}`).join(', '), order.extrasTotal ? moneyIn(order.extrasTotal, order.currency) : e.costsNothing)}</p>}
          {order.subscription && <p className="type-small">{ofSubscription(b, order.subscription.percent)}</p>}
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

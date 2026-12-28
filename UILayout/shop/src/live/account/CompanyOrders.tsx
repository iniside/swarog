/** The orders of a company, for its managers and accountants: the list on the company page. */
import { useCallback, useState } from 'react';
import { Link } from 'react-router';
import { Button } from '@kovan/ds/components/Button';
import { Badge, Banner } from '@kovan/ds/components/Feedback';
import { OrderCard } from '@kovan/ds/components/Orders';
import { Empty } from '../../app/StateView';
import { useI18n, useText } from '../../i18n/core';
import { listCompanyOrders, ordersProblem } from '../companyOrders';
import type { CompanyOrder, OrdersProblem } from '../companyOrders';
import { companyOrdersText } from '../companyOrdersText';
import { companyText } from '../companyText';
import { loadMemberships } from '../memberships';
import type { Membership } from '../memberships';
import { orderText, stateName } from '../orderText';
import { labelsOf } from '../people';
import type { PeopleRead } from '../people';
import { peopleText } from '../peopleText';
import { useOrderPages } from '../useOrderPages';
import { OrderList, orderTone, ProductNames } from './OrderList';
import { useAccount } from './session';

/** What to call an account, by the list of people; only a list read just now tells that somebody has left. */
export function useNameOf({ read, people }: PeopleRead) {
  const x = useText(companyOrdersText);
  const { unnamed } = useText(peopleText);
  const { userId } = useAccount();
  const labels = labelsOf(people, unnamed);
  return (id: string) => {
    const label = labels.get(id);
    if (label !== undefined) return id === userId ? `${label} (${x.you})` : label;
    return read === 'loading' ? undefined : read === 'ready' ? x.former : x.unread;
  };
}

/** Who made an order. */
export function useMaker(people: PeopleRead) {
  const x = useText(companyOrdersText);
  const nameOf = useNameOf(people);
  return (order: CompanyOrder) => {
    const name = nameOf(order.userId);
    return name === undefined ? undefined : x.by(name);
  };
}

export function CompanyOrderState({ state }: { state: CompanyOrder['state'] }) {
  const x = useText(orderText);
  const order = { state, payable: state === 'pending', refunding: false };
  return <Badge tone={orderTone(order, false)}>{stateName(x, order, false)}</Badge>;
}

/** `at` is told where the list stands, for a way to it. */
export function CompanyOrders({ company, people, at }: { company: Membership; people: PeopleRead; at: (section: HTMLElement | null) => void }) {
  const x = useText(companyOrdersText);
  const { userId } = useAccount();
  const makerOf = useMaker(people);
  const [problem, setProblem] = useState<OrdersProblem>();
  const load = useCallback(
    async (cursor: string) => {
      try {
        const page = await listCompanyOrders(company.id, cursor, userId);
        setProblem(undefined);
        return page;
      } catch (error) {
        const why = ordersProblem(error);
        setProblem(why);
        if (why === 'shut') void loadMemberships();
        throw error;
      }
    },
    [company.id, userId],
  );
  const pages = useOrderPages(load);
  if (problem === 'absent' && !pages.shown) return null;
  return (
    <section ref={at} tabIndex={-1} aria-label={x.orders} className="focus-ring flex flex-col gap-4 rounded-skin">
      <div className="flex flex-col gap-1">
        <h2 className="type-heading">{x.orders}</h2>
        <p className="text-muted">{x.lead}</p>
      </div>
      {problem === 'shut' ? (
        <Banner tone="warning" title={x.shut} action={<Button variant="secondary" onClick={pages.retry}>{x.retry}</Button>}>
          {x.shutBody}
        </Banner>
      ) : (
        <OrderList pages={pages} label={x.orders} failed={x.listFailed} empty={<Empty title={x.empty} body={x.emptyBody} />} row={(order) => <Row order={order} companyId={company.id} maker={makerOf(order)} />} />
      )}
    </section>
  );
}

function Row({ order, companyId, maker }: { order: CompanyOrder; companyId: string; maker?: string }) {
  const x = useText(orderText);
  const y = useText(companyText);
  const { moneyIn, date } = useI18n();
  const money = (minor: number) => moneyIn(minor, order.currency);
  return (
    <OrderCard
      title={
        <Link to={`/account/company/${encodeURIComponent(companyId)}/orders/${encodeURIComponent(order.id)}`} className="focus-ring inline-flex min-h-11 items-center break-all rounded-sm underline hover:text-accent">
          {x.title(order.number ?? order.id)}
        </Link>
      }
      date={order.createdAt === undefined ? '' : x.placed(date(order.createdAt))}
      pills={<CompanyOrderState state={order.state} />}
      thumbnails={
        <div className="flex min-w-0 flex-col gap-1">
          <ProductNames lines={order.lines} />
          {maker && <p className="break-words type-small">{maker}</p>}
          {order.refunded !== undefined && <p className="type-small font-semibold">{x.refundedPart(money(order.refunded))}</p>}
        </div>
      }
      total={[order.net !== undefined && y.net(money(order.net)), y.gross(money(order.total))].filter(Boolean).join(' · ')}
    />
  );
}

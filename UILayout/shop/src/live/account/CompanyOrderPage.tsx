/** One order of a company, for its managers and accountants, whoever made it. */
import { useEffect } from 'react';
import { Link, useParams } from 'react-router';
import { Button, buttonClass } from '@kovan/ds/components/Button';
import { OrderSummary } from '@kovan/ds/components/Commerce';
import { Banner, Skeleton } from '@kovan/ds/components/Feedback';
import { useI18n, useText } from '../../i18n/core';
import { useAsync } from '../../lib/useAsync';
import { checkoutText } from '../checkout/text';
import { getCompanyOrder, ordersProblem } from '../companyOrders';
import type { CompanyOrder } from '../companyOrders';
import { companyOrdersText } from '../companyOrdersText';
import { useNetGross } from '../CompanyParts';
import { companyText } from '../companyText';
import { companyPage, loadMemberships, oversees, useMemberships } from '../memberships';
import type { Membership } from '../memberships';
import { orderText } from '../orderText';
import { usePeople } from '../people';
import { CompanyOrderState, useMaker } from './CompanyOrders';
import { useAccount } from './session';

export function CompanyOrderPage() {
  const x = useText(companyOrdersText);
  const { companyId = '', id = '' } = useParams();
  const { items, read } = useMemberships();
  const company = items.find((one) => one.id === companyId && oversees(one.role));
  if (company) return <Order key={`${companyId} ${id}`} company={company} id={id} />;
  if (read === 'idle' || read === 'loading') return <Skeleton className="h-64 w-full" label={x.loading} />;
  if (read === 'failed') return <Failed retry={() => void loadMemberships()} />;
  return <None companyId={companyId} />;
}

function Failed({ retry }: { retry: () => void }) {
  const x = useText(companyOrdersText);
  return (
    <Banner tone="danger" title={x.failed} action={<Button variant="secondary" onClick={retry}>{x.retry}</Button>}>
      {x.failedBody}
    </Banner>
  );
}

function Back({ companyId }: { companyId: string }) {
  const x = useText(companyOrdersText);
  return (
    <Link to={companyPage(companyId)} className={buttonClass({ variant: 'secondary', className: 'self-start' })}>
      {x.back}
    </Link>
  );
}

function None({ companyId }: { companyId: string }) {
  const x = useText(companyOrdersText);
  return (
    <>
      <h1 className="type-display-lg">{x.none}</h1>
      <p>{x.noneBody}</p>
      <Back companyId={companyId} />
    </>
  );
}

function Order({ company, id }: { company: Membership; id: string }) {
  const x = useText(companyOrdersText);
  const { userId } = useAccount();
  const read = useAsync(() => getCompanyOrder(company.id, id, userId), [company.id, id, userId]);
  const people = usePeople(company.id, userId, company.role);
  const maker = useMaker(people);
  const problem = read.status === 'error' ? ordersProblem(read.error) : undefined;
  useEffect(() => {
    if (problem === 'shut') void loadMemberships();
  }, [problem]);
  if (read.status === 'loading') return <Skeleton className="h-64 w-full" label={x.loading} />;
  if (read.status === 'ready') return <Shown order={read.data} company={company} maker={maker(read.data)} />;
  if (problem === 'failed') return <Failed retry={read.reload} />;
  if (problem === 'absent') return <None companyId={company.id} />;
  return (
    <Banner tone="warning" title={x.shut} action={<Button variant="secondary" onClick={read.reload}>{x.retry}</Button>}>
      {x.shutBody}
    </Banner>
  );
}

function Shown({ order, company, maker }: { order: CompanyOrder; company: Membership; maker?: string }) {
  const x = useText(companyOrdersText);
  const o = useText(orderText);
  const c = useText(checkoutText);
  const y = useText(companyText);
  const { moneyIn, date } = useI18n();
  const both = useNetGross(order.currency);
  const money = (minor: number) => moneyIn(minor, order.currency);
  return (
    <>
      <h1 className="break-words type-display-lg">{o.title(order.number ?? order.id)}</h1>
      <div className="flex flex-col items-start gap-2">
        <CompanyOrderState state={order.state} />
        <p>{y.listFor(company.name)}</p>
        {maker && <p className="break-words">{maker}</p>}
        {order.createdAt !== undefined && <p>{o.placed(date(order.createdAt))}</p>}
        <p className="type-small text-muted">{x.notShown}</p>
      </div>
      <section aria-label={o.products} className="flex flex-col gap-3 border-t border-line pt-4">
        <h2 className="type-title">{o.products}</h2>
        <ul className="flex flex-col gap-2">
          {order.lines.map((line, at) => (
            <li key={at} className="flex justify-between gap-4">
              <span className="flex flex-col">
                <span>
                  {line.title} × {line.quantity}
                </span>
                <span className="type-small text-muted">{y.each(both(line.net, line.unitPrice))}</span>
              </span>
              <span className="tabular-nums">{both(line.netTotal, line.unitPrice * line.quantity)}</span>
            </li>
          ))}
        </ul>
      </section>
      <OrderSummary
        title={o.summary}
        rows={[
          { label: y.sumGross, value: money(order.productsTotal) },
          ...(order.delivery !== undefined ? [{ label: o.delivery, value: order.delivery === 0 ? o.free : both(order.deliveryNet, order.delivery) }] : []),
          ...(order.net !== undefined ? [{ label: y.netTotal, value: money(order.net) }] : []),
        ]}
        totalLabel={x.total}
        total={money(order.total)}
        totalNote={order.vat === undefined ? undefined : c.vatIncluded(money(order.vat))}
      />
      {order.refunded !== undefined && <p className="font-semibold">{o.refundedPart(money(order.refunded))}</p>}
      <Back companyId={company.id} />
    </>
  );
}

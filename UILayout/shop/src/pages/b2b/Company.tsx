import { Link } from 'react-router';
import { buttonClass } from '@kovan/ds/components/Button';
import { CompanyCard, CreditMeter, FactList, Panel, StatTile } from '@kovan/ds/components/Business';
import { Badge, Skeleton } from '@kovan/ds/components/Feedback';
import { HoodMarker } from '@kovan/ds/components/Platform';
import { approvalTotal, b2b, creditUsed, invoiceStatus, invoiceTotals, useB2b } from '../../api/b2b';
import type { Company as CompanyData } from '../../api/contract/b2b';
import { StateView } from '../../app/StateView';
import { moreText } from '../../features/b2b/moreText';
import { b2bText } from '../../i18n/b2b';
import { useText, useT } from '../../i18n';
import { useAsync } from '../../lib/useAsync';
import { useSettings } from '../../state/settings';

const linkClass = 'focus-ring inline-flex min-h-11 items-center self-start rounded-sm py-2 type-small font-semibold text-accent hover:underline';

function CompanySkeleton() {
  const { t } = useT();
  return (
    <div role="status" aria-label={t.state.loading} className="grid gap-6 lg:grid-cols-3">
      <Skeleton className="h-64 w-full lg:col-span-2" />
      <Skeleton className="h-64 w-full" />
      <Skeleton className="h-48 w-full" />
      <Skeleton className="h-48 w-full" />
      <Skeleton className="h-48 w-full" />
    </div>
  );
}

function Overview({ company }: { company: CompanyData }) {
  const text = useText(b2bText);
  const x = text.company;
  const more = useText(moreText).company;
  const { pick, money, date } = useT();
  const hood = useSettings((s) => s.hood);
  const invoices = useB2b((s) => s.invoices);
  const approvals = useB2b((s) => s.approvals);

  const used = creditUsed(invoices);
  const open = invoices.filter((i) => invoiceStatus(i) !== 'paid');
  const overdue = open.filter((i) => invoiceStatus(i) === 'overdue').length;
  const openTotal = open.reduce((s, i) => s + invoiceTotals(i).gross, 0);
  const pending = approvals.filter((a) => a.status === 'pending');
  const pendingTotal = pending.reduce((s, a) => s + approvalTotal(a), 0);

  return (
    <div className="grid gap-6 lg:grid-cols-3">
      <div className="lg:col-span-2">
        <CompanyCard
          name={company.name}
          legal={company.legal_form}
          badge={<Badge tone="accent">{text.netBadge}</Badge>}
          facts={[
            { label: x.nip, value: <span className="tabular-nums">{company.nip}</span> },
            { label: x.regon, value: <span className="tabular-nums">{company.regon}</span> },
            ...company.addresses.map((a) => ({
              label: pick(a.label),
              value: (
                <span className="flex flex-col">
                  {a.lines.map((line) => (
                    <span key={line}>{line}</span>
                  ))}
                </span>
              ),
            })),
          ]}
        />
      </div>

      <Panel title={x.credit}>
        <HoodMarker on={hood} label="erp.invoices">
          <CreditMeter used={used} limit={company.credit_limit} label={x.creditLabel} usedLabel={x.used(money(used))} availableLabel={x.available(money(Math.max(0, company.credit_limit - used)))} note={x.creditNote} />
        </HoodMarker>
        <FactList facts={[{ label: x.terms, value: x.termsValue(company.payment_terms_days) }]} />
      </Panel>

      <Panel title={x.priceList}>
        <HoodMarker on={hood} label="erp.pricelist">
          <FactList
            facts={[
              { label: x.priceList, value: pick(company.price_list) },
              { label: more.discount, value: more.discountValue(company.discount_percent) },
            ]}
          />
        </HoodMarker>
        <p className="type-caption text-muted">{x.priceListNote}</p>
        <Link to="/b2b/catalogue" className={linkClass}>
          {x.seeCatalogue}
        </Link>
      </Panel>

      <Panel title={x.pending} tone={pending.length > 0 ? 'accent' : undefined}>
        {pending.length > 0 ? (
          <StatTile label={x.pending} value={pending.length} detail={x.pendingSummary(pending.length, money(pendingTotal))} tone="accent" />
        ) : (
          <p className="type-body text-muted">{x.pendingNone}</p>
        )}
        <Link to="/b2b/approvals" className={pending.length > 0 ? buttonClass({ variant: 'primary', size: 'md' }) : linkClass}>
          {x.review}
        </Link>
      </Panel>

      <Panel title={more.outstanding} tone={overdue > 0 ? 'danger' : undefined}>
        {open.length > 0 ? (
          <StatTile label={more.outstanding} value={money(openTotal)} detail={overdue > 0 ? `${more.outstandingSummary(open.length, money(openTotal))} · ${more.overdue(overdue)}` : more.outstandingSummary(open.length, money(openTotal))} tone={overdue > 0 ? 'danger' : 'neutral'} />
        ) : (
          <p className="type-body text-muted">{more.outstandingNone}</p>
        )}
        <Link to="/b2b/invoices" className={linkClass}>
          {x.allInvoices}
        </Link>
      </Panel>

      <Panel title={x.recent} className="lg:col-span-2">
        {company.recent_orders.length === 0 ? (
          <p className="type-body text-muted">{more.recentEmpty}</p>
        ) : (
          <ul className="flex flex-col divide-y divide-line">
            {company.recent_orders.map((order) => (
              <li key={order.id}>
                <Link to={`/account/orders/${order.id}`} className="focus-ring flex min-h-11 flex-wrap items-center justify-between gap-3 rounded-sm py-3 transition motion-strike hover:bg-raised">
                  <span className="flex flex-col">
                    <span className="type-body font-semibold">{order.number}</span>
                    <span className="type-caption text-muted">{x.placedBy(order.placed_by, date(order.placed_at))}</span>
                  </span>
                  <span className="flex flex-col items-end">
                    <span className="type-body tabular-nums">{more.orderTotal(money(order.total_net))}</span>
                    <span className="type-caption text-muted">{pick(order.state)}</span>
                  </span>
                </Link>
              </li>
            ))}
          </ul>
        )}
        <Link to="/b2b/bulk" className={linkClass}>
          {x.bulk}
        </Link>
      </Panel>

      <Panel title={x.manager}>
        <div className="flex flex-col gap-1">
          <span className="type-body font-semibold">{company.account_manager.name}</span>
          <span className="type-caption text-muted">{pick(company.account_manager.role)}</span>
        </div>
        <FactList
          facts={[
            {
              label: x.phone,
              value: (
                <a href={`tel:${company.account_manager.phone.replace(/\s/g, '')}`} aria-label={more.callManager(company.account_manager.name)} className="focus-ring rounded-sm tabular-nums text-accent hover:underline">
                  {company.account_manager.phone}
                </a>
              ),
            },
            {
              label: x.email,
              value: (
                <a href={`mailto:${company.account_manager.email}`} aria-label={more.writeManager(company.account_manager.name)} className="focus-ring rounded-sm break-all text-accent hover:underline">
                  {company.account_manager.email}
                </a>
              ),
            },
          ]}
        />
        <p className="type-caption text-muted">{x.managerNote}</p>
      </Panel>
    </div>
  );
}

export function Company() {
  const x = useText(b2bText).company;
  const state = useAsync(() => b2b.company(), []);
  return (
    <div className="flex flex-col gap-8">
      <header className="flex max-w-3xl flex-col gap-2">
        <h1 className="type-display-xl">{x.title}</h1>
        <p className="type-body-lg text-muted">{x.lead}</p>
      </header>
      <StateView state={state} reload={state.reload} skeleton={<CompanySkeleton />}>
        {(company) => <Overview company={company} />}
      </StateView>
    </div>
  );
}

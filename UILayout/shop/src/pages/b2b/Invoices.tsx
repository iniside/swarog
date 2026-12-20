import { Link, useSearchParams } from 'react-router';
import { Button } from '@kovan/ds/components/Button';
import { InvoiceStatus, StatTile } from '@kovan/ds/components/Business';
import { Segmented } from '@kovan/ds/components/Choice';
import { Skeleton } from '@kovan/ds/components/Feedback';
import { DataTable } from '@kovan/ds/components/Structure';
import type { Column } from '@kovan/ds/components/Structure';
import { b2b, invoiceStatus, invoiceTotals } from '../../api/b2b';
import type { Company, Invoice, InvoiceStatus as Status } from '../../api/contract/b2b';
import { Empty, StateView } from '../../app/StateView';
import { InvoiceView, invoiceExtra, useDay } from '../../features/b2b/InvoiceView';
import { orderText } from '../../features/b2b/orderText';
import { useText, useT } from '../../i18n';
import { useAsync } from '../../lib/useAsync';
import { clock } from '../../state/clock';

type Filter = 'all' | Status;
const FILTERS: Filter[] = ['all', 'due', 'overdue', 'paid'];

function InvoicesSkeleton() {
  const { t } = useT();
  return (
    <div role="status" aria-label={t.state.loading} className="flex flex-col gap-6">
      <div className="grid gap-4 sm:grid-cols-2 lg:grid-cols-4">
        {Array.from({ length: 4 }, (_, i) => (
          <Skeleton key={i} className="h-24 w-full" />
        ))}
      </div>
      {Array.from({ length: 6 }, (_, i) => (
        <Skeleton key={i} className="h-12 w-full" />
      ))}
    </div>
  );
}

const backLink = 'focus-ring inline-flex min-h-11 items-center self-start rounded-sm py-2 type-small font-semibold text-accent';

function Detail({ id, invoices, company }: { id: string; invoices: Invoice[]; company: Company }) {
  const x = useText(orderText).invoices;
  const invoice = invoices.find((i) => i.id === id || i.number === id);
  return (
    <div className="flex flex-col gap-6">
      <Link to="/b2b/invoices" className={backLink}>
        {x.back}
      </Link>
      {invoice ? (
        <InvoiceView invoice={invoice} company={company} />
      ) : (
        <>
          <h1 className="sr-only">{x.notFound}</h1>
          <Empty title={x.notFound} body={x.notFoundBody} action={<Link to="/b2b/invoices" className={backLink}>{x.showAll}</Link>} />
        </>
      )}
    </div>
  );
}

function List({ invoices, filter, setFilter }: { invoices: Invoice[]; filter: Filter; setFilter: (f: Filter) => void }) {
  const x = useText(orderText).invoices;
  const extra = useText(invoiceExtra);
  const { money } = useT();
  const day = useDay();
  const now = clock.now();
  const rows = invoices.map((invoice) => ({ invoice, status: invoiceStatus(invoice, now), totals: invoiceTotals(invoice) }));
  type Row = (typeof rows)[number];
  const unpaid = rows.filter((r) => r.status !== 'paid');
  const overdue = rows.filter((r) => r.status === 'overdue');
  const year = new Date(now).getFullYear();
  const paidYear = rows.filter((r) => r.status === 'paid' && r.invoice.paid_at !== undefined && new Date(r.invoice.paid_at).getFullYear() === year);
  const next = rows.filter((r) => r.status === 'due').sort((a, b) => a.invoice.due_at - b.invoice.due_at)[0];
  const sum = (list: Row[]) => list.reduce((s, r) => s + r.totals.gross, 0);
  const shown = filter === 'all' ? rows : rows.filter((r) => r.status === filter);

  const columns: Column<Row>[] = [
    {
      key: 'number',
      header: x.number,
      cell: (r) => (
        <Link to={`/b2b/invoices?invoice=${r.invoice.id}`} aria-label={x.openFor(r.invoice.number)} className="focus-ring inline-flex min-h-11 items-center rounded-sm type-mono font-semibold text-accent">
          {r.invoice.number}
        </Link>
      ),
      sort: (a, b) => a.invoice.number.localeCompare(b.invoice.number),
    },
    { key: 'issued', header: x.issued, cell: (r) => day(r.invoice.issued_at), sort: (a, b) => a.invoice.issued_at - b.invoice.issued_at },
    {
      key: 'order',
      header: x.order,
      cell: (r) =>
        r.invoice.order_id ? (
          <Link to={`/account/orders/${r.invoice.order_id}`} className="focus-ring inline-flex min-h-11 items-center rounded-sm type-mono text-accent">
            {r.invoice.order_number}
          </Link>
        ) : (
          <span className="type-mono text-muted">{r.invoice.order_number}</span>
        ),
    },
    { key: 'net', header: x.net, align: 'right', cell: (r) => money(r.totals.net), sort: (a, b) => a.totals.net - b.totals.net },
    { key: 'vat', header: x.vat, align: 'right', cell: (r) => money(r.totals.vat) },
    { key: 'gross', header: x.gross, align: 'right', cell: (r) => <span className="font-semibold">{money(r.totals.gross)}</span>, sort: (a, b) => a.totals.gross - b.totals.gross },
    { key: 'due', header: x.dueDate, cell: (r) => day(r.invoice.due_at), sort: (a, b) => a.invoice.due_at - b.invoice.due_at },
    { key: 'status', header: x.status, cell: (r) => <InvoiceStatus status={r.status} label={x.statuses[r.status]} />, sort: (a, b) => a.status.localeCompare(b.status) },
  ];

  return (
    <div className="flex flex-col gap-6">
      <div className="grid gap-4 sm:grid-cols-2 lg:grid-cols-4">
        <StatTile label={x.outstanding} value={money(sum(unpaid))} detail={x.outstandingDetail(unpaid.length)} tone={unpaid.length > 0 ? 'accent' : 'neutral'} />
        <StatTile label={x.overdue} value={money(sum(overdue))} detail={x.overdueDetail(overdue.length)} tone={overdue.length > 0 ? 'danger' : 'neutral'} />
        <StatTile label={x.nextDue} value={next ? day(next.invoice.due_at) : x.none} detail={next ? `${next.invoice.number} · ${money(next.totals.gross)}` : undefined} />
        <StatTile label={extra.paidThisYear} value={money(sum(paidYear))} detail={extra.paidThisYearDetail(paidYear.length)} tone="success" />
      </div>
      <Segmented<Filter> label={x.filter} value={filter} onChange={setFilter} options={FILTERS.map((f) => ({ value: f, label: f === 'all' ? x.all : x.statuses[f] }))} />
      <p aria-live="polite" className="sr-only">
        {`${filter === 'all' ? x.all : x.statuses[filter]}: ${shown.length}`}
      </p>
      {shown.length === 0 ? (
        <Empty
          title={x.filterEmpty}
          body={x.filterEmptyBody}
          action={
            <Button variant="secondary" onClick={() => setFilter('all')}>
              {x.showAll}
            </Button>
          }
        />
      ) : (
        <DataTable columns={columns} rows={shown} rowKey={(r) => r.invoice.id} caption={x.caption} />
      )}
    </div>
  );
}

export function Invoices() {
  const x = useText(orderText).invoices;
  const [params, setParams] = useSearchParams();
  const state = useAsync(() => Promise.all([b2b.invoices(), b2b.company()]), []);
  const id = params.get('invoice');
  const raw = params.get('status');
  const filter: Filter = raw === 'due' || raw === 'overdue' || raw === 'paid' ? raw : 'all';
  const setFilter = (f: Filter) =>
    setParams(
      (current) => {
        const next = new URLSearchParams(current);
        if (f === 'all') next.delete('status');
        else next.set('status', f);
        return next;
      },
      { replace: true },
    );

  return (
    <div className="flex flex-col gap-8">
      {id ? null : (
        <header className="flex max-w-3xl flex-col gap-2">
          <h1 className="type-display-xl">{x.title}</h1>
          <p className="type-body-lg text-muted">{x.lead}</p>
        </header>
      )}
      <StateView state={state} reload={state.reload} skeleton={<InvoicesSkeleton />}>
        {([invoices, company]) =>
          id ? (
            <Detail id={id} invoices={invoices} company={company} />
          ) : invoices.length === 0 ? (
            <Empty title={x.emptyTitle} body={x.emptyBody} />
          ) : (
            <List invoices={invoices} filter={filter} setFilter={setFilter} />
          )
        }
      </StateView>
    </div>
  );
}

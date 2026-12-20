import { useState } from 'react';
import { Button } from '@kovan/ds/components/Button';
import { InvoiceSheet, InvoiceStatus, PartyBlock } from '@kovan/ds/components/Business';
import { Banner } from '@kovan/ds/components/Feedback';
import { useToast } from '@kovan/ds/components/Overlay';
import { invoiceStatus, invoiceTotals } from '../../api/b2b';
import type { Company, Invoice } from '../../api/contract/b2b';
import { useText, useT } from '../../i18n';
import { clock } from '../../state/clock';
import { orderText } from './orderText';

const DAY = 24 * 60 * 60 * 1000;

export const SELLER = {
  name: 'KOVAN Kuźnia sp. z o.o.',
  lines: ['ul. Kowalska 7', '60-101 Poznań'],
  nip: '000-000-00-00',
  account: 'PL00 0000 0000 0000 0000 0000 0000',
  bank: { en: 'Demo Bank (not a real account)', pl: 'Bank Demo (konto nie istnieje)' },
  place: 'Poznań',
};

export const invoiceExtra = {
  en: { nip: 'Tax ID (NIP)', regon: 'REGON', paidThisYear: 'Paid this year', paidThisYearDetail: (n: number) => `${n} ${n === 1 ? 'invoice' : 'invoices'} settled` },
  pl: { nip: 'NIP', regon: 'REGON', paidThisYear: 'Zapłacone w tym roku', paidThisYearDetail: (n: number) => `Rozliczone faktury: ${n}` },
};

export function useDay() {
  const { lang } = useT();
  const format = new Intl.DateTimeFormat(lang === 'pl' ? 'pl-PL' : 'en-GB', { dateStyle: 'medium' });
  return (ms: number) => format.format(ms);
}

export function InvoiceView({ invoice, company }: { invoice: Invoice; company: Company }) {
  const x = useText(orderText).invoices;
  const extra = useText(invoiceExtra);
  const { money, pick } = useT();
  const day = useDay();
  const toast = useToast();
  const [rawOpen, setRawOpen] = useState(false);
  const now = clock.now();
  const status = invoiceStatus(invoice, now);
  const totals = invoiceTotals(invoice);
  const office = company.addresses[0]?.lines ?? [];
  const buyer = `${company.name} ${company.legal_form}`;
  const lines = invoice.lines.map((l) => {
    const net = l.unit_net * l.quantity;
    const vat = Math.round((net * l.vat_rate) / 100);
    return { ...l, label: pick(l.name), net, vat, gross: net + vat };
  });
  const days = Math.ceil((invoice.due_at - now) / DAY);
  const standing =
    status === 'paid' && invoice.paid_at !== undefined ? x.paidOn(day(invoice.paid_at)) : status === 'overdue' ? x.overdueBy(Math.max(1, -days)) : x.dueIn(days);

  const raw = [
    x.heading(invoice.number),
    `${x.issuedAt}: ${day(invoice.issued_at)}`,
    `${x.soldAt}: ${day(invoice.sold_at)}`,
    `${x.dueAt}: ${day(invoice.due_at)}`,
    `${x.order}: ${invoice.order_number}`,
    `${x.seller}: ${SELLER.name}, ${SELLER.lines.join(', ')}, ${extra.nip} ${SELLER.nip}`,
    `${x.buyer}: ${buyer}, ${office.join(', ')}, ${extra.nip} ${company.nip}`,
    ...lines.map((l, i) => `${i + 1}. ${l.label} (${l.product_id}) × ${l.quantity}: ${money(l.net)} + ${x.vatValue} ${l.vat_rate}% ${money(l.vat)} = ${money(l.gross)}`),
    `${x.net}: ${money(totals.net)}`,
    `${x.vat}: ${money(totals.vat)}`,
    `${x.toPay}: ${money(totals.gross)}`,
    `${x.account}: ${SELLER.account} (${pick(SELLER.bank)})`,
    x.demo,
  ].join('\n');

  const copy = async () => {
    try {
      await navigator.clipboard.writeText(raw);
      toast({ tone: 'success', title: x.copied, body: x.copiedBody });
    } catch {
      setRawOpen(true);
      toast({ tone: 'warning', title: x.copyFailed, body: x.copyFailedBody });
    }
  };

  const th = 'px-3 py-2 text-left font-semibold';
  const thr = 'px-3 py-2 text-right font-semibold';
  const td = 'px-3 py-2';
  const tdr = 'px-3 py-2 text-right tabular-nums';

  return (
    <div className="flex flex-col gap-6">
      <InvoiceSheet label={x.heading(invoice.number)}>
        <header className="flex flex-wrap items-start justify-between gap-4 border-b-strong border-line pb-6">
          <div className="flex flex-col gap-2">
            <span className="type-mono text-muted">{x.original}</span>
            <h1 className="type-heading md:type-display-lg">{x.heading(invoice.number)}</h1>
            <span className="type-small text-muted">
              {x.order}: {invoice.order_number}
            </span>
          </div>
          <div className="flex flex-col items-end gap-2">
            <InvoiceStatus status={status} label={x.statuses[status]} />
            <span className="type-small text-muted">{standing}</span>
          </div>
        </header>

        <dl className="grid gap-4 type-small sm:grid-cols-2 lg:grid-cols-4">
          {[
            [x.issuedAt, day(invoice.issued_at)],
            [x.soldAt, day(invoice.sold_at)],
            [x.place, SELLER.place],
            [x.dueAt, day(invoice.due_at)],
          ].map(([label, value]) => (
            <div key={label} className="flex flex-col gap-1">
              <dt className="type-caption text-muted">{label}</dt>
              <dd className="font-semibold tabular-nums">{value}</dd>
            </div>
          ))}
        </dl>

        <div className="grid gap-6 sm:grid-cols-2">
          <PartyBlock title={x.seller} lines={[SELLER.name, ...SELLER.lines, `${extra.nip} ${SELLER.nip}`]} />
          <PartyBlock title={x.buyer} lines={[buyer, ...office, `${extra.nip} ${company.nip}`, `${extra.regon} ${company.regon}`]} />
        </div>

        <div className="overflow-x-auto">
          <table className="w-full border-collapse type-small">
            <caption className="sr-only">{x.heading(invoice.number)}</caption>
            <thead className="bg-raised text-muted">
              <tr>
                <th scope="col" className={th}>{x.lineNo}</th>
                <th scope="col" className={th}>{x.lineName}</th>
                <th scope="col" className={thr}>{x.lineQty}</th>
                <th scope="col" className={th}>{x.lineUnit}</th>
                <th scope="col" className={thr}>{x.unitNet}</th>
                <th scope="col" className={thr}>{x.netValue}</th>
                <th scope="col" className={thr}>{x.rate}</th>
                <th scope="col" className={thr}>{x.vatValue}</th>
                <th scope="col" className={thr}>{x.grossValue}</th>
              </tr>
            </thead>
            <tbody>
              {lines.map((l, i) => (
                <tr key={l.product_id} className="border-t border-line">
                  <td className={tdr}>{i + 1}</td>
                  <td className={td}>
                    <span className="flex flex-col">
                      <span className="font-semibold">{l.label}</span>
                      <span className="type-mono text-muted">{l.product_id}</span>
                    </span>
                  </td>
                  <td className={tdr}>{l.quantity}</td>
                  <td className={td}>{x.pcs}</td>
                  <td className={tdr}>{money(l.unit_net)}</td>
                  <td className={tdr}>{money(l.net)}</td>
                  <td className={tdr}>{`${l.vat_rate}%`}</td>
                  <td className={tdr}>{money(l.vat)}</td>
                  <td className={tdr}>{money(l.gross)}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>

        <div className="grid gap-6 lg:grid-cols-2">
          <section className="flex flex-col gap-3">
            <h2 className="type-title">{x.breakdown}</h2>
            <table className="w-full border-collapse type-small">
              <thead className="text-muted">
                <tr>
                  <th scope="col" className={th}>{x.rate}</th>
                  <th scope="col" className={thr}>{x.netValue}</th>
                  <th scope="col" className={thr}>{x.vatValue}</th>
                  <th scope="col" className={thr}>{x.grossValue}</th>
                </tr>
              </thead>
              <tbody>
                {totals.groups.map((g) => (
                  <tr key={g.rate} className="border-t border-line">
                    <td className={td}>{`${g.rate}%`}</td>
                    <td className={tdr}>{money(g.net)}</td>
                    <td className={tdr}>{money(g.vat)}</td>
                    <td className={tdr}>{money(g.net + g.vat)}</td>
                  </tr>
                ))}
                <tr className="border-t-strong border-line font-semibold">
                  <th scope="row" className={th}>{x.total}</th>
                  <td className={tdr}>{money(totals.net)}</td>
                  <td className={tdr}>{money(totals.vat)}</td>
                  <td className={tdr}>{money(totals.gross)}</td>
                </tr>
              </tbody>
            </table>
          </section>
          <section className="flex flex-col justify-between gap-4 rounded-skin border-skin border-line bg-raised p-5">
            <div className="flex items-baseline justify-between gap-4">
              <h2 className="type-title">{x.toPay}</h2>
              <span className="type-display-lg tabular-nums">{money(status === 'paid' ? 0 : totals.gross)}</span>
            </div>
            <dl className="flex flex-col gap-2 type-small">
              <div className="flex flex-wrap justify-between gap-2">
                <dt className="text-muted">{x.method}</dt>
                <dd>{x.methodValue}</dd>
              </div>
              <div className="flex flex-col gap-1">
                <dt className="text-muted">{x.account}</dt>
                <dd className="type-mono">{SELLER.account}</dd>
                <dd className="type-caption text-warning">{pick(SELLER.bank)}</dd>
              </div>
            </dl>
            <p className="type-caption text-muted">{x.terms(company.payment_terms_days)}</p>
          </section>
        </div>

        <Banner tone="warning" title={x.demo} />
      </InvoiceSheet>

      <div className="flex flex-col gap-2">
        <Button variant="secondary" className="self-start" onClick={() => void copy()}>
          {x.copy}
        </Button>
        <p className="type-caption text-muted">{x.pdfNote}</p>
      </div>

      <details open={rawOpen} onToggle={(e) => setRawOpen(e.currentTarget.open)} className="rounded-skin border-skin border-line bg-surface p-4">
        <summary className="focus-ring min-h-11 cursor-pointer rounded-sm py-2 type-small font-semibold">{x.raw}</summary>
        <pre className="overflow-x-auto whitespace-pre-wrap type-mono">{raw}</pre>
      </details>
    </div>
  );
}

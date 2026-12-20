import { useState } from 'react';
import {
  ApprovalCard,
  CompanyCard,
  CreditMeter,
  FactList,
  InvoiceSheet,
  InvoiceStatus,
  LineIssue,
  Panel,
  PartyBlock,
  RoleBadge,
  SkuPasteBox,
  StatTile,
  SubNav,
  subNavLink,
} from '@kovan/ds/components/Business';
import type { BusinessRole, Fact, InvoiceState, PasteLineMark } from '@kovan/ds/components/Business';
import { Button } from '@kovan/ds/components/Button';
import { Badge, StatusPill } from '@kovan/ds/components/Feedback';
import { useT, useText } from '../../../i18n';
import { Specimen, StateRow } from '../kit';
import { flowText } from '../text/flow';

const KNOWN: Record<string, number> = { 'KV-CHEF-210': 12, 'KV-SANTOKU-165': 5, 'KV-PAN-CREPE': 3, 'KV-OIL-100': 40 };

function Company() {
  const t = useText(flowText).business;
  const { money } = useT();
  const facts: Fact[] = [
    { label: t.company.nip, value: t.company.nipValue },
    { label: t.company.address, value: t.company.addressValue },
    { label: t.company.terms, value: t.company.termsValue },
  ];
  const credit = (used: number, note?: string) => (
    <CreditMeter used={used} limit={1_000_000} label={t.credit.label} usedLabel={`${t.credit.used} ${money(used)}`} availableLabel={`${t.credit.available} ${money(Math.max(0, 1_000_000 - used))}`} note={note} />
  );
  return (
    <>
      <Specimen name="CompanyCard" proposed>
        <CompanyCard name={t.company.name} legal={t.company.legal} facts={facts} badge={<Badge tone="success">{t.company.badge}</Badge>} />
      </Specimen>
      <Specimen name="FactList" proposed>
        <StateRow label="columns={1}" stack><FactList facts={facts} /></StateRow>
        <StateRow label="columns={2}" stack><FactList facts={facts} columns={2} /></StateRow>
      </Specimen>
      <Specimen name="RoleBadge" proposed>
        <StateRow label={t.roles.manager}>
          {(['manager', 'buyer', 'accountant'] as BusinessRole[]).map((role) => <RoleBadge key={role} role={role} label={t.roles[role]} />)}
        </StateRow>
      </Specimen>
      <Specimen name="CreditMeter" proposed>
        <div className="grid gap-6 md:grid-cols-3">
          <StateRow label={t.credit.low} stack>{credit(240_000)}</StateRow>
          <StateRow label={t.credit.near} stack>{credit(820_000, t.credit.noteNear)}</StateRow>
          <StateRow label={t.credit.over} stack>{credit(1_060_000, t.credit.noteOver)}</StateRow>
        </div>
      </Specimen>
      <Specimen name="InvoiceStatus" proposed>
        <StateRow label={t.sheet.label}>
          {(['paid', 'due', 'overdue'] as InvoiceState[]).map((s) => <InvoiceStatus key={s} status={s} label={t.invoice[s]} />)}
        </StateRow>
      </Specimen>
      <Specimen name="StatTile (Business)" proposed>
        <div className="grid gap-4 sm:grid-cols-2">
          <StatTile label={t.stat.spend} value={money(1_284_000)} detail={t.stat.spendDetail} />
          <StatTile label={t.stat.open} value="3" detail={t.stat.openDetail} tone="danger" />
        </div>
      </Specimen>
      <Specimen name="Panel (Business)" proposed>
        <div className="grid gap-4 md:grid-cols-2">
          <StateRow label={t.panel.plain} stack>
            <Panel title={t.panel.title}><p className="type-body text-muted">{t.panel.body}</p></Panel>
          </StateRow>
          <StateRow label={t.panel.toned} stack>
            <Panel title={t.panel.title} tone="warning" action={<InvoiceStatus status="overdue" label={t.invoice.overdue} />}>
              <p className="type-body text-muted">{t.panel.body}</p>
            </Panel>
          </StateRow>
        </div>
      </Specimen>
    </>
  );
}

function Approvals() {
  const t = useText(flowText).business.approval;
  const { money } = useT();
  const card = (status: 'pending' | 'approved' | 'rejected') => (
    <ApprovalCard
      title={t.title}
      meta={t.meta}
      amount={money(239400)}
      reason={t.reason}
      status={<StatusPill tone={status === 'pending' ? 'warning' : status === 'approved' ? 'success' : 'danger'} label={t[status]} />}
      note={status === 'approved' ? t.approvedNote : status === 'rejected' ? t.rejectedNote : undefined}
      actions={
        status === 'pending' ? (
          <>
            <Button size="sm">{t.approve}</Button>
            <Button variant="secondary" size="sm">{t.reject}</Button>
          </>
        ) : undefined
      }
    >
      <p className="type-small text-muted">{t.lines}</p>
    </ApprovalCard>
  );
  return (
    <Specimen name="ApprovalCard" proposed>
      <StateRow label={t.pending} stack>{card('pending')}</StateRow>
      <StateRow label={t.approved} stack>{card('approved')}</StateRow>
      <StateRow label={t.rejected} stack>{card('rejected')}</StateRow>
    </Specimen>
  );
}

function QuickOrder() {
  const t = useText(flowText).business;
  const [value, setValue] = useState('KV-CHEF-210 4\nKV-PAN-CREPE 6\nKV-CHEF-240 2');
  const marks: (PasteLineMark | null)[] = value.split('\n').map((line) => {
    const [sku, qty] = line.trim().split(/\s+/);
    if (!sku) return null;
    const stock = KNOWN[sku.toUpperCase()];
    if (stock === undefined) return { tone: 'danger', label: t.paste.unknown };
    if (Number(qty ?? 1) > stock) return { tone: 'warning', label: t.paste.short };
    return { tone: 'success', label: t.paste.ok };
  });
  return (
    <>
      <Specimen name="SkuPasteBox" proposed>
        <SkuPasteBox label={t.paste.label} hint={t.paste.hint} placeholder={t.paste.placeholder} value={value} onChange={setValue} marks={marks} />
      </Specimen>
      <Specimen name="LineIssue" proposed>
        <StateRow label={t.lineIssue.warning} stack>
          <LineIssue tone="warning" title={t.lineIssue.stockTitle} actions={<Button variant="secondary" size="sm">{t.lineIssue.stockAction}</Button>}>
            {t.lineIssue.stockBody}
          </LineIssue>
        </StateRow>
        <StateRow label={t.lineIssue.danger} stack>
          <LineIssue tone="danger" title={t.lineIssue.unknownTitle} actions={<Button variant="secondary" size="sm">{t.lineIssue.unknownAction}</Button>}>
            {t.lineIssue.unknownBody}
          </LineIssue>
        </StateRow>
        <StateRow label={t.lineIssue.success} stack>
          <LineIssue tone="success" title={t.lineIssue.okTitle}>{t.lineIssue.okBody}</LineIssue>
        </StateRow>
      </Specimen>
    </>
  );
}

function Invoice() {
  const t = useText(flowText).business;
  const [tab, setTab] = useState<'overview' | 'users' | 'bulk' | 'invoices' | 'approvals'>('invoices');
  return (
    <>
      <Specimen name="InvoiceSheet" note="InvoiceSheet · PartyBlock" proposed>
        <InvoiceSheet label={t.sheet.label}>
          <p className="type-title mb-4">{t.sheet.number}</p>
          <div className="grid gap-6 sm:grid-cols-2">
            <PartyBlock title={t.sheet.seller} lines={t.sheet.sellerLines} />
            <PartyBlock title={t.sheet.buyer} lines={t.sheet.buyerLines} />
          </div>
        </InvoiceSheet>
      </Specimen>
      <Specimen name="SubNav" note="SubNav · subNavLink" proposed>
        <SubNav label={t.subnav.label}>
          {(['overview', 'users', 'bulk', 'invoices', 'approvals'] as const).map((id) => (
            <li key={id}>
              <button type="button" className={subNavLink(tab === id)} aria-current={tab === id ? 'page' : undefined} onClick={() => setTab(id)}>
                {t.subnav[id]}
              </button>
            </li>
          ))}
        </SubNav>
      </Specimen>
    </>
  );
}

export function BusinessSpecimens() {
  return (
    <>
      <Company />
      <Approvals />
      <QuickOrder />
      <Invoice />
    </>
  );
}

import { useState } from 'react';
import type { ReactNode } from 'react';
import { Button } from '@kovan/ds/components/Button';
import { ApprovalCard, Panel } from '@kovan/ds/components/Business';
import { Segmented } from '@kovan/ds/components/Choice';
import { Banner, Skeleton, StatusPill } from '@kovan/ds/components/Feedback';
import { Textarea } from '@kovan/ds/components/Field';
import { Modal, useToast } from '@kovan/ds/components/Overlay';
import { HoodMarker } from '@kovan/ds/components/Platform';
import { DEMO_BUYER_ID, approvalTotal, b2b, useB2b } from '../../api/b2b';
import { findVariantSync } from '../../api/catalog';
import type { Approval, ApprovalStatus } from '../../api/contract/b2b';
import { Empty, StateView } from '../../app/StateView';
import { approvalsText } from '../../features/b2b/approvalsText';
import { b2bText } from '../../i18n/b2b';
import { useText, useT } from '../../i18n';
import { useAsync } from '../../lib/useAsync';
import { emit } from '../../state/hood';
import { useSettings } from '../../state/settings';

type Decision = Exclude<ApprovalStatus, 'pending'>;
type Tone = 'warning' | 'success' | 'danger' | 'info';

const tones: Record<ApprovalStatus, Tone> = { pending: 'warning', approved: 'success', rejected: 'danger', changes_requested: 'info' };

function useNames() {
  const users = useB2b((s) => s.users);
  return (id: string) => users.find((u) => u.id === id);
}

function Pill({ status }: { status: ApprovalStatus }) {
  const x = useText(b2bText).approvals;
  return <StatusPill tone={tones[status]} label={x.statuses[status]} live={status === 'pending'} />;
}

function Lines({ approval }: { approval: Approval }) {
  const x = useText(b2bText).approvals;
  const y = useText(approvalsText);
  const { pick, money } = useT();
  return (
    <div className="flex flex-col gap-2">
      <h4 className="type-caption text-muted">{x.lines}</h4>
      <ul className="flex flex-col divide-y divide-line rounded-sm border-hairline border-line">
        {approval.lines.map((line) => {
          const found = findVariantSync(line.product_id);
          const options = found ? Object.values(found.variant.options).join(', ') : '';
          return (
            <li key={line.product_id} className="flex flex-wrap items-baseline justify-between gap-2 px-3 py-2 type-small">
              <span>
                <span className="font-semibold">{found ? pick(found.family.name) : line.product_id}</span>
                {options ? <span className="text-muted"> · {options}</span> : null}
              </span>
              <span className="tabular-nums text-muted">
                {y.quantity(line.quantity)} · {money(line.unit_net * line.quantity)}
              </span>
            </li>
          );
        })}
      </ul>
    </div>
  );
}

function Request({ approval, mine, actions }: { approval: Approval; mine: boolean; actions?: ReactNode }) {
  const x = useText(b2bText).approvals;
  const y = useText(approvalsText);
  const { pick, money, date } = useT();
  const person = useNames()(approval.buyer_id);
  const total = approvalTotal(approval);
  const limit = person?.spending_limit;
  return (
    <ApprovalCard
      title={mine ? x.yourRequest : x.requestFrom(person?.name ?? approval.buyer_id)}
      meta={`${y.requestId(approval.id)} · ${x.sent(date(approval.created_at))}`}
      amount={money(total)}
      reason={x.reason(money(total), limit !== undefined ? money(limit) : y.limitNone)}
      status={<Pill status={approval.status} />}
      note={
        approval.note ? (
          <p>
            <span className="font-semibold text-text">{x.noteLabel}</span> {pick(approval.note)}
          </p>
        ) : undefined
      }
      actions={actions}
    >
      <Lines approval={approval} />
      {mine && approval.status === 'pending' ? <p className="type-small text-muted">{x.waiting}</p> : null}
    </ApprovalCard>
  );
}

function History({ rows, title, emptyText }: { rows: Approval[]; title: string; emptyText: string }) {
  const x = useText(b2bText).approvals;
  const y = useText(approvalsText);
  const { pick, date, money } = useT();
  const name = useNames();
  const sorted = [...rows].sort((a, b) => (b.decision?.at ?? 0) - (a.decision?.at ?? 0));
  return (
    <Panel title={title}>
      {sorted.length === 0 ? (
        <p className="type-small text-muted">{emptyText}</p>
      ) : (
        <ul className="flex flex-col divide-y divide-line">
          {sorted.map((a) => (
            <li key={a.id} className="flex flex-col gap-2 py-3">
              <div className="flex flex-wrap items-center justify-between gap-2">
                <span className="type-small font-semibold">
                  {x.requestFrom(name(a.buyer_id)?.name ?? a.buyer_id)} · <span className="tabular-nums">{money(approvalTotal(a))}</span>
                </span>
                <Pill status={a.status} />
              </div>
              {a.decision ? (
                <>
                  <p className="type-caption text-muted">
                    <span className="sr-only">{y.by}: </span>
                    {x.decided(a.decision.by, date(a.decision.at))}
                  </p>
                  <p className="type-small">
                    <span className="text-muted">{y.managerComment}</span> {a.decision.comment ? pick(a.decision.comment) : y.noComment}
                  </p>
                </>
              ) : null}
            </li>
          ))}
        </ul>
      )}
    </Panel>
  );
}

function announceApproval(approval: Approval) {
  const order = { approval_id: approval.id, buyer_id: approval.buyer_id, lines: approval.lines, total_net: approvalTotal(approval) };
  emit({ name: 'b2b.approval_recorded', plain: { en: 'Swarog recorded the manager’s approval', pl: 'Swarog zapisał akceptację kierownika' }, source: 'shop', destination: 'swarog', path: ['shop', 'swarog'], payload: { approval_id: approval.id, decision: 'approved' }, proposed: true });
  emit({ name: 'erp.order_sent', plain: { en: 'Swarog sent the order to Odoo on the company account', pl: 'Swarog wysłał zamówienie do Odoo na konto firmy' }, source: 'swarog', destination: 'odoo', path: ['swarog', 'odoo'], payload: order, proposed: true });
  emit({ name: 'erp.order_confirmed', plain: { en: 'Odoo confirmed the order and reserved the stock', pl: 'Odoo potwierdziło zamówienie i zarezerwowało towar' }, source: 'odoo', destination: 'swarog', path: ['odoo', 'swarog'], payload: { approval_id: approval.id, state: 'confirmed' }, proposed: true });
  emit({ name: 'notification.buyer_informed', plain: { en: 'The buyer got a message about the decision', pl: 'Kupujący dostał wiadomość o decyzji' }, source: 'swarog', destination: 'shop', path: ['swarog', 'shop'], payload: { to: approval.buyer_id, approval_id: approval.id }, proposed: true });
}

function Manager({ rows }: { rows: Approval[] }) {
  const x = useText(b2bText).approvals;
  const y = useText(approvalsText);
  const hood = useSettings((s) => s.hood);
  const toast = useToast();
  const name = useNames();
  const [busy, setBusy] = useState<string | null>(null);
  const [dialog, setDialog] = useState<{ kind: 'rejected' | 'changes_requested'; approval: Approval } | null>(null);
  const [comment, setComment] = useState('');
  const [error, setError] = useState<string | undefined>();
  const pending = rows.filter((a) => a.status === 'pending').sort((a, b) => b.created_at - a.created_at);
  const decided = rows.filter((a) => a.status !== 'pending');

  const undo = (previous: Approval) => {
    useB2b.setState((s) => ({ approvals: s.approvals.map((a) => (a.id === previous.id ? previous : a)) }));
    emit({ name: 'b2b.approval_reopened', plain: { en: 'The manager undid the decision', pl: 'Kierownik cofnął decyzję' }, source: 'shop', destination: 'swarog', path: ['shop', 'swarog'], payload: { approval_id: previous.id }, proposed: true });
    toast({ tone: 'info', title: y.undone });
  };

  const decide = async (approval: Approval, status: Decision, text?: string) => {
    setBusy(approval.id);
    try {
      await b2b.decide(approval.id, status, text);
      const buyer = name(approval.buyer_id)?.name ?? approval.buyer_id;
      if (status === 'approved') announceApproval(approval);
      else emit({ name: 'b2b.approval_recorded', plain: { en: 'Swarog recorded the manager’s decision', pl: 'Swarog zapisał decyzję kierownika' }, source: 'shop', destination: 'swarog', path: ['shop', 'swarog'], payload: { approval_id: approval.id, decision: status, comment: text }, proposed: true });
      const title = status === 'approved' ? x.approved(buyer) : status === 'rejected' ? x.rejected : x.asked;
      toast({ tone: status === 'approved' ? 'success' : 'info', title, body: status === 'approved' ? x.approvedBody : undefined, actionLabel: y.undo, onAction: () => undo(approval) });
      setDialog(null);
    } catch {
      toast({ tone: 'danger', title: x.failed });
    } finally {
      setBusy(null);
    }
  };

  const open = (kind: 'rejected' | 'changes_requested', approval: Approval) => {
    setComment('');
    setError(undefined);
    setDialog({ kind, approval });
  };

  const submit = () => {
    if (!dialog) return;
    if (comment.trim() === '') {
      setError(y.commentMissing);
      return;
    }
    void decide(dialog.approval, dialog.kind, comment);
  };

  return (
    <div className="grid gap-8 lg:grid-cols-5">
      <section aria-labelledby="approvals-pending" className="flex flex-col gap-4 lg:col-span-3">
        <h2 id="approvals-pending" className="type-heading">
          {x.pending}
        </h2>
        {pending.length === 0 ? (
          <Empty title={x.none} body={x.noneBody} />
        ) : (
          <HoodMarker on={hood} label="swarog.approvals">
            <ul aria-live="polite" className="flex flex-col gap-4">
              {pending.map((a) => (
                <li key={a.id}>
                  <Request
                    approval={a}
                    mine={false}
                    actions={
                      <>
                        <Button loading={busy === a.id} disabled={busy !== null} onClick={() => void decide(a, 'approved')}>
                          {x.approve}
                        </Button>
                        <Button variant="secondary" disabled={busy !== null} onClick={() => open('changes_requested', a)}>
                          {x.ask}
                        </Button>
                        <Button variant="ghost" disabled={busy !== null} onClick={() => open('rejected', a)}>
                          {x.reject}
                        </Button>
                      </>
                    }
                  />
                </li>
              ))}
            </ul>
          </HoodMarker>
        )}
      </section>
      <div className="lg:col-span-2">
        <History rows={decided} title={x.history} emptyText={x.noHistory} />
      </div>
      <Modal
        open={dialog !== null}
        onClose={() => setDialog(null)}
        title={dialog?.kind === 'rejected' ? x.confirmReject : x.confirmAsk}
        closeLabel={y.close}
        footer={
          <div className="flex flex-wrap justify-end gap-2">
            <Button variant="ghost" onClick={() => setDialog(null)}>
              {y.cancel}
            </Button>
            <Button variant={dialog?.kind === 'rejected' ? 'danger' : 'primary'} loading={busy !== null} onClick={submit}>
              {dialog?.kind === 'rejected' ? x.confirmReject : x.confirmAsk}
            </Button>
          </div>
        }
      >
        <Textarea
          label={x.comment}
          hint={x.commentNeeded}
          error={error}
          value={comment}
          required
          onChange={(e) => {
            setComment(e.target.value);
            if (error) setError(undefined);
          }}
        />
      </Modal>
    </div>
  );
}

function Buyer({ rows }: { rows: Approval[] }) {
  const x = useText(b2bText).approvals;
  const y = useText(approvalsText);
  const mine = rows.filter((a) => a.buyer_id === DEMO_BUYER_ID);
  const waiting = mine.filter((a) => a.status === 'pending').sort((a, b) => b.created_at - a.created_at);
  const decided = mine.filter((a) => a.status !== 'pending');
  return (
    <div className="flex flex-col gap-6">
      <Banner tone="info" title={y.onlyManager} />
      <div className="grid gap-8 lg:grid-cols-5">
        <section aria-labelledby="approvals-mine" className="flex flex-col gap-4 lg:col-span-3">
          <h2 id="approvals-mine" className="type-heading">
            {x.yourRequests}
          </h2>
          {waiting.length === 0 ? (
            <Empty title={x.noRequests} body={x.noRequestsBody} />
          ) : (
            <ul className="flex flex-col gap-4">
              {waiting.map((a) => (
                <li key={a.id}>
                  <Request approval={a} mine />
                </li>
              ))}
            </ul>
          )}
        </section>
        <div className="lg:col-span-2">
          <History rows={decided} title={y.received} emptyText={y.noDecisions} />
        </div>
      </div>
    </div>
  );
}

function ApprovalsSkeleton() {
  const { t } = useT();
  return (
    <div role="status" aria-label={t.state.loading} className="grid gap-8 lg:grid-cols-5">
      <div className="flex flex-col gap-4 lg:col-span-3">
        <Skeleton className="h-8 w-56" />
        <Skeleton className="h-64 w-full" />
        <Skeleton className="h-64 w-full" />
      </div>
      <Skeleton className="h-96 w-full lg:col-span-2" />
    </div>
  );
}

export function Approvals() {
  const x = useText(b2bText).approvals;
  const viewAs = useB2b((s) => s.viewAs);
  const setViewAs = useB2b((s) => s.setViewAs);
  const live = useB2b((s) => s.approvals);
  const state = useAsync(() => b2b.approvals(), []);
  return (
    <div className="flex flex-col gap-8">
      <header className="flex flex-wrap items-end justify-between gap-6">
        <div className="flex max-w-3xl flex-col gap-2">
          <h1 className="type-display-xl">{x.title}</h1>
          <p className="type-body-lg text-muted">{viewAs === 'manager' ? x.leadManager : x.leadBuyer}</p>
        </div>
        <Segmented
          label={x.viewAs}
          value={viewAs}
          onChange={setViewAs}
          size="sm"
          options={[
            { value: 'manager', label: x.asManager },
            { value: 'buyer', label: x.asBuyer },
          ]}
        />
      </header>
      <StateView state={state} reload={state.reload} skeleton={<ApprovalsSkeleton />}>
        {(loaded) => {
          const rows = loaded.length === 0 ? [] : live;
          return viewAs === 'manager' ? <Manager rows={rows} /> : <Buyer rows={rows} />;
        }}
      </StateView>
    </div>
  );
}

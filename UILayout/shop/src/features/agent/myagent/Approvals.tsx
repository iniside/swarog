import { useState } from 'react';
import { useNavigate } from 'react-router';
import { Panel } from '@kovan/ds/components/Account';
import { ApprovalCard } from '@kovan/ds/components/AgentAccount';
import { Button } from '@kovan/ds/components/Button';
import { Badge, Chip } from '@kovan/ds/components/Feedback';
import { Textarea } from '@kovan/ds/components/Field';
import { Modal, useToast } from '@kovan/ds/components/Overlay';
import { Icon } from '@kovan/ds/icons';
import { myAgent } from '../../../api/agent';
import { findVariantSync } from '../../../api/catalog';
import type { ApprovalRequest } from '../../../api/contract/agent';
import { Empty } from '../../../app/StateView';
import { useT, useText } from '../../../i18n';
import { myAgentText } from '../../../i18n/myAgent';
import { useCart } from '../../../state/cart';
import { report, useAgo, useFailToast } from './shared';

function Lines({ request }: { request: ApprovalRequest }) {
  const x = useText(myAgentText).approvals;
  const { pick, money } = useT();
  return (
    <ul className="flex flex-col">
      {request.lines.map((line) => {
        const found = findVariantSync(line.product_id);
        return (
          <li key={line.product_id} className="flex items-baseline justify-between gap-3 border-b-hairline border-line py-2 last:border-b-0">
            <span className="min-w-0">
              <span className="font-semibold">{found ? pick(found.family.name) : x.unknownProduct}</span>
              <span className="type-small text-muted"> {x.qty(line.quantity)}</span>
            </span>
            <span className="type-mono">{found ? money(found.variant.price * line.quantity) : ''}</span>
          </li>
        );
      })}
    </ul>
  );
}

export function Approvals({ approvals }: { approvals: ApprovalRequest[] }) {
  const x = useText(myAgentText).approvals;
  const c = useText(myAgentText).connection;
  const { pick, money } = useT();
  const ago = useAgo();
  const toast = useToast();
  const fail = useFailToast();
  const navigate = useNavigate();
  const [busy, setBusy] = useState<string>();
  const [rejecting, setRejecting] = useState<ApprovalRequest>();
  const [reason, setReason] = useState('');
  const pending = approvals.filter((a) => a.state === 'pending');
  const decided = approvals.filter((a) => a.state !== 'pending');
  const count = (r: ApprovalRequest) => r.lines.reduce((n, l) => n + l.quantity, 0);

  const approve = async (request: ApprovalRequest) => {
    setBusy(request.id);
    try {
      await myAgent.approve(request.id);
      const add = useCart.getState().add;
      const failed = request.lines.filter((l) => !add(l.product_id, l.quantity).ok).length;
      report('shop.agent_purchase_approved', { en: 'You approved the agent’s proposal; the items went to your cart for you to pay', pl: 'Propozycja agenta zatwierdzona; produkty trafiły do koszyka, płatność po twojej stronie' }, { approval_id: request.id, lines: request.lines, total: request.total }, true);
      toast({ title: x.approved, body: failed ? x.partial(failed) : x.approveHint, tone: failed ? 'warning' : 'success' });
      navigate('/checkout');
    } catch {
      fail(x.failed);
      setBusy(undefined);
    }
  };

  const reject = async () => {
    if (!rejecting) return;
    setBusy(rejecting.id);
    try {
      await myAgent.reject(rejecting.id, reason.trim());
      report('shop.agent_purchase_rejected', { en: 'You rejected the proposal; the agent gets the reason', pl: 'Propozycja odrzucona; agent dostaje powód' }, { approval_id: rejecting.id, reason: reason.trim() || null }, true);
      toast({ title: x.rejected });
      setRejecting(undefined);
      setReason('');
    } catch {
      fail(x.failed);
    } finally {
      setBusy(undefined);
    }
  };

  return (
    <Panel title={x.title} action={pending.length ? <Badge tone="accent">{x.count(pending.length)}</Badge> : undefined}>
      {pending.length === 0 ? (
        <Empty title={x.emptyTitle} body={x.emptyBody} />
      ) : (
        <div className="flex flex-col gap-4">
          {pending.map((request) => (
            <ApprovalCard
              key={request.id}
              title={x.requestTitle(count(request))}
              meta={x.proposed(ago(request.created_at))}
              status={<Badge tone="warning">{x.pending}</Badge>}
              lines={<Lines request={request} />}
              whyLabel={x.why}
              why={pick(request.why)}
              totalLabel={x.total}
              total={money(request.total)}
              actions={
                <>
                  <Button variant="ghost" disabled={busy !== undefined} onClick={() => setRejecting(request)}>
                    {x.reject}
                  </Button>
                  <Button loading={busy === request.id} disabled={busy !== undefined && busy !== request.id} onClick={() => approve(request)} iconEnd={<Icon name="arrowRight" size="sm" />}>
                    {x.approve}
                  </Button>
                </>
              }
            />
          ))}
          <p className="type-small text-muted">{x.approveHint}</p>
        </div>
      )}
      {decided.length ? (
        <div className="flex flex-col gap-3 border-t-hairline border-line pt-4">
          <h3 className="type-small font-semibold uppercase text-muted">{x.decided}</h3>
          <ul className="flex flex-col gap-2">
            {decided.map((request) => (
              <li key={request.id} className="flex flex-wrap items-center justify-between gap-3 rounded-skin bg-raised px-4 py-3">
                <span className="flex min-w-0 flex-col">
                  <span className="font-semibold">{x.requestTitle(count(request))}</span>
                  <span className="type-caption text-muted">{request.reject_reason ? x.reason(request.reject_reason) : x.proposed(ago(request.created_at))}</span>
                </span>
                <span className="flex items-center gap-3">
                  <span className="type-mono">{money(request.total)}</span>
                  <Badge tone={request.state === 'approved' ? 'success' : 'neutral'}>{request.state === 'approved' ? x.stateApproved : x.stateRejected}</Badge>
                </span>
              </li>
            ))}
          </ul>
        </div>
      ) : null}
      <Modal
        open={rejecting !== undefined}
        onClose={() => setRejecting(undefined)}
        title={x.rejectTitle}
        closeLabel={c.close}
        footer={
          <div className="flex flex-wrap justify-end gap-3">
            <Button variant="secondary" onClick={() => setRejecting(undefined)}>
              {c.cancel}
            </Button>
            <Button variant="danger" loading={busy !== undefined} onClick={reject}>
              {x.rejectConfirm}
            </Button>
          </div>
        }
      >
        <div className="flex flex-col gap-4">
          {rejecting ? (
            <p className="text-muted">
              {x.requestTitle(count(rejecting))} · {money(rejecting.total)}
            </p>
          ) : null}
          <div className="flex flex-wrap gap-2">
            {x.quick.map((q) => (
              <Chip key={q} selected={reason === q} onClick={() => setReason(q)}>
                {q}
              </Chip>
            ))}
          </div>
          <Textarea label={x.rejectLabel} hint={x.rejectHint} rows={3} maxLength={200} value={reason} onChange={(e) => setReason(e.target.value)} />
        </div>
      </Modal>
    </Panel>
  );
}

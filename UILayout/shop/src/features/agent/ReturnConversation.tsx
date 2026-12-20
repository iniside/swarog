import { useEffect, useRef, useState } from 'react';
import type { ReactNode } from 'react';
import { Button } from '@kovan/ds/components/Button';
import { Checkbox } from '@kovan/ds/components/Choice';
import { Banner, Skeleton } from '@kovan/ds/components/Feedback';
import { AgentMessage } from '@kovan/ds/components/Platform';
import { Thinking } from '@kovan/ds/components/AgentUI';
import type { Order, ReturnRequest } from '../../api/contract/orders';
import { orders, returnsApi } from '../../api/orders';
import { StateView } from '../../app/StateView';
import { useText, useT } from '../../i18n';
import { agentCareText } from '../../i18n/agentCare';
import type { ReasonId } from '../../i18n/agentCare';
import { useAsync } from '../../lib/useAsync';
import { emit } from '../../state/hood';
import { useThinking } from './useStream';

type Props = { order_id: string; onDone?: (return_id: string) => void };
type Resolution = 'refund' | 'exchange';
type Status = 'idle' | 'sending' | 'failed' | 'done';

const REASONS: ReasonId[] = ['mind', 'damaged', 'described', 'wrong', 'fit', 'late'];

export function ReturnConversation({ order_id, onDone }: Props) {
  const x = useText(agentCareText).returns;
  const state = useAsync(() => orders.get(order_id), [order_id]);
  return (
    <StateView
      state={state}
      reload={state.reload}
      skeleton={
        <div role="status" aria-label={x.thinking} className="flex flex-col gap-3">
          <Skeleton className="h-16 w-2/3" />
          <Skeleton className="ml-auto h-10 w-1/3" />
        </div>
      }
    >
      {(order) => <Conversation order={order} onDone={onDone} />}
    </StateView>
  );
}

function Conversation({ order, onDone }: { order: Order; onDone?: (return_id: string) => void }) {
  const x = useText(agentCareText).returns;
  const common = useText(agentCareText);
  const { pick, money } = useT();
  const lines = order.lines.filter((l) => !l.unavailable);

  const [step, setStep] = useState(0);
  const [draft, setDraft] = useState<string[]>(() => lines.map((l) => l.product_id).slice(0, 1));
  const [selected, setSelected] = useState<string[]>([]);
  const [pickError, setPickError] = useState(false);
  const [reason, setReason] = useState<ReasonId>();
  const [resolution, setResolution] = useState<Resolution>();
  const [status, setStatus] = useState<Status>('idle');
  const [result, setResult] = useState<ReturnRequest>();
  const thinking = useThinking(step, 500);
  const focusRef = useRef<HTMLDivElement>(null);
  const mounted = useRef(false);

  useEffect(() => {
    if (!mounted.current) {
      mounted.current = true;
      return;
    }
    if (!thinking) focusRef.current?.focus();
  }, [step, thinking, status]);

  const chosen = lines.filter((l) => selected.includes(l.product_id));
  const names = chosen.map((l) => (l.quantity > 1 ? `${pick(l.name)} × ${l.quantity}` : pick(l.name))).join(', ');
  const refund = chosen.reduce((sum, l) => sum + l.unit_price * l.quantity, 0);
  const locked = status === 'sending' || status === 'done';

  const confirmItems = () => {
    if (draft.length === 0) {
      setPickError(true);
      return;
    }
    setPickError(false);
    setSelected(draft);
    setStep(1);
  };

  const submit = async () => {
    if (!reason || !resolution) return;
    setStatus('sending');
    const payload = {
      order_id: order.id,
      lines: chosen.map((l) => ({ product_id: l.product_id, quantity: l.quantity })),
      reason: resolution === 'exchange' ? `${agentCareText.en.returns.reasons[reason]} (${agentCareText.en.returns.exchangeNote})` : agentCareText.en.returns.reasons[reason],
    };
    emit({
      name: 'agent.return_confirmed',
      plain: { en: agentCareText.en.returns.draftedPlain, pl: agentCareText.pl.returns.draftedPlain },
      source: 'shop',
      destination: 'swarog',
      path: ['shop', 'swarog'],
      payload: { ...payload, resolution, confirmed_by: 'customer' },
      proposed: true,
    });
    try {
      const created = await returnsApi.create(payload);
      setResult(created);
      setStatus('done');
      emit({
        name: 'return.label_issued',
        plain: { en: agentCareText.en.returns.createdPlain, pl: agentCareText.pl.returns.createdPlain },
        source: 'swarog',
        destination: 'odoo',
        path: ['swarog', 'odoo', 'shop'],
        payload: { return_id: created.id, order_id: order.id, refund_amount: resolution === 'refund' ? created.refund_amount : 0, label: 'parcel_locker' },
        proposed: true,
      });
    } catch {
      setStatus('failed');
    }
  };

  const agent = (children: ReactNode, actions?: ReactNode, current = false) => (
    <div ref={current ? focusRef : undefined} tabIndex={current ? -1 : undefined} className="focus-ring rounded-skin">
      <AgentMessage from="agent" name={common.agent} actions={actions}>
        {children}
      </AgentMessage>
    </div>
  );
  const answer = (text: string, back: number) => (
    <AgentMessage
      from="user"
      name={common.you}
      actions={
        locked ? undefined : (
          <Button variant="ghost" size="sm" onClick={() => setStep(back)} aria-label={`${x.change}: ${text}`}>
            {x.change}
          </Button>
        )
      }
    >
      {text}
    </AgentMessage>
  );
  const asking = (k: number, question: string, actions: ReactNode) =>
    step === k && thinking ? <Thinking label={x.thinking} /> : agent(question, step === k ? actions : undefined, step === k);

  if (lines.length === 0) return <div className="flex flex-col gap-4">{agent(x.noItems)}</div>;

  return (
    <section aria-label={x.title} className="flex flex-col gap-5">
      <h2 className="type-title">{x.title}</h2>
      <div role="log" aria-live="polite" className="flex flex-col gap-5">
        {step === 0 && thinking ? (
          <Thinking label={x.thinking} />
        ) : (
          agent(
            <div className="flex flex-col gap-3">
              <p>{x.askItems(order.number)}</p>
              {step === 0 ? (
                <fieldset className="flex flex-col gap-2">
                  <legend className="sr-only">{x.askItems(order.number)}</legend>
                  {lines.map((l) => (
                    <Checkbox
                      key={l.product_id}
                      label={`${pick(l.name)}${l.quantity > 1 ? ` × ${l.quantity}` : ''} · ${money(l.unit_price * l.quantity)}`}
                      hint={pick(l.detail)}
                      checked={draft.includes(l.product_id)}
                      onChange={(e) => setDraft((d) => (e.target.checked ? [...d, l.product_id] : d.filter((p) => p !== l.product_id)))}
                    />
                  ))}
                  {pickError ? <p className="type-small text-danger">{x.pickAtLeastOne}</p> : null}
                </fieldset>
              ) : null}
            </div>,
            step === 0 ? (
              <Button variant="primary" size="sm" onClick={confirmItems}>
                {x.continue}
              </Button>
            ) : undefined,
            step === 0,
          )
        )}
        {step > 0 ? answer(names, 0) : null}

        {step >= 1
          ? asking(
              1,
              x.askReason,
              REASONS.map((r) => (
                <Button key={r} variant={reason === r ? 'primary' : 'secondary'} size="sm" aria-pressed={reason === r} onClick={() => { setReason(r); setStep(2); }}>
                  {x.reasons[r]}
                </Button>
              )),
            )
          : null}
        {step > 1 && reason ? answer(x.reasons[reason], 1) : null}

        {step >= 2
          ? asking(
              2,
              x.askResolution,
              (['refund', 'exchange'] as const).map((r) => (
                <Button key={r} variant={resolution === r ? 'primary' : 'secondary'} size="sm" aria-pressed={resolution === r} onClick={() => { setResolution(r); setStep(3); }}>
                  {r === 'refund' ? `${x.refund}: ${x.refundHint(money(refund))}` : `${x.exchange}: ${x.exchangeHint}`}
                </Button>
              )),
            )
          : null}
        {step > 2 && resolution ? answer(resolution === 'refund' ? x.refund : x.exchange, 2) : null}

        {step === 3 && reason && resolution
          ? thinking
            ? <Thinking label={x.thinking} />
            : agent(
                <div className="flex flex-col gap-3">
                  <p>{x.summaryIntro}</p>
                  <dl className="grid grid-cols-1 gap-x-4 gap-y-2 type-small sm:grid-cols-3">
                    <dt className="text-muted">{x.summaryItems}</dt>
                    <dd className="sm:col-span-2">{names}</dd>
                    <dt className="text-muted">{x.summaryReason}</dt>
                    <dd className="sm:col-span-2">{x.reasons[reason]}</dd>
                    <dt className="text-muted">{x.summaryOutcome}</dt>
                    <dd className="sm:col-span-2 tabular-nums">{resolution === 'refund' ? x.summaryRefund(money(refund)) : x.summaryExchange}</dd>
                    <dt className="text-muted">{x.summaryShipping}</dt>
                    <dd className="sm:col-span-2">{x.summaryShippingBody}</dd>
                  </dl>
                </div>,
                status === 'done' ? undefined : (
                  <Button variant="primary" size="sm" loading={status === 'sending'} onClick={submit}>
                    {status === 'sending' ? x.sending : x.confirm}
                  </Button>
                ),
                status === 'idle' || status === 'failed',
              )
          : null}

        {status === 'failed' ? (
          <Banner tone="danger" title={x.failedTitle} action={<Button variant="secondary" size="sm" onClick={submit}>{x.retry}</Button>}>
            {x.failedBody}
          </Banner>
        ) : null}

        {status === 'done' && result
          ? agent(
              <div className="flex flex-col gap-1">
                <p className="font-semibold">{x.done(result.id)}</p>
                <p className="type-small text-muted">{x.doneBody}</p>
              </div>,
              onDone ? (
                <Button variant="primary" size="sm" onClick={() => onDone(result.id)}>
                  {x.track}
                </Button>
              ) : undefined,
              true,
            )
          : null}
      </div>
    </section>
  );
}

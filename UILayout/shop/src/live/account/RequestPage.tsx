/** One request for approval as its buyer sees it, and what they can do about it now. */
import { useCallback, useEffect, useState } from 'react';
import type { ReactNode } from 'react';
import { Link, useLocation, useNavigate, useParams } from 'react-router';
import { Button, buttonClass } from '@kovan/ds/components/Button';
import { OrderSummary } from '@kovan/ds/components/Commerce';
import { Banner, Skeleton } from '@kovan/ds/components/Feedback';
import { useI18n, useText } from '../../i18n/core';
import { approvalProblem, getApproval, REQUESTS_PAGE, revisable, withdrawable, withdrawApproval } from '../approvals';
import type { Approval, ApprovalProblem } from '../approvals';
import { approvalText } from '../approvalText';
import { checkoutText } from '../checkout/text';
import { loadCompanies, useCompany } from '../company';
import type { Company } from '../company';
import { useNetGross } from '../CompanyParts';
import { companyText } from '../companyText';
import { localized } from '../family';
import { orderText } from '../orderText';
import { useMemberRead } from '../useMemberRead';
import { CompanyLines } from './CompanyLines';
import { useSaveForm } from './Form';
import { FormDialog } from './FormDialog';
import { RequestEditor } from './RequestEditor';
import { RequestState, Told } from './RequestParts';
import { useAccount } from './session';

export function RequestPage() {
  const x = useText(approvalText);
  const { userId } = useAccount();
  const { companyId = '', id = '' } = useParams();
  const { companies, read } = useCompany();
  const company = companies.find((one) => one.id === companyId);
  if (company) return <Request key={`${userId} ${companyId} ${id}`} company={company} id={id} />;
  if (read === 'failed') return <Failed retry={() => void loadCompanies()} />;
  return read === 'ready' ? <None /> : <Skeleton className="h-64 w-full" label={x.loading} />;
}

function Failed({ retry }: { retry: () => void }) {
  const x = useText(approvalText);
  return (
    <Banner tone="danger" title={x.failed} action={<Button variant="secondary" onClick={retry}>{x.retry}</Button>}>
      {x.failedBody}
    </Banner>
  );
}

function Back() {
  const x = useText(approvalText);
  return (
    <Link to={REQUESTS_PAGE} className={buttonClass({ variant: 'secondary', className: 'self-start' })}>
      {x.back}
    </Link>
  );
}

function None() {
  const x = useText(approvalText);
  return (
    <>
      <h1 className="type-display-lg">{x.none}</h1>
      <p className="max-w-prose">{x.noneBody}</p>
      <Back />
    </>
  );
}

type Done = 'sent' | 'revised' | 'taken' | 'moved';

function Request({ company, id }: { company: Company; id: string }) {
  const x = useText(approvalText);
  const { userId } = useAccount();
  const { state, pathname } = useLocation();
  const navigate = useNavigate();
  const sent = (state as { sent?: boolean } | null)?.sent === true;
  const [done, setDone] = useState<{ what: Done } | undefined>(sent ? { what: 'sent' } : undefined);
  const [open, setOpen] = useState<'change' | 'withdraw'>();
  const load = useCallback(() => getApproval(company.id, id, userId), [company.id, id, userId]);
  const { read, data: request, reload, put } = useMemberRead(load);
  // A reload of the page does not tell it again.
  useEffect(() => {
    if (sent) void navigate(pathname, { replace: true, state: null });
  }, [sent, pathname, navigate]);

  if (read === 'shut') return <None />;
  const told = {
    sent: [x.sent, x.sentBody],
    revised: [x.revised, x.revisedBody],
    taken: [x.taken, undefined],
    moved: [x.moved, x.movedBody],
  }[done?.what ?? 'sent'];
  const answered = (what: Done) => (next: Approval) => {
    put(next);
    setOpen(undefined);
    setDone({ what });
  };
  const moved = async () => {
    await reload();
    if (open === 'withdraw') setOpen(undefined);
    setDone({ what: 'moved' });
  };
  return (
    <>
      <Told of={done}>
        <Banner tone={done?.what === 'moved' ? 'warning' : 'success'} title={told[0]!}>
          {told[1]}
        </Banner>
      </Told>
      {read === 'loading' && <Skeleton className="h-64 w-full" label={x.loading} />}
      {read === 'failed' && <Failed retry={() => void reload()} />}
      {read === 'stale' && (
        <Banner tone="warning" title={x.stale} action={<Button variant="secondary" onClick={() => void reload()}>{x.retry}</Button>}>
          {x.failedBody}
        </Banner>
      )}
      {request && (
        <Shown request={request} company={company}>
          {open === 'change' && revisable(request.state) ? (
            <RequestEditor key={request.revision} companyId={company.id} request={request} onSent={answered('revised')} onChanged={() => void moved()} onClose={() => setOpen(undefined)} />
          ) : (
            <div className="flex flex-wrap gap-2">
              {revisable(request.state) && (
                <Button
                  onClick={() => {
                    setDone(undefined);
                    setOpen('change');
                  }}
                >
                  {x.change}
                </Button>
              )}
              {withdrawable(request.state) && (
                <Button variant="ghost" onClick={() => setOpen('withdraw')}>
                  {x.withdraw}
                </Button>
              )}
              {request.state === 'ordered' && request.orderId !== undefined && (
                <Link to={`/orders/${encodeURIComponent(request.orderId)}`} className={buttonClass({ variant: 'secondary' })}>
                  {x.toOrder}
                </Link>
              )}
            </div>
          )}
          {open === 'withdraw' && withdrawable(request.state) && <WithdrawDialog companyId={company.id} request={request} onDone={answered('taken')} onChanged={moved} onClose={() => setOpen(undefined)} />}
        </Shown>
      )}
      <Back />
    </>
  );
}

/** `children` are what can be done about it. */
function Shown({ request, company, children }: { request: Approval; company: Company; children: ReactNode }) {
  const x = useText(approvalText);
  const o = useText(orderText);
  const c = useText(checkoutText);
  const y = useText(companyText);
  const { lang, moneyIn, date } = useI18n();
  const { state, revision, currency, delivery, decision, note, limit, expiresAt, createdAt, askedAt } = request;
  const both = useNetGross(currency);
  const money = (minor: number) => moneyIn(minor, currency);
  const until = expiresAt === undefined ? undefined : revisable(state) ? x.waitsUntil(date(expiresAt)) : state === 'approved' ? x.goodUntil(date(expiresAt)) : undefined;
  return (
    <>
      <h1 className="break-words type-display-lg">{x.one(createdAt === undefined ? request.id : date(createdAt))}</h1>
      <div className="flex flex-col items-start gap-2">
        <RequestState state={state} />
        <p>{y.listFor(company.name)}</p>
        {revision > 1 && <p className="type-small text-muted">{[x.revision(revision), askedAt !== undefined && date(askedAt)].filter(Boolean).join(' · ')}</p>}
        <p className="max-w-prose">{[x.bodies[state], until].filter(Boolean).join(' ')}</p>
      </div>
      {decision && (
        <section aria-label={x.answer} className="flex flex-col gap-1">
          <h2 className="type-title">{x.answer}</h2>
          {decision.at !== undefined && <p className="type-small text-muted">{date(decision.at)}</p>}
          <p className="max-w-prose whitespace-pre-wrap break-words">{decision.comment ?? x.noComment}</p>
        </section>
      )}
      {children}
      {note && (
        <section aria-label={x.yourNote} className="flex flex-col gap-1">
          <h2 className="type-title">{x.yourNote}</h2>
          <p className="max-w-prose whitespace-pre-wrap break-words">{note}</p>
        </section>
      )}
      <CompanyLines title={o.products} lines={request.lines} currency={currency} />
      <OrderSummary
        title={o.summary}
        rows={[
          { label: y.sumGross, value: money(request.productsTotal) },
          ...(delivery ? [{ label: `${o.delivery}: ${localized(delivery.names, lang, delivery.key)}`, value: delivery.price === 0 ? o.free : both(delivery.net, delivery.price) }] : []),
          { label: y.netTotal, value: money(request.netTotal) },
        ]}
        totalLabel={y.toPay}
        total={money(request.total)}
        totalNote={c.vatIncluded(money(request.total - request.netTotal))}
      />
      <div className="flex max-w-prose flex-col gap-1 type-small text-muted">
        {limit && <p>{x.limitThen(moneyIn(limit.amount, limit.currency))}</p>}
        {withdrawable(state) && <p>{x.notHeld}</p>}
      </div>
    </>
  );
}

function WithdrawDialog({ companyId, request, onDone, onChanged, onClose }: { companyId: string; request: Approval; onDone: (request: Approval) => void; onChanged: () => Promise<void>; onClose: () => void }) {
  const x = useText(approvalText);
  const { userId } = useAccount();
  const [why, setWhy] = useState<ApprovalProblem>();
  const [moving, setMoving] = useState(false);
  const form = useSaveForm({
    check: () => ({}),
    save: async () => {
      try {
        onDone(await withdrawApproval(companyId, request, userId));
      } catch (error) {
        const found = approvalProblem(error);
        setWhy(found);
        if (found === 'changed' || found === 'absent') {
          setMoving(true);
          void onChanged();
        }
        throw error;
      }
    },
    saved: () => undefined,
    refused: () => undefined,
  });
  return (
    <FormDialog
      id="withdraw-request"
      title={x.withdrawTitle}
      submit={x.withdraw}
      danger
      form={form}
      busy={form.busy || moving}
      problem={why === undefined || moving || form.busy ? undefined : why === 'lost' ? { title: x.withdrawUnsure, body: x.withdrawUnsureBody } : { title: x.notWithdrawn, body: x.problems[why] }}
      onClose={onClose}
    >
      <p>{x.withdrawBody}</p>
    </FormDialog>
  );
}

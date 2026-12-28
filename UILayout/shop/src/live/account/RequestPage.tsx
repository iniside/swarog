/** One request for approval as its buyer sees it, and what they can do about it now. */
import { useCallback, useEffect, useRef, useState } from 'react';
import type { ReactNode } from 'react';
import { Link, useLocation, useNavigate, useParams } from 'react-router';
import { Button, buttonClass } from '@kovan/ds/components/Button';
import { OrderSummary } from '@kovan/ds/components/Commerce';
import { Banner, Skeleton } from '@kovan/ds/components/Feedback';
import { useI18n, useText } from '../../i18n/core';
import { approvalProblem, getApproval, REQUESTS_PAGE, revisable, withdrawable, withdrawApproval } from '../approvals';
import type { Approval, ApprovalProblem } from '../approvals';
import { approvalText } from '../approvalText';
import type { RequestWords } from '../approvalText';
import { checkoutText } from '../checkout/text';
import { loadCompanies, useCompany } from '../company';
import type { Company } from '../company';
import { useNetGross } from '../CompanyParts';
import { companyText } from '../companyText';
import { localized } from '../family';
import { loadMemberships } from '../memberships';
import { orderText } from '../orderText';
import { requestCheckout } from '../requestOrder';
import { useMemberRead } from '../useMemberRead';
import { CompanyLines } from './CompanyLines';
import { useSaveForm } from './Form';
import { FormDialog } from './FormDialog';
import { RequestEditor } from './RequestEditor';
import { RequestState, Told } from './RequestParts';
import { useAccount } from './session';

/** `unsure`: the roles did not load, so somebody who oversees the company may be here too. */
export function RequestPage({ unsure }: { unsure: boolean }) {
  const x = useText(approvalText);
  const { userId } = useAccount();
  const { companyId = '', id = '' } = useParams();
  const { companies, read } = useCompany();
  const company = companies.find((one) => one.id === companyId);
  if (company) return <Request key={`${userId} ${companyId} ${id}`} company={company} id={id} unsure={unsure} />;
  const again = () => {
    void loadMemberships();
    void loadCompanies();
  };
  if (read === 'failed' || (read === 'ready' && unsure)) return <Failed retry={again} />;
  return read === 'ready' ? <None /> : <Skeleton className="h-64 w-full" label={x.loading} />;
}

export function Failed({ retry }: { retry: () => void }) {
  const x = useText(approvalText);
  return (
    <Banner tone="danger" title={x.failed} action={<Button variant="secondary" onClick={retry}>{x.retry}</Button>}>
      {x.failedBody}
    </Banner>
  );
}

/** The last read failed and an earlier one is shown. */
export function Stale({ retry }: { retry: () => void }) {
  const x = useText(approvalText);
  return (
    <Banner tone="warning" title={x.stale} action={<Button variant="secondary" onClick={retry}>{x.retry}</Button>}>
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

export function None() {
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

export function Request({ company, id, unsure = false }: { company: Company; id: string; unsure?: boolean }) {
  const x = useText(approvalText);
  const { userId } = useAccount();
  const { state, pathname } = useLocation();
  const navigate = useNavigate();
  const sent = (state as { sent?: boolean } | null)?.sent === true;
  const [done, setDone] = useState<{ what: Done } | undefined>(sent ? { what: 'sent' } : undefined);
  /** `seen` is the request the buyer read before the question: only that one is withdrawn. */
  const [open, setOpen] = useState<'change' | { seen: Approval }>();
  const load = useCallback(() => getApproval(company.id, id, userId), [company.id, id, userId]);
  const { read, data: request, reload, put } = useMemberRead(load);
  const title = useRef<HTMLHeadingElement>(null);
  const ways = useRef<HTMLDivElement>(null);
  const left = useRef(false);
  // The button pressed is gone with the change of the view.
  useEffect(() => {
    if (open === 'change') title.current?.focus();
    else if (left.current) ways.current?.querySelector('button')?.focus();
    left.current = false;
  }, [open]);
  // A reload of the page does not tell it again.
  useEffect(() => {
    if (sent) void navigate(pathname, { replace: true, state: null });
  }, [sent, pathname, navigate]);

  if (read === 'shut') return unsure ? <Failed retry={() => void loadMemberships().then(reload)} /> : <None />;
  const told = {
    sent: [x.sent, x.sentBody],
    revised: [x.revised, x.revisedBody],
    taken: [x.taken, undefined],
    moved: [x.moved, read === 'ready' ? x.movedBody : undefined],
  }[done?.what ?? 'sent'];
  const answered = (what: Done) => (next: Approval) => {
    put(next);
    setOpen(undefined);
    setDone({ what });
  };
  const outdated = () => {
    setOpen(undefined);
    setDone({ what: 'moved' });
  };
  const moved = async () => {
    await reload();
    if (open === 'change') setDone({ what: 'moved' });
    else outdated();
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
      {read === 'stale' && <Stale retry={() => void reload()} />}
      {request && (
        <Shown request={request} company={company}>
          {open === 'change' && revisable(request.state) ? (
            <RequestEditor
              key={request.revision}
              companyId={company.id}
              request={request}
              onSent={answered('revised')}
              onChanged={() => void moved()}
              title={title}
              onClose={() => {
                left.current = true;
                setOpen(undefined);
              }}
            />
          ) : (
            <div ref={ways} className="flex flex-wrap gap-2">
              {request.state === 'approved' && (
                <Link to={requestCheckout(company.id, request.id)} className={buttonClass({ variant: 'primary' })}>
                  {x.orderNow}
                </Link>
              )}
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
                <Button variant="ghost" onClick={() => setOpen({ seen: request })}>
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
          {typeof open === 'object' && (
            <WithdrawDialog
              companyId={company.id}
              request={open.seen}
              outdated={request.revision !== open.seen.revision || request.state !== open.seen.state}
              onDone={answered('taken')}
              onChanged={moved}
              onOutdated={outdated}
              onClose={() => setOpen(undefined)}
            />
          )}
        </Shown>
      )}
      <Back />
    </>
  );
}

interface ShownProps {
  request: Approval;
  company: Company;
  /** For somebody else than the buyer. */
  words?: RequestWords;
  sentBy?: string;
  decidedBy?: string;
  /** What can be done about it. */
  children: ReactNode;
}

export function Shown({ request, company, words, sentBy, decidedBy, children }: ShownProps) {
  const x = useText(approvalText);
  const w = words ?? x;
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
        {sentBy && <p className="break-words">{sentBy}</p>}
        {revision > 1 && <p className="type-small text-muted">{[x.revision(revision), askedAt !== undefined && date(askedAt)].filter(Boolean).join(' · ')}</p>}
        <p className="max-w-prose">{[w.bodies[state], until].filter(Boolean).join(' ')}</p>
      </div>
      {decision && (
        <section aria-label={x.answer} className="flex flex-col gap-1">
          <h2 className="type-title">{x.answer}</h2>
          {decision.at !== undefined && <p className="type-small text-muted">{date(decision.at)}</p>}
          {decidedBy && <p className="break-words type-small">{decidedBy}</p>}
          <p className="max-w-prose whitespace-pre-wrap break-words">{decision.comment ?? x.noComment}</p>
        </section>
      )}
      {children}
      {note && (
        <section aria-label={w.yourNote} className="flex flex-col gap-1">
          <h2 className="type-title">{w.yourNote}</h2>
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
        {limit && <p>{w.limitThen(moneyIn(limit.amount, limit.currency))}</p>}
        {withdrawable(state) && <p>{w.notHeld}</p>}
      </div>
    </>
  );
}

interface WithdrawProps {
  companyId: string;
  /** As the buyer saw it before the question. */
  request: Approval;
  /** The page has read that it does not stand so any more. */
  outdated: boolean;
  onDone: (request: Approval) => void;
  onChanged: () => Promise<void>;
  onOutdated: () => void;
  onClose: () => void;
}

function WithdrawDialog({ companyId, request, outdated, onDone, onChanged, onOutdated, onClose }: WithdrawProps) {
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
  // An answer still on its way tells more than the read.
  const over = outdated && !form.busy && !moving;
  useEffect(() => {
    if (over) onOutdated();
    // Once, as the read tells it.
  }, [over]);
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

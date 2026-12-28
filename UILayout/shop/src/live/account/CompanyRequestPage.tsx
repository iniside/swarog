/** One request for approval, at one address for its buyer and for those who oversee the company; a manager decides here. */
import { useCallback, useState } from 'react';
import { Link, useParams } from 'react-router';
import { Button, buttonClass } from '@kovan/ds/components/Button';
import { Banner, Skeleton } from '@kovan/ds/components/Feedback';
import { useText } from '../../i18n/core';
import type { Approval } from '../approvals';
import { approvalText } from '../approvalText';
import { companyRequestsPage, getRequest } from '../decisions';
import type { Verdict } from '../decisions';
import { decisionText } from '../decisionText';
import { buys, loadMemberships, manages, useOverseen } from '../memberships';
import type { Membership } from '../memberships';
import { usePeople } from '../people';
import { useMemberRead } from '../useMemberRead';
import { useNameOf } from './CompanyOrders';
import { DecisionDialog } from './DecisionDialog';
import { Failed, Request, RequestPage, Shown, Stale } from './RequestPage';
import { Told } from './RequestParts';
import { useAccount } from './session';

export function AnyRequestPage() {
  const { loading } = useText(approvalText);
  const { userId } = useAccount();
  const { companyId = '', id = '' } = useParams();
  const { company, read } = useOverseen(companyId);
  if (company) return <Overseen key={`${userId} ${companyId} ${id}`} company={company} id={id} />;
  if (read === 'waiting') return <Skeleton className="h-64 w-full" label={loading} />;
  return <RequestPage unsure={read === 'unsure'} />;
}

function Overseen({ company, id }: { company: Membership; id: string }) {
  const x = useText(decisionText);
  const y = useText(approvalText);
  const { userId } = useAccount();
  const nameOf = useNameOf(usePeople(company.id, userId, company.role));
  const load = useCallback(() => getRequest(company.id, id, userId), [company.id, id, userId]);
  const { read, data: request, reload, put } = useMemberRead(load);
  /** `seen` is the request the manager read before the question: the decision is about that one, whatever is read meanwhile. */
  const [deciding, setDeciding] = useState<{ verdict: Verdict; seen: Approval }>();
  /** What was typed for a decision that came too late. */
  const [draft, setDraft] = useState('');
  const [told, setTold] = useState<{ what: Verdict | 'moved' }>();

  // Nobody decides about their own request: a manager who sent it as a buyer has the page of the buyer.
  if (request?.userId === userId && buys(company.role)) return <Request company={company} id={id} />;
  const back = (
    <Link to={companyRequestsPage(company.id)} className={buttonClass({ variant: 'secondary', className: 'self-start' })}>
      {x.back}
    </Link>
  );
  if (read === 'shut') {
    return (
      <>
        <h1 className="type-display-lg">{y.none}</h1>
        <p className="max-w-prose">{x.noneBody}</p>
        {back}
      </>
    );
  }
  const start = (verdict: Verdict) => () => {
    setTold(undefined);
    setDeciding(request && { verdict, seen: request });
  };
  const moved = (comment: string) => {
    setDraft(comment);
    setDeciding(undefined);
    setTold({ what: 'moved' });
  };
  const done = (what: Verdict) => (next: Approval) => {
    put(next);
    setDraft('');
    setDeciding(undefined);
    setTold({ what });
  };
  const buyer = request && nameOf(request.userId);
  const decider = request?.decision?.by && nameOf(request.decision.by);
  // After a lost answer the store takes another comment for another decision, though the first one is there.
  const own = request?.decision?.by === userId;
  const waits = request?.state === 'waiting' && manages(company.role);
  return (
    <>
      <Told of={told}>
        {told?.what === 'moved' ? (
          <Banner tone="warning" title={read !== 'ready' ? x.movedUnread : own ? x.decidedAlready : x.moved}>
            {read === 'ready' && (own ? x.decidedAlreadyBody : y.movedBody)}
          </Banner>
        ) : (
          told && (
            <Banner tone="success" title={x.done[told.what]}>
              {x.doneBody[told.what]}
            </Banner>
          )
        )}
      </Told>
      {read === 'loading' && <Skeleton className="h-64 w-full" label={y.loading} />}
      {read === 'failed' && <Failed retry={() => void reload()} />}
      {read === 'stale' && <Stale retry={() => void reload()} />}
      {request && (
        <Shown request={request} company={company} words={x.words} sentBy={buyer && x.by(buyer)} decidedBy={decider && x.decidedBy(decider)}>
          {waits && (
            <div className="flex flex-wrap gap-2">
              <Button onClick={start('approved')}>{x.approve}</Button>
              <Button variant="secondary" onClick={start('changes_wanted')}>
                {x.change}
              </Button>
              <Button variant="ghost" onClick={start('rejected')}>
                {x.reject}
              </Button>
            </div>
          )}
          {request.state === 'ordered' && request.orderId !== undefined && (
            <Link to={`/account/company/${encodeURIComponent(company.id)}/orders/${encodeURIComponent(request.orderId)}`} className={buttonClass({ variant: 'secondary', className: 'self-start' })}>
              {y.toOrder}
            </Link>
          )}
          {deciding && (
            <DecisionDialog
              companyId={company.id}
              request={deciding.seen}
              outdated={request.revision !== deciding.seen.revision || request.state !== deciding.seen.state}
              verdict={deciding.verdict}
              draft={draft}
              onDone={done(deciding.verdict)}
              readAgain={reload}
              onMoved={moved}
              onClose={(refused) => {
                setDraft('');
                setDeciding(undefined);
                if (!refused) return;
                void loadMemberships();
                void reload();
              }}
            />
          )}
        </Shown>
      )}
      {back}
    </>
  );
}

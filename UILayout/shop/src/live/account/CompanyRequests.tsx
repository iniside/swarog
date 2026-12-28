/** The requests for approval of everybody in a company, for its managers and accountants. */
import { useCallback } from 'react';
import { Link, useParams, useSearchParams } from 'react-router';
import { Button, buttonClass } from '@kovan/ds/components/Button';
import { Segmented } from '@kovan/ds/components/Choice';
import { Badge, Banner, Skeleton } from '@kovan/ds/components/Feedback';
import { Empty } from '../../app/StateView';
import { useText } from '../../i18n/core';
import { approvalText } from '../approvalText';
import { companyText } from '../companyText';
import { companyRequestsPage, countWaiting, decisionProblem, listRequests } from '../decisions';
import { decisionText } from '../decisionText';
import { companyPage, loadMemberships, manages, useOverseen } from '../memberships';
import type { Membership } from '../memberships';
import { usePeople } from '../people';
import { useMemberRead } from '../useMemberRead';
import { useProblemPages } from '../useOrderPages';
import { useNameOf } from './CompanyOrders';
import { OrderList } from './OrderList';
import { Failed } from './RequestPage';
import { RequestRow } from './RequestParts';
import { useAccount } from './session';

export function CompanyRequestsPage() {
  const x = useText(decisionText);
  const { title, loading } = useText(approvalText);
  const { listFor } = useText(companyText);
  const { companyId = '' } = useParams();
  const { company, read } = useOverseen(companyId);
  if (!company && read === 'waiting') return <Skeleton className="h-64 w-full" label={loading} />;
  if (!company && read === 'unsure') return <Failed retry={() => void loadMemberships()} />;
  return (
    <>
      <div className="flex flex-col gap-2">
        <h1 className="type-display-lg">{company ? title : x.onlyOverseers}</h1>
        <p className="max-w-prose text-muted">{company ? x.lead : x.onlyOverseersBody}</p>
        {company && <p>{listFor(company.name)}</p>}
      </div>
      {company && <CompanyRequests company={company} />}
      <Link to={companyPage(companyId)} className={buttonClass({ variant: 'secondary', className: 'self-start' })}>
        {x.toCompany}
      </Link>
    </>
  );
}

/** Starts from those that wait; the address keeps the choice, so the way back from a request finds it. */
export function CompanyRequests({ company }: { company: Membership }) {
  const x = useText(decisionText);
  const { userId } = useAccount();
  const [params, setParams] = useSearchParams();
  const nameOf = useNameOf(usePeople(company.id, userId, company.role));
  const shown = params.get('show') === 'all' ? 'all' : 'waiting';
  return (
    <>
      <Segmented
        label={x.show}
        className="self-start"
        value={shown}
        onChange={(next) => setParams(next === 'all' ? { show: 'all' } : {}, { replace: true })}
        options={[
          { value: 'waiting', label: x.waiting },
          { value: 'all', label: x.all },
        ]}
      />
      <Requests key={shown} companyId={company.id} waiting={shown === 'waiting'} nameOf={nameOf} />
    </>
  );
}

function Requests({ companyId, waiting, nameOf }: { companyId: string; waiting: boolean; nameOf: (userId: string) => string | undefined }) {
  const x = useText(decisionText);
  const { title, retry } = useText(approvalText);
  const { userId } = useAccount();
  const load = useCallback(
    async (cursor: string) => {
      try {
        return await listRequests(companyId, waiting ? 'waiting' : undefined, cursor, userId);
      } catch (error) {
        if (decisionProblem(error) === 'shut') void loadMemberships();
        throw error;
      }
    },
    [companyId, waiting, userId],
  );
  const { pages, problem } = useProblemPages(load, decisionProblem);
  if (problem === 'absent' && !pages.shown) return <Empty title={x.unsupported} body={x.unsupportedBody} />;
  if (problem === 'shut') {
    return (
      <Banner tone="warning" title={x.shut} action={<Button variant="secondary" onClick={pages.retry}>{retry}</Button>}>
        {x.shutBody}
      </Banner>
    );
  }
  return (
    <OrderList
      pages={pages}
      label={title}
      failed={x.listFailed}
      empty={waiting ? <Empty title={x.noneWaiting} body={x.noneWaitingBody} /> : <Empty title={x.empty} body={x.emptyBody} />}
      row={(request) => {
        const name = nameOf(request.userId);
        return <RequestRow request={request} companyId={companyId} by={name === undefined ? undefined : x.by(name)} />;
      }}
    />
  );
}

/** The way to them from the page of the company; it tells a manager how many wait. */
export function RequestsWay({ company }: { company: Membership }) {
  const { title } = useText(approvalText);
  return (
    <Link to={companyRequestsPage(company.id)} className={buttonClass({ variant: 'secondary' })}>
      {title}
      {manages(company.role) && <WaitingCount key={company.id} companyId={company.id} />}
    </Link>
  );
}

function WaitingCount({ companyId }: { companyId: string }) {
  const x = useText(decisionText);
  const { userId } = useAccount();
  const load = useCallback(() => countWaiting(companyId, userId), [companyId, userId]);
  const { read, data } = useMemberRead(load);
  if (read === 'failed') return <span className="type-caption text-muted">({x.countFailed})</span>;
  return data ? <Badge tone="accent">{x.count(data)}</Badge> : null;
}

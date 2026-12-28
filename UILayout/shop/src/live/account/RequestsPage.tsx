/** The buyer's own requests for approval, for the company chosen in the header. */
import { useCallback, useState } from 'react';
import { Link } from 'react-router';
import { Button } from '@kovan/ds/components/Button';
import { Banner } from '@kovan/ds/components/Feedback';
import { OrderCard } from '@kovan/ds/components/Orders';
import { Empty } from '../../app/StateView';
import { useI18n, useText } from '../../i18n/core';
import { approvalProblem, listApprovals, requestPage } from '../approvals';
import type { Approval, ApprovalProblem } from '../approvals';
import { approvalText } from '../approvalText';
import type { Company } from '../company';
import { companyText } from '../companyText';
import { useOrderPages } from '../useOrderPages';
import { ForBuyers } from './ForBuyers';
import { OrderList, ProductNames } from './OrderList';
import { RequestState } from './RequestParts';
import { useAccount } from './session';

export function RequestsPage() {
  const x = useText(approvalText);
  return (
    <ForBuyers title={x.title} lead={x.lead}>
      {(company) => <Requests company={company} />}
    </ForBuyers>
  );
}

function Requests({ company }: { company: Company }) {
  const x = useText(approvalText);
  const { userId } = useAccount();
  const [problem, setProblem] = useState<ApprovalProblem>();
  const load = useCallback(
    async (cursor: string) => {
      try {
        const page = await listApprovals(company.id, cursor, userId);
        setProblem(undefined);
        return page;
      } catch (error) {
        setProblem(approvalProblem(error));
        throw error;
      }
    },
    [company.id, userId],
  );
  const pages = useOrderPages(load);
  if (problem === 'absent' && !pages.shown) return <Empty title={x.unsupported} body={x.unsupportedBody} />;
  if (problem === 'notAllowed') {
    return (
      <Banner tone="warning" title={x.shut} action={<Button variant="secondary" onClick={pages.retry}>{x.retry}</Button>}>
        {x.shutBody}
      </Banner>
    );
  }
  return <OrderList pages={pages} label={x.title} failed={x.listFailed} empty={<Empty title={x.empty} body={x.emptyBody} />} row={(request) => <Row request={request} companyId={company.id} />} />;
}

function Row({ request, companyId }: { request: Approval; companyId: string }) {
  const x = useText(approvalText);
  const y = useText(companyText);
  const { moneyIn, date } = useI18n();
  const { id, state, revision, currency, createdAt, lines } = request;
  return (
    <OrderCard
      title={
        <Link to={requestPage(companyId, id)} className="focus-ring inline-flex min-h-11 items-center rounded-sm underline hover:text-accent">
          {x.one(createdAt === undefined ? id : date(createdAt))}
        </Link>
      }
      date={revision > 1 ? x.revision(revision) : ''}
      pills={<RequestState state={state} />}
      thumbnails={
        <div className="flex min-w-0 flex-col gap-1">
          <ProductNames lines={lines} />
        </div>
      }
      total={[y.net(moneyIn(request.netTotal, currency)), y.gross(moneyIn(request.total, currency))].join(' · ')}
    />
  );
}

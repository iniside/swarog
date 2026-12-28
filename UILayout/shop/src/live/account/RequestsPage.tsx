/** The requests for approval of the company chosen in the header: the buyer's own, or everybody's for who oversees it. */
import { useCallback } from 'react';
import { Button } from '@kovan/ds/components/Button';
import { Banner, Skeleton } from '@kovan/ds/components/Feedback';
import { Empty } from '../../app/StateView';
import { useText } from '../../i18n/core';
import { approvalProblem, listApprovals } from '../approvals';
import { approvalText } from '../approvalText';
import { useCompany } from '../company';
import type { Company } from '../company';
import { decisionText } from '../decisionText';
import { useOverseen } from '../memberships';
import { useProblemPages } from '../useOrderPages';
import { CompanyRequests } from './CompanyRequests';
import { ForBuyers } from './ForBuyers';
import { OrderList } from './OrderList';
import { RequestRow } from './RequestParts';
import { useAccount } from './session';

export function RequestsPage() {
  const x = useText(approvalText);
  const { lead } = useText(decisionText);
  const { companyId } = useCompany();
  const { company: overseen, read } = useOverseen(companyId);
  return (
    <ForBuyers title={x.title} lead={overseen ? lead : x.lead}>
      {(company) => (overseen ? <CompanyRequests company={overseen} /> : read === 'waiting' ? <Skeleton className="h-40 w-full" label={x.loading} /> : <Requests company={company} />)}
    </ForBuyers>
  );
}

function Requests({ company }: { company: Company }) {
  const x = useText(approvalText);
  const { userId } = useAccount();
  const load = useCallback((cursor: string) => listApprovals(company.id, cursor, userId), [company.id, userId]);
  const { pages, problem } = useProblemPages(load, approvalProblem);
  if (problem === 'absent' && !pages.shown) return <Empty title={x.unsupported} body={x.unsupportedBody} />;
  if (problem === 'notAllowed') {
    return (
      <Banner tone="warning" title={x.shut} action={<Button variant="secondary" onClick={pages.retry}>{x.retry}</Button>}>
        {x.shutBody}
      </Banner>
    );
  }
  return <OrderList pages={pages} label={x.title} failed={x.listFailed} empty={<Empty title={x.empty} body={x.emptyBody} />} row={(request) => <RequestRow request={request} companyId={company.id} />} />;
}

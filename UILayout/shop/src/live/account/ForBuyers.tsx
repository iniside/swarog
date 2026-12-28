/** The frame of the pages that order for a company: only a person who may buy for the one chosen in the header gets past it. */
import { Fragment, useRef } from 'react';
import type { ReactNode } from 'react';
import { Button } from '@kovan/ds/components/Button';
import { Banner, Skeleton } from '@kovan/ds/components/Feedback';
import { Empty } from '../../app/StateView';
import { useText } from '../../i18n/core';
import { buyersText } from '../buyersText';
import { chooseCompany, companyLabel, loadCompanies, useCompany } from '../company';
import type { Company } from '../company';
import { companyText } from '../companyText';
import { useMemberships } from '../memberships';
import { useAccount } from './session';

/** `children` are mounted anew for another company or user, so nothing of the earlier one stays. */
export function ForBuyers({ title, lead, children }: { title: string; lead: string; children: (company: Company) => ReactNode }) {
  const { userId } = useAccount();
  const { company } = useCompany();
  const heading = useRef<HTMLHeadingElement>(null);
  return (
    <>
      <div className="flex flex-col gap-2">
        <h1 ref={heading} tabIndex={-1} className="focus-ring rounded-sm type-display-lg">
          {title}
        </h1>
        <p className="text-muted">{lead}</p>
      </div>
      {company ? <Fragment key={`${userId} ${company.id}`}>{children(company)}</Fragment> : <NoCompany chosen={() => heading.current?.focus()} />}
    </>
  );
}

function NoCompany({ chosen }: { chosen: () => void }) {
  const x = useText(buyersText);
  const c = useText(companyText);
  const { companies, companyId, read } = useCompany();
  const { items: memberships } = useMemberships();
  // The notice above every page says that the chosen company was not read, and offers the ways on.
  if (companyId !== undefined && read === 'failed') return null;
  if (companyId === undefined && companies.length > 0) {
    return (
      <Banner
        tone="info"
        title={x.choose}
        action={
          <div className="flex flex-wrap gap-2">
            {companies.map((one) => (
              <Button
                key={one.id}
                variant="secondary"
                onClick={() => {
                  chooseCompany(one.id);
                  chosen();
                }}
              >
                {x.orderFor(companyLabel(one, companies))}
              </Button>
            ))}
          </div>
        }
      >
        {x.chooseBody}
      </Banner>
    );
  }
  if (read === 'failed') {
    return (
      <Banner tone="danger" title={c.unread} action={<Button variant="secondary" onClick={() => void loadCompanies()}>{c.retry}</Button>}>
        {x.failedBody}
      </Banner>
    );
  }
  if (companyId === undefined && read === 'ready') return <Empty title={x.none} body={memberships.length > 0 ? x.accountantBody : x.noneBody} />;
  return <Skeleton className="h-64 w-full" label={x.loading} />;
}

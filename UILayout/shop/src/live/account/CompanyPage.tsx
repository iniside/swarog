/** The company of the customer: its details, their role and limit, and for those who see them its people. */
import { useEffect, useRef, useState } from 'react';
import { Link, useSearchParams } from 'react-router';
import { CompanyCard, RoleBadge } from '@kovan/ds/components/Business';
import { Button, buttonClass } from '@kovan/ds/components/Button';
import { Banner, Skeleton } from '@kovan/ds/components/Feedback';
import { Select } from '@kovan/ds/components/Field';
import { Empty, NotFound } from '../../app/StateView';
import { useI18n, useText } from '../../i18n/core';
import { REQUESTS_PAGE } from '../approvals';
import { approvalText } from '../approvalText';
import { bulkText } from '../bulkText';
import { chooseCompany, companyLabel, useCompany } from '../company';
import { companyOrdersText } from '../companyOrdersText';
import { buys, canHaveLimit, isIn, loadMemberships, manages, membershipOf, oversees, useMemberships } from '../memberships';
import type { Membership } from '../memberships';
import { orderText } from '../orderText';
import { usePeople } from '../people';
import { peopleText } from '../peopleText';
import { priceTableText } from '../priceTableText';
import { CompanyInvitations } from './CompanyInvitations';
import { CompanyOrders } from './CompanyOrders';
import { CompanyPeople } from './CompanyPeople';
import { RequestsWay } from './CompanyRequests';
import { useAccount } from './session';

/** What a press did, or why it did nothing. */
export interface Notice {
  tone: 'success' | 'warning';
  title: string;
  body?: string;
}

/**
 * For a change refused because the caller is no manager, or because the server does not know the company or the call:
 * reads their role again and answers what to say.
 */
export type Displaced = (why: 'notManager' | 'noCompany') => Promise<string>;

export function CompanyPage() {
  const x = useText(peopleText);
  const { items, read } = useMemberships();
  const { companyId } = useCompany();
  const [params, setParams] = useSearchParams();
  const [notice, setNotice] = useState<Notice>();
  const told = useRef<HTMLDivElement>(null);
  /** Where the orders of the company are, while the page shows them. */
  const [orders, setOrders] = useState<HTMLElement | null>(null);
  /** This page has got an answer: what was known before can lack a company the customer has just joined. */
  const [asked, setAsked] = useState(false);
  const load = () => void loadMemberships().then((told) => told && setAsked(true));
  useEffect(load, []);
  useEffect(() => {
    if (notice) told.current?.focus();
  }, [notice]);

  if (read === 'absent') return <NotFound />;
  const find = (id: string | undefined) => items.find((one) => one.id === id);
  const linked = params.get('company') ?? undefined;
  const company = find(linked) ?? find(companyId) ?? items[0];
  const stranger = asked && read === 'ready' && linked !== undefined && !find(linked);
  return (
    <>
      <div className="flex flex-col gap-2">
        <h1 className="type-display-lg">{x.company}</h1>
        <p className="text-muted">{x.lead}</p>
      </div>
      {notice && (
        <div ref={told} tabIndex={-1} className="focus-ring rounded-skin">
          <Banner tone={notice.tone} title={notice.title}>
            {notice.body}
          </Banner>
        </div>
      )}
      {(read === 'idle' || read === 'loading') && <Skeleton className="h-64 w-full" label={x.loading} />}
      {read === 'failed' && (
        <Banner tone="danger" title={x.failed} action={<Button variant="secondary" onClick={load}>{x.retry}</Button>}>
          {x.failedBody}
        </Banner>
      )}
      {read === 'ready' && !company && <Empty title={x.none} body={x.noneBody} />}
      {stranger && company && !notice && (
        <Banner tone="warning" title={x.stranger}>
          {x.strangerBody(companyLabel(company, items))}
        </Banner>
      )}
      {items.length > 1 && company && (
        <Select
          label={x.which}
          className="max-w-md"
          value={company.id}
          onChange={(event) => {
            setNotice(undefined);
            setParams({ company: event.target.value }, { replace: true });
          }}
          options={items.map((one) => ({ value: one.id, label: companyLabel(one, items) }))}
        />
      )}
      {company && <Ways company={company} orders={orders} />}
      {company && <Details company={company} />}
      {company && oversees(company.role) && <Overseen key={company.id} company={company} say={setNotice} ordersAt={setOrders} />}
    </>
  );
}

/** The ways on from here. The pages that order are for the company chosen in the header, so their links choose this one first. */
function Ways({ company, orders }: { company: Membership; orders: HTMLElement | null }) {
  const x = useText(peopleText);
  const { title: byCode } = useText(bulkText);
  const { title: prices } = useText(priceTableText);
  const { title: requests } = useText(approvalText);
  const { mine } = useText(orderText);
  const { orders: ofCompany } = useText(companyOrdersText);
  const { companyId } = useCompany();
  const looks = buttonClass({ variant: 'secondary' });
  const may = buys(company.role);
  const choose = () => chooseCompany(company.id);
  return (
    <nav aria-label={x.ways} className="flex flex-col gap-2">
      <div className="flex flex-wrap gap-2">
        {may &&
          [
            { to: '/account/company/bulk', label: byCode },
            { to: '/account/company/prices', label: prices },
            ...(oversees(company.role) ? [] : [{ to: REQUESTS_PAGE, label: requests }]),
          ].map(({ to, label }) => (
            // A press of the wheel opens a tab, which reads the choice from this browser, and is no click.
            <Link key={to} to={to} className={looks} onClick={choose} onAuxClick={(event) => event.button === 1 && choose()}>
              {label}
            </Link>
          ))}
        {oversees(company.role) && <RequestsWay company={company} />}
        {orders ? (
          <Button variant="secondary" onClick={() => orders.focus()}>
            {ofCompany}
          </Button>
        ) : (
          may && (
            <Link to="/account/orders" className={looks}>
              {mine}
            </Link>
          )
        )}
      </div>
      {may && companyId !== company.id && <p className="type-small text-muted">{x.switches(company.name)}</p>}
    </nav>
  );
}

/** One read of the people serves their list, the senders of the invitations and the makers of the orders, so all follow a change. */
function Overseen({ company, say, ordersAt }: { company: Membership; say: (notice?: Notice) => void; ordersAt: (section: HTMLElement | null) => void }) {
  const x = useText(peopleText);
  const { userId } = useAccount();
  /** The membership the server has refused as no manager's; the next one it answers counts again. */
  const [refusedAs, setRefusedAs] = useState<Membership>();
  const manager = manages(company.role) && refusedAs !== company;
  const displaced: Displaced = async (why) => {
    if (why === 'notManager') setRefusedAs(membershipOf(company.id));
    await loadMemberships();
    return why === 'notManager' ? x.outdated.notManager : isIn(company.id) ? x.outdated.notOffered : x.outdated.gone(company.name);
  };
  const people = usePeople(company.id, userId, company.role);
  return (
    <>
      <CompanyPeople company={company} manager={manager} list={people} say={say} displaced={displaced} />
      {manager && <CompanyInvitations company={company} people={people} say={say} displaced={displaced} />}
      <CompanyOrders company={company} people={people} at={ordersAt} />
    </>
  );
}

function Details({ company }: { company: Membership }) {
  const x = useText(peopleText);
  const { moneyIn } = useI18n();
  const { name, taxNumber, address, role, limit } = company;
  return (
    <CompanyCard
      name={name}
      badge={<RoleBadge role={role} label={x.roles[role]} />}
      facts={[
        ...(taxNumber ? [{ label: x.taxNumber, value: taxNumber }] : []),
        ...(address.length > 0 ? [{ label: x.address, value: address.join(', ') }] : []),
        { label: x.yourRole, value: x.roleHelp[role] },
        ...(canHaveLimit(role) ? [{ label: x.yourLimit, value: limit ? x.limitNet(moneyIn(limit.amount, limit.currency)) : x.noLimit }] : []),
      ]}
    />
  );
}

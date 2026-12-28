import { useState } from 'react';
import { RoleBadge } from '@kovan/ds/components/Business';
import { Button } from '@kovan/ds/components/Button';
import { Banner, Skeleton } from '@kovan/ds/components/Feedback';
import { DataTable } from '@kovan/ds/components/Structure';
import type { Column } from '@kovan/ds/components/Structure';
import { useI18n, useText } from '../../i18n/core';
import { canHaveLimit, isIn, loadMemberships, manages, membershipOf, ROLES } from '../memberships';
import type { Membership } from '../memberships';
import { labelsOf } from '../people';
import type { Outdated, PeopleRead, Person } from '../people';
import { peopleText } from '../peopleText';
import type { Notice } from './CompanyPage';
import { PersonDialog } from './PersonDialog';
import type { Change } from './PersonDialog';
import { useAccount } from './session';

/** Everybody in the company, with a manager's changes. `say` tells on the page what a press did. */
export function CompanyPeople({ company, list, say }: { company: Membership; list: PeopleRead; say: (notice?: Notice) => void }) {
  const x = useText(peopleText);
  const { moneyIn, date, locale } = useI18n();
  const { userId } = useAccount();
  const { read, people, reload } = list;
  const [open, setOpen] = useState<{ person: Person; change: Change }>();
  /** The membership the server has refused as no manager's; the next one it answers counts again. */
  const [refusedAs, setRefusedAs] = useState<Membership>();
  const manager = manages(company.role) && refusedAs !== company;
  const labels = labelsOf(people, x.unnamed);
  const labelOf = (person: Person) => labels.get(person.userId) ?? person.name ?? person.displayName ?? x.unnamed(person.userId.slice(-6));

  const start = (person: Person, change: Change) => {
    say(undefined);
    setOpen({ person, change });
  };

  const done = (title: string) => {
    setOpen(undefined);
    say({ tone: 'success', title });
    void reload();
  };

  /** Somebody else was faster: the page is brought up to date and says what happened. */
  const outdated = async (person: Person, why: Outdated) => {
    const tell = (body: string) => {
      setOpen(undefined);
      say({ tone: 'warning', title: x.notChanged, body });
    };
    if (why === 'noPerson' || why === 'notBuyer') tell(x.outdated[why](labelOf(person)));
    else if (why === 'ownPerson') tell(x.outdated.ownPerson);
    else {
      if (why === 'notManager') setRefusedAs(membershipOf(company.id));
      await loadMemberships();
      return tell(why === 'notManager' ? x.outdated.notManager : isIn(company.id) ? x.outdated.notOffered : x.outdated.gone(company.name));
    }
    await reload();
  };

  const columns: Column<Person>[] = [
    {
      key: 'person',
      header: x.person,
      sort: (a, b) => labelOf(a).localeCompare(labelOf(b), locale),
      cell: (person) => (
        <span className="flex flex-col break-words">
          <span className="font-semibold">
            {labelOf(person)}
            {person.userId === userId && <span className="font-normal text-muted"> ({x.you})</span>}
          </span>
          {person.name && person.displayName && person.name !== person.displayName && <span className="type-caption text-muted">{x.publicName(person.displayName)}</span>}
        </span>
      ),
    },
    {
      key: 'role',
      header: x.role,
      sort: (a, b) => ROLES.indexOf(a.role) - ROLES.indexOf(b.role),
      cell: ({ role }) => <RoleBadge role={role} label={x.roles[role]} />,
    },
    {
      key: 'limit',
      header: x.limit,
      cell: ({ role, limit }) => (canHaveLimit(role) ? limit ? x.limitNet(moneyIn(limit.amount, limit.currency)) : x.noLimit : <span className="text-muted">{x.notForRole}</span>),
    },
    { key: 'since', header: x.since, sort: (a, b) => a.since - b.since, cell: ({ since }) => (Number.isNaN(since) ? '—' : date(since)) },
  ];
  const changes: Column<Person> = {
    key: 'changes',
    header: x.actions,
    cell: (person) => {
      if (person.userId === userId) return <span className="text-muted">{x.ownRow}</span>;
      const button = (change: Change, label: string, named: (who: string) => string) => (
        <Button variant={change === 'remove' ? 'danger' : 'secondary'} size="sm" aria-label={named(labelOf(person))} onClick={() => start(person, change)}>
          {label}
        </Button>
      );
      return (
        <div className="flex flex-wrap gap-2">
          {button('role', x.changeRole, x.changeRoleOf)}
          {button('name', x.changeName, x.changeNameOf)}
          {canHaveLimit(person.role) && button('limit', x.changeLimit, x.changeLimitOf)}
          {button('remove', x.remove, x.removeOf)}
        </div>
      );
    },
  };

  const again = (
    <Button variant="secondary" onClick={() => void reload()}>
      {x.retry}
    </Button>
  );
  return (
    <section aria-label={x.people} className="flex flex-col gap-4">
      <div className="flex flex-col gap-1">
        <h2 className="type-heading">{x.people}</h2>
        <p className="text-muted">{x.peopleLead}</p>
      </div>
      {read === 'loading' && <Skeleton className="h-40 w-full" label={x.loading} />}
      {read === 'failed' && (
        <Banner tone="danger" title={x.peopleFailed} action={again}>
          {x.failedBody}
        </Banner>
      )}
      {read === 'shut' && (
        <Banner tone="warning" title={x.peopleShut} action={again}>
          {x.peopleShutBody}
        </Banner>
      )}
      {read === 'stale' && (
        <Banner tone="warning" title={x.peopleStale} action={again}>
          {x.peopleStaleBody}
        </Banner>
      )}
      {(read === 'ready' || read === 'stale') && <DataTable columns={manager ? [...columns, changes] : columns} rows={people} rowKey={(person) => person.userId} caption={x.people} />}
      {manager && open && (
        <PersonDialog
          key={`${open.person.userId} ${open.change}`}
          company={company}
          person={open.person}
          label={labelOf(open.person)}
          change={open.change}
          as={userId}
          onClose={() => setOpen(undefined)}
          onDone={done}
          onOutdated={(why) => outdated(open.person, why)}
          onUnsure={() => void reload()}
        />
      )}
    </section>
  );
}

import { useState } from 'react';
import { RoleBadge } from '@kovan/ds/components/Business';
import { Button } from '@kovan/ds/components/Button';
import { Badge, Banner, Skeleton } from '@kovan/ds/components/Feedback';
import { DataTable } from '@kovan/ds/components/Structure';
import type { Column } from '@kovan/ds/components/Structure';
import { useI18n, useText } from '../../i18n/core';
import { useInvitations } from '../invitations';
import type { Invitation, InviteOutdated } from '../invitations';
import { invitationsText } from '../invitationsText';
import { canHaveLimit, manages } from '../memberships';
import type { Membership } from '../memberships';
import { labelsOf } from '../people';
import type { PeopleRead } from '../people';
import { peopleText } from '../peopleText';
import type { Notice, Displaced } from './CompanyPage';
import { InviteDialog, WithdrawDialog } from './InvitationDialogs';
import { useAccount } from './session';

/** Whom the managers of a company invited, for a manager. */
export function CompanyInvitations({ company, people, say, displaced }: { company: Membership; people: PeopleRead; say: (notice?: Notice) => void; displaced: Displaced }) {
  const x = useText(peopleText);
  const y = useText(invitationsText);
  const { moneyIn, date } = useI18n();
  const { userId } = useAccount();
  const { read, data, reload } = useInvitations(company.id, userId);
  const [open, setOpen] = useState<'new' | Invitation>();
  if (read === 'shut') return null;

  const labels = labelsOf(people.people, x.unnamed);
  const known = people.read === 'ready';
  /** Its sender is no manager any more; only a list of people read just now tells. */
  const dead = ({ invitedBy }: Invitation) => known && !people.people.some((one) => one.userId === invitedBy && manages(one.role));

  /** The people after the invitations: a sender is then judged by what they are now. */
  const refresh = async () => {
    await reload();
    await people.reload();
  };
  const start = (what: 'new' | Invitation) => {
    say(undefined);
    setOpen(what);
  };
  const done = (notice: Notice) => {
    setOpen(undefined);
    say(notice);
    void refresh();
  };
  const outdated = async (why: InviteOutdated, email: string) => {
    if (why === 'noInvitation') done({ tone: 'warning', title: x.notChanged, body: y.gone(email) });
    else if (why === 'off') done({ tone: 'warning', title: y.off, body: y.offBody });
    else {
      const body = await displaced(why);
      setOpen(undefined);
      say({ tone: 'warning', title: x.notChanged, body });
    }
  };
  const dialog = { company, as: userId, onClose: () => setOpen(undefined), onOutdated: (why: InviteOutdated, email: string) => void outdated(why, email), onUnsure: () => void refresh() };

  const columns: Column<Invitation>[] = [
    {
      key: 'person',
      header: x.person,
      cell: ({ name, email }) => (
        <span className="flex flex-col break-words">
          <span className="font-semibold">{name}</span>
          <span className="text-muted">{email}</span>
        </span>
      ),
    },
    {
      key: 'role',
      header: x.role,
      cell: ({ role, limit }) => (
        <span className="flex flex-col items-start gap-1">
          <RoleBadge role={role} label={x.roles[role]} />
          {canHaveLimit(role) && <span>{limit ? x.limitNet(moneyIn(limit.amount, limit.currency)) : x.noLimit}</span>}
        </span>
      ),
    },
    { key: 'by', header: y.invitedBy, cell: ({ invitedBy }) => labels.get(invitedBy) ?? (known ? y.former : '—') },
    {
      key: 'expires',
      header: y.expires,
      cell: (invitation) =>
        dead(invitation) ? (
          <span className="flex flex-col items-start gap-1">
            <Badge tone="warning">{y.dead}</Badge>
            <span>{y.deadBody}</span>
          </span>
        ) : Number.isNaN(invitation.expiresAt) ? (
          '—'
        ) : (
          date(invitation.expiresAt)
        ),
    },
    {
      key: 'changes',
      header: x.actions,
      cell: (invitation) => (
        <Button variant="danger" size="sm" aria-label={y.withdrawOf(invitation.email)} onClick={() => start(invitation)}>
          {y.withdraw}
        </Button>
      ),
    },
  ];
  const again = (
    <Button variant="secondary" onClick={() => void refresh()}>
      {x.retry}
    </Button>
  );
  return (
    <section aria-label={y.title} className="flex flex-col items-start gap-4">
      <div className="flex flex-col gap-1">
        <h2 className="type-heading">{y.title}</h2>
        <p className="text-muted">{y.lead}</p>
      </div>
      {read === 'loading' && <Skeleton className="h-24 w-full" label={x.loading} />}
      {read === 'failed' && (
        <Banner tone="danger" className="w-full" title={y.failed} action={again}>
          {x.failedBody}
        </Banner>
      )}
      {read === 'stale' && (
        <Banner tone="warning" className="w-full" title={y.stale} action={again}>
          {x.peopleStaleBody}
        </Banner>
      )}
      {data && !data.canInvite && (
        <Banner tone="info" className="w-full" title={y.off}>
          {y.offBody}
        </Banner>
      )}
      {data?.canInvite && <Button onClick={() => start('new')}>{y.invite}</Button>}
      {data && data.items.length === 0 && <p>{y.none}</p>}
      {data && data.items.length > 0 && (
        <div className="w-full">
          <DataTable columns={columns} rows={data.items} rowKey={({ id }) => id} caption={y.title} />
        </div>
      )}
      {open === 'new' && <InviteDialog {...dialog} onDone={(email) => done({ tone: 'success', title: y.done(email), body: y.doneBody })} />}
      {open && open !== 'new' && <WithdrawDialog key={open.id} {...dialog} invitation={open} onDone={(email) => done({ tone: 'success', title: y.withdrawn(email) })} />}
    </section>
  );
}

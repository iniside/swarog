import { NavLink, Outlet } from 'react-router';
import { Button } from '@kovan/ds/components/Button';
import { RoleBadge, SubNav, subNavLink } from '@kovan/ds/components/Business';
import { Badge, Skeleton } from '@kovan/ds/components/Feedback';
import { Icon } from '@kovan/ds/icons';
import { b2b, useB2b } from '../../api/b2b';
import { moreText } from '../../features/b2b/moreText';
import { b2bText } from '../../i18n/b2b';
import { useText } from '../../i18n';
import { useAsync } from '../../lib/useAsync';
import { useSession } from '../../state/session';
import { useSettings } from '../../state/settings';

function enterAsManager() {
  useSession.getState().signIn('c-marek');
  useSettings.getState().set({ view: 'b2b' });
}

function Gate({ reason }: { reason: string }) {
  const x = useText(b2bText).gate;
  return (
    <div className="grid gap-10 py-6 lg:grid-cols-5 lg:py-12">
      <div className="flex flex-col gap-5 lg:col-span-3">
        <p className="type-caption font-semibold uppercase tracking-widest text-accent">{x.eyebrow}</p>
        <h1 className="type-display-xl">{x.title}</h1>
        <p className="max-w-prose type-body-lg text-muted">{x.body}</p>
        <p className="type-small text-muted" aria-live="polite">
          {reason}
        </p>
        <div className="flex flex-col items-start gap-3">
          <Button size="lg" onClick={enterAsManager} iconStart={<Icon name="company" size="sm" />}>
            {x.enter}
          </Button>
          <p className="max-w-prose type-caption text-muted">{x.hint}</p>
        </div>
      </div>
      <ul className="flex flex-col gap-3 self-start rounded-skin border-skin border-line bg-surface p-5 md:p-6 lg:col-span-2">
        {x.points.map((point) => (
          <li key={point} className="flex items-start gap-3 type-body">
            <span className="mt-1 text-accent">
              <Icon name="check" size="sm" />
            </span>
            {point}
          </li>
        ))}
      </ul>
    </div>
  );
}

function CompanyName() {
  const state = useAsync(() => b2b.company(), []);
  if (state.status === 'loading') return <Skeleton className="h-7 w-56" />;
  if (state.status === 'error') return null;
  return (
    <p className="type-title">
      {state.data.name} {state.data.legal_form}
    </p>
  );
}

export function B2bLayout() {
  const text = useText(b2bText);
  const more = useText(moreText).layout;
  const customer = useSession((s) => s.customer);
  const view = useSettings((s) => s.view);
  const member = useB2b((s) => (customer ? s.users.find((u) => u.id === customer.id && u.status !== 'deactivated') : undefined));
  const pending = useB2b((s) => s.approvals.filter((a) => a.status === 'pending').length);

  if (!customer) return <Gate reason={text.gate.notSignedIn} />;
  if (view !== 'b2b') return <Gate reason={text.gate.wrongView} />;
  if (!member) return <Gate reason={text.gate.notMember} />;

  const nav = text.nav;
  const links = [
    { to: '/b2b', label: nav.company, end: true },
    { to: '/b2b/users', label: nav.users },
    { to: '/b2b/bulk', label: nav.bulk },
    { to: '/b2b/catalogue', label: nav.catalogue },
    { to: '/b2b/invoices', label: nav.invoices },
    { to: '/b2b/approvals', label: nav.approvals, count: pending },
  ];

  return (
    <div className="flex flex-col gap-8">
      <div className="flex flex-col gap-4">
        <div className="flex flex-wrap items-center justify-between gap-3">
          <div className="flex min-w-0 flex-col gap-1">
            <p className="type-caption font-semibold uppercase tracking-widest text-accent">{nav.label}</p>
            <CompanyName />
          </div>
          <div className="flex flex-wrap items-center gap-3">
            <span className="type-small text-muted">{more.signedInAs(customer.name)}</span>
            <RoleBadge role={member.role} label={text.roles[member.role]} />
          </div>
        </div>
        <SubNav label={nav.label}>
          {links.map((link) => (
            <li key={link.to}>
              <NavLink to={link.to} end={link.end} className={({ isActive }) => subNavLink(isActive)}>
                {link.label}
                {link.count ? (
                  <Badge tone="accent">
                    <span aria-hidden="true">{link.count}</span>
                    <span className="sr-only">{nav.waiting(link.count)}</span>
                  </Badge>
                ) : null}
              </NavLink>
            </li>
          ))}
        </SubNav>
      </div>
      <Outlet />
    </div>
  );
}

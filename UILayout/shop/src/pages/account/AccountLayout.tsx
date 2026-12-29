import { Bell, BellRing, Bot, Building2, CreditCard, Gift, Home, LogOut, MapPin, Package, Repeat, Settings2, Sparkles, UserRound } from 'lucide-react';
import type { ReactNode } from 'react';
import { Link, NavLink, Outlet, useLocation, useNavigate } from 'react-router';
import { AccountNav } from '@kovan/ds/components/Account';
import type { AccountNavItem } from '@kovan/ds/components/Account';
import { Button } from '@kovan/ds/components/Button';
import { Avatar } from '@kovan/ds/components/Feedback';
import { useToast } from '@kovan/ds/components/Overlay';
import { useT, useText } from '../../i18n';
import { accountText } from '../../i18n/account';
import { paymentMethodsText } from '../../i18n/paymentMethods';
import { emit } from '../../state/hood';
import { useSession } from '../../state/session';
import { useSignInAs } from '../../features/account/auth';

const icon = (node: ReactNode) => node;

function SignedOutPrompt() {
  const x = useText(accountText);
  const location = useLocation();
  const signInAs = useSignInAs();
  const from = location.pathname + location.search;
  const link = 'focus-ring inline-flex min-h-12 items-center rounded-skin border-skin px-6 font-semibold transition motion-strike';
  return (
    <div className="mx-auto flex max-w-2xl flex-col items-center gap-6 rounded-skin border-skin border-line bg-surface px-6 py-16 text-center">
      <span aria-hidden="true" className="flex size-16 items-center justify-center rounded-pill border-skin border-accent text-accent shadow-glow">
        <UserRound className="size-8" />
      </span>
      <div className="flex flex-col gap-2">
        <h1 className="type-display-lg">{x.promptTitle}</h1>
        <p className="type-body-lg text-muted">{x.promptBody}</p>
      </div>
      <div className="flex flex-wrap justify-center gap-3">
        <Link to="/signin" state={{ from }} className={`${link} border-accent bg-accent text-on-accent hover:shadow-glow`}>
          {x.promptSignIn}
        </Link>
        <Link to="/register" state={{ from }} className={`${link} border-line hover:border-text`}>
          {x.promptRegister}
        </Link>
      </div>
      <Button variant="ghost" onClick={() => signInAs('c-anna', 'demo')}>
        {x.promptDemo}
      </Button>
    </div>
  );
}

export function AccountLayout() {
  const x = useText(accountText);
  const payments = useText(paymentMethodsText);
  const { b2b } = useT();
  const customer = useSession((s) => s.customer);
  const signOut = useSession((s) => s.signOut);
  const location = useLocation();
  const navigate = useNavigate();
  const toast = useToast();

  if (!customer) return <SignedOutPrompt />;

  const s = x.sections;
  const entries: [string, string, ReactNode, string][] = [
    ['overview', s.overview, icon(<Home className="size-4" />), 'main'],
    ['orders', s.orders, icon(<Package className="size-4" />), 'main'],
    ['loyalty', s.loyalty, icon(<Sparkles className="size-4" />), 'main'],
    ['subscriptions', s.subscriptions, icon(<Repeat className="size-4" />), 'main'],
    ['alerts', s.alerts, icon(<BellRing className="size-4" />), 'main'],
    ['gift-cards', s.giftCards, icon(<Gift className="size-4" />), 'main'],
    ['agent', s.agent, icon(<Bot className="size-4" />), 'main'],
    ['addresses', s.addresses, icon(<MapPin className="size-4" />), 'settings'],
    ['payment-methods', payments.title, icon(<CreditCard className="size-4" />), 'settings'],
    ['profile', s.profile, icon(<Settings2 className="size-4" />), 'settings'],
    ['notifications', s.notifications, icon(<Bell className="size-4" />), 'settings'],
  ];
  if (b2b) entries.push(['b2b', s.company, icon(<Building2 className="size-4" />), 'company']);

  const target = (id: string) => (id === 'overview' ? '/account' : id === 'b2b' ? '/b2b' : `/account/${id}`);
  const path = location.pathname;
  const items: AccountNavItem[] = entries.map(([id, label, node, group]) => ({
    id,
    label,
    icon: node,
    group,
    current: id === 'overview' ? path === '/account' || path === '/account/' : id !== 'b2b' && (path === target(id) || path.startsWith(`${target(id)}/`) || (id === 'orders' && path.startsWith('/account/returns'))),
  }));

  const leave = () => {
    signOut();
    emit({ name: 'accounts.signed_out', plain: { en: 'Swarog ended the session', pl: 'Swarog zakończył sesję' }, source: 'shop', destination: 'swarog', path: ['shop', 'swarog'], payload: { customer_id: customer.id, revoked: 'refresh family' }, proposed: false });
    toast({ title: x.signedOut, body: x.signedOutBody });
    navigate('/', { replace: true });
  };

  return (
    <div className="grid gap-6 lg:grid-cols-4 lg:gap-10 xl:grid-cols-5">
      <div className="flex flex-col gap-4 lg:sticky lg:top-24 lg:self-start">
        <div className="flex items-center gap-3">
          <Avatar name={customer.name} />
          <div className="flex min-w-0 flex-col">
            <p className="truncate font-semibold">{customer.name}</p>
            <p className="truncate type-caption text-muted">{customer.email}</p>
          </div>
        </div>
        <AccountNav
          label={x.nav}
          items={items}
          renderLink={(item, className, children) => (
            <NavLink to={target(item.id)} end={item.id === 'overview'} className={className} aria-current={item.current ? 'page' : undefined}>
              {children}
            </NavLink>
          )}
          footer={
            <Button variant="ghost" className="justify-start self-start" iconStart={<LogOut aria-hidden="true" className="size-4" />} onClick={leave}>
              {x.signOut}
            </Button>
          }
        />
      </div>
      <div className="flex min-w-0 flex-col gap-8 lg:col-span-3 xl:col-span-4">
        <Outlet />
      </div>
    </div>
  );
}

import { useEffect } from 'react';
import { Navigate, NavLink, Outlet, useLocation } from 'react-router';
import { AccountNav } from '@kovan/ds/components/Account';
import { Button } from '@kovan/ds/components/Button';
import { Banner, Skeleton } from '@kovan/ds/components/Feedback';
import { PageBoundary } from '../../app/PageBoundary';
import { NotFound, StateView } from '../../app/StateView';
import { useText } from '../../i18n/core';
import { loyaltyText } from '../../i18n/loyalty';
import { paymentMethodsText } from '../../i18n/paymentMethods';
import { useAsync } from '../../lib/useAsync';
import { alertText } from '../alertText';
import { REQUESTS_PAGE } from '../approvals';
import { approvalText } from '../approvalText';
import { bulkText } from '../bulkText';
import { useMayOrder } from '../company';
import { GIFT_CARDS_PAGE, useCardsOn, useMyCards } from '../giftCards';
import { invitationPageText } from '../invitationPageText';
import { POINTS_PAGE, usePoints, wantPoints } from '../loyalty';
import { useMemberships, wantMemberships } from '../memberships';
import { orderText } from '../orderText';
import { PAYMENT_METHODS_PAGE, usePaymentMethods, wantPaymentMethods } from '../paymentMethods';
import { peopleText } from '../peopleText';
import { priceTableText } from '../priceTableText';
import { SUBSCRIPTIONS_PAGE, useSubscriptions, wantSubscriptions } from '../subscriptions';
import { subscriptionText } from '../../i18n/subscriptions';
import { giftCardsText } from './giftCardsText';
import { useMailLink } from './mailLink';
import { pagesText } from './pagesText';
import { loadProfile } from './profile';
import { securityText } from './securityText';
import { session, useAccount } from './session';
import { SignOutButton, useSignOut } from './SignOut';
import { accountText } from './text';

/** The frame the account pages live in: only a signed-in customer gets past it. */
export function Account() {
  const text = useText(accountText);
  const { status, userId, note } = useAccount();
  const { pathname, search } = useLocation();
  if (status === 'off') return <NotFound />;
  if (status === 'checking') return <Skeleton className="h-64 w-full" label={text.checking} />;
  if (status === 'signedOut' && (note === 'deleted' || note === 'deleteUnanswered')) return <Navigate to="/goodbye" replace state={{ note }} />;
  if (status === 'signedOut') return <Navigate to="/signin" replace state={{ from: pathname + search }} />;
  if (status === 'unreachable') {
    return (
      <Banner tone="danger" title={text.down} action={<Button variant="secondary" onClick={() => void session.retry()}>{text.retry}</Button>}>
        {text.downBody}
      </Banner>
    );
  }
  return <Pages key={userId} />;
}

function Pages() {
  const text = useText(pagesText);
  const security = useText(securityText);
  const orders = useText(orderText);
  const alerts = useText(alertText);
  const people = useText(peopleText);
  const { items: companies } = useMemberships();
  const mayOrder = useMayOrder();
  const bulk = useText(bulkText);
  const priceTable = useText(priceTableText);
  const requests = useText(approvalText);
  const invitation = useText(invitationPageText);
  const payments = useText(paymentMethodsText);
  const { armed, methods = [] } = usePaymentMethods();
  const points = useText(loyaltyText);
  const { standing } = usePoints();
  const giftCards = useText(giftCardsText);
  const { userId } = useAccount();
  const { failed: cardsFailed, reload: reloadCards } = useMyCards(userId, true);
  const cardsOn = useCardsOn(userId);
  const subscriptions = useText(subscriptionText);
  const { items: subscribed } = useSubscriptions();
  const { token: invited } = useMailLink('invitation');
  const { pathname } = useLocation();
  // A failed read is tried again on the next page.
  useEffect(wantMemberships, [pathname]);
  useEffect(wantPaymentMethods, [pathname]);
  useEffect(wantPoints, [pathname]);
  useEffect(wantSubscriptions, [pathname]);
  useEffect(() => {
    if (cardsFailed) reloadCards();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [pathname]);
  const path = pathname.replace(/\/$/, '');
  const items = [
    { id: '/account', label: text.overview },
    { id: '/account/orders', label: orders.mine },
    // With no card provider nobody can have one; what somebody has is always there.
    ...(subscribed && (armed || subscribed.length > 0) ? [{ id: SUBSCRIPTIONS_PAGE, label: subscriptions.title }] : []),
    ...(standing ? [{ id: POINTS_PAGE, label: points.title }] : []),
    ...(cardsOn ? [{ id: GIFT_CARDS_PAGE, label: giftCards.title }] : []),
    ...(companies.length > 0 ? [{ id: '/account/company', label: people.company }] : []),
    ...(mayOrder ? [{ id: '/account/company/bulk', label: bulk.title }, { id: '/account/company/prices', label: priceTable.title }, { id: REQUESTS_PAGE, label: requests.title }] : []),
    // A way back from the profile, where an address is given or verified first.
    ...(invited ? [{ id: '/invitation', label: invitation.page }] : []),
    { id: '/account/alerts', label: alerts.title },
    { id: '/account/profile', label: text.profile },
    { id: '/account/addresses', label: text.addresses },
    ...(armed || methods.length > 0 ? [{ id: PAYMENT_METHODS_PAGE, label: payments.title }] : []),
    { id: '/account/sessions', label: security.sessions },
    { id: '/account/password', label: security.password },
    { id: '/account/delete', label: security.deletion },
  ].map((item) => ({ ...item, current: path === item.id }));
  return (
    <div className="grid gap-6 lg:grid-cols-4 lg:gap-10 xl:grid-cols-5">
      <AccountNav
        label={text.nav}
        items={items}
        className="min-w-0 lg:self-start"
        renderLink={(item, className, children) => (
          <NavLink to={item.id} end className={className}>
            {children}
          </NavLink>
        )}
      />
      <div className="flex min-w-0 flex-col gap-6 lg:col-span-3 xl:col-span-4">
        <PageBoundary key={pathname}>
          <Outlet />
        </PageBoundary>
      </div>
    </div>
  );
}

export function Overview() {
  const text = useText(accountText);
  const { renewed } = useAccount();
  const profile = useAsync(loadProfile, [renewed]);
  const signOut = useSignOut();
  return (
    <div className="flex flex-col items-start gap-6">
      <h1 className="type-display-xl">{text.accountTitle}</h1>
      <StateView state={profile} reload={profile.reload} skeleton={<Skeleton className="h-6 w-64" label={text.checking} />}>
        {({ details }) => (
          <div className="flex flex-col gap-1">
            {(details.first_name || details.last_name) && <p className="type-heading">{[details.first_name, details.last_name].filter(Boolean).join(' ')}</p>}
            <p className="text-muted">{details.contact_email ? text.signedInAs(details.contact_email) : text.guest}</p>
          </div>
        )}
      </StateView>
      <SignOutButton {...signOut} />
    </div>
  );
}

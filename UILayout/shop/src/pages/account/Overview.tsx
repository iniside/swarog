import type { ReactNode } from 'react';
import { Link } from 'react-router';
import { ArrowRight } from 'lucide-react';
import { buttonClass } from '@kovan/ds/components/Button';
import { PointsMeter, Panel, StatTile } from '@kovan/ds/components/Account';
import { Skeleton, StatusPill } from '@kovan/ds/components/Feedback';
import type { Tone } from '@kovan/ds/components/Feedback';
import { HoodMarker } from '@kovan/ds/components/Platform';
import { accountApi, giftCardBalance, useAccount } from '../../api/account';
import { catalog, findVariantSync } from '../../api/catalog';
import type { OrderState } from '../../api/contract/orders';
import { tiers } from '../../api/mock/seed/account';
import { orders } from '../../api/orders';
import { GridSkeleton, StateView } from '../../app/StateView';
import { FamilyCard } from '../../features/FamilyCard';
import { PageHeader, RowsSkeleton, live, useCount, useCustomerId, useDay, useHoodOn } from '../../features/account/shared';
import { useT, useText } from '../../i18n';
import { accountText, settingsText } from '../../i18n/account';
import { useAsync } from '../../lib/useAsync';
import { clock } from '../../state/clock';
import { useLists } from '../../state/lists';
import { DEMO_B2B_CUSTOMER_ID, useSession } from '../../state/session';

const stateTone: Record<OrderState, Tone> = {
  pending: 'warning',
  paid: 'info',
  fulfilled: 'success',
  refunded: 'neutral',
  chargeback: 'danger',
  cancelled: 'neutral',
};

const linkClass = 'focus-ring inline-flex min-h-11 items-center gap-2 rounded-sm type-small font-semibold text-accent hover:underline';

function TileLink({ to, children }: { to: string; children: ReactNode }) {
  return (
    <Link to={to} className="focus-ring group flex rounded-skin transition motion-strike hover:-translate-y-px motion-reduce:hover:translate-y-0">
      {children}
    </Link>
  );
}

function TileSkeleton({ label }: { label: string }) {
  return (
    <div role="status" aria-label={label} className="flex w-full flex-col gap-3 rounded-skin border-skin border-line p-5">
      <Skeleton className="h-3 w-1/3" />
      <Skeleton className="h-7 w-2/3" />
      <Skeleton className="h-4 w-1/2" />
    </div>
  );
}

function LatestOrder({ customerId }: { customerId: string }) {
  const x = useText(accountText);
  const s = useText(settingsText).overview;
  const { money } = useT();
  const day = useDay();
  const hood = useHoodOn();
  const state = useAsync(() => orders.list(customerId), [customerId]);
  return (
    <Panel title={x.latestOrder} className="lg:col-span-2" action={<Link to="/account/orders" className={linkClass}>{x.allOrders}</Link>}>
      <StateView state={state} reload={state.reload} skeleton={<RowsSkeleton rows={1} label={x.loading} />}>
        {(list) => {
          const order = list[0];
          if (!order) {
            return (
              <div className="flex flex-col items-start gap-3 rounded-skin border-skin border-dashed border-line p-6">
                <p className="type-heading">{x.noOrders}</p>
                <p className="max-w-prose text-muted">{x.noOrdersBody}</p>
                <Link to="/products" className={buttonClass({ variant: 'primary' })}>{x.browse}</Link>
              </div>
            );
          }
          const count = order.lines.reduce((sum, line) => sum + line.quantity, 0);
          return (
            <HoodMarker on={hood} label="swarog.orders">
              <div className="flex flex-col gap-4 md:flex-row md:items-center md:justify-between">
                <div className="flex flex-col gap-2">
                  <div className="flex flex-wrap items-center gap-3">
                    <p className="type-heading">{x.orderNo(order.number)}</p>
                    <StatusPill tone={stateTone[order.state]} label={x.orderState[order.state]} />
                  </div>
                  <p className="type-small text-muted">
                    {x.placed(day(order.placed_at))} · {x.items(count)} · {x.shipmentState[order.shipment.state]}
                  </p>
                  <p className="type-small">
                    <span className="text-muted">{s.total}: </span>
                    <span className="font-semibold tabular-nums">{money(order.totals.amount_due)}</span>
                  </p>
                </div>
                <Link to={`/account/orders/${order.id}`} className={buttonClass({ variant: 'secondary' })}>
                  {x.viewOrder}
                </Link>
              </div>
            </HoodMarker>
          );
        }}
      </StateView>
    </Panel>
  );
}

function LoyaltyPanel({ customerId }: { customerId: string }) {
  const x = useText(accountText);
  const s = useText(settingsText).overview;
  const { pick } = useT();
  const count = useCount();
  const hood = useHoodOn();
  const loaded = useAsync(() => accountApi.loyalty(customerId), [customerId]);
  const state = live(loaded, useAccount((r) => r.records[customerId])?.loyalty);
  return (
    <Panel title={s.loyaltyTitle} action={<Link to="/account/loyalty" className={linkClass}>{s.seeLoyalty}</Link>}>
      <StateView state={state} reload={loaded.reload} skeleton={<TileSkeleton label={x.loading} />}>
        {(loyalty) => {
          const index = tiers.reduce((found, tier, i) => (loyalty.year_points >= tier.threshold ? i : found), 0);
          const current = tiers[index]!;
          const next = tiers[index + 1];
          const progress = next ? (loyalty.year_points - current.threshold) / (next.threshold - current.threshold) : 1;
          return (
            <HoodMarker on={hood} label="swarog.loyalty">
              <PointsMeter
                balance={x.pointsValue(count(loyalty.balance))}
                balanceLabel={x.points}
                progress={progress}
                progressLabel={s.pointsProgress}
                from={x.tierNow(pick(current.name))}
                to={next ? pick(next.name) : undefined}
                caption={next ? x.toNext(count(next.threshold - loyalty.year_points), pick(next.name)) : x.topTier}
              />
            </HoodMarker>
          );
        }}
      </StateView>
    </Panel>
  );
}

function NextDelivery({ customerId }: { customerId: string }) {
  const x = useText(accountText);
  const s = useText(settingsText).overview;
  const { pick } = useT();
  const day = useDay();
  const loaded = useAsync(() => accountApi.subscriptions(customerId), [customerId]);
  const state = live(loaded, useAccount((r) => r.records[customerId])?.subscriptions);
  return (
    <TileLink to="/account/subscriptions">
      <StateView state={state} reload={loaded.reload} skeleton={<TileSkeleton label={x.loading} />}>
        {(subs) => {
          const next = subs.filter((sub) => sub.state === 'active').sort((a, b) => a.next_at - b.next_at)[0];
          const found = next ? findVariantSync(next.product_id) : undefined;
          return (
            <StatTile
              className="w-full"
              label={x.nextDelivery}
              value={next ? day(next.next_at, 'medium') : x.noSubscription}
              detail={next ? s.deliveryOn(found ? pick(found.family.name) : next.product_id, s.every(next.interval_months)) : x.noSubscriptionBody}
              footer={<span className="type-small font-semibold text-accent">{next ? s.manageSubscriptions : s.setUp}</span>}
            />
          );
        }}
      </StateView>
    </TileLink>
  );
}

function GiftBalance({ customerId }: { customerId: string }) {
  const x = useText(accountText);
  const s = useText(settingsText).overview;
  const { money } = useT();
  const loaded = useAsync(() => accountApi.giftCards(customerId), [customerId]);
  const state = live(loaded, useAccount((r) => r.records[customerId])?.giftCards);
  return (
    <TileLink to="/account/gift-cards">
      <StateView state={state} reload={loaded.reload} skeleton={<TileSkeleton label={x.loading} />}>
        {(cards) => {
          const active = cards.filter((card) => card.state === 'active' && giftCardBalance(card) > 0);
          const total = active.reduce((sum, card) => sum + giftCardBalance(card), 0);
          return (
            <StatTile
              className="w-full"
              label={x.giftBalance}
              value={<span className="tabular-nums">{total > 0 ? money(total) : s.noGift}</span>}
              detail={total > 0 ? x.giftCount(active.length) : undefined}
              footer={<span className="type-small font-semibold text-accent">{s.manageGifts}</span>}
            />
          );
        }}
      </StateView>
    </TileLink>
  );
}

function RecentlyViewed() {
  const x = useText(accountText);
  const s = useText(settingsText).overview;
  const recent = useLists((l) => l.recent);
  const state = useAsync(() => catalog.families(), []);
  return (
    <section aria-labelledby="account-recent" className="flex flex-col gap-4">
      <div className="flex flex-wrap items-end justify-between gap-3">
        <h2 id="account-recent" className="type-heading">{x.recent}</h2>
        <Link to="/products" className={linkClass}>
          {s.recentAll}
          <ArrowRight aria-hidden="true" className="size-4" />
        </Link>
      </div>
      {recent.length === 0 ? (
        <p className="rounded-skin border-skin border-dashed border-line p-6 text-muted">{x.recentEmpty}</p>
      ) : (
        <StateView state={state} reload={state.reload} skeleton={<GridSkeleton count={4} />}>
          {(all) => {
            const shown = recent.flatMap((id) => all.filter((f) => f.id === id)).slice(0, 4);
            if (shown.length === 0) return <p className="rounded-skin border-skin border-dashed border-line p-6 text-muted">{x.recentEmpty}</p>;
            return (
              <div className="grid grid-cols-2 gap-4 lg:grid-cols-4">
                {shown.map((family) => (
                  <FamilyCard key={family.id} family={family} />
                ))}
              </div>
            );
          }}
        </StateView>
      )}
    </section>
  );
}

function QuickLinks({ customerId }: { customerId: string }) {
  const x = useText(accountText);
  const s = useText(settingsText).overview;
  const links: { to: string; label: string; hint?: string }[] = [
    { to: '/account/orders', label: x.sections.orders },
    { to: '/account/loyalty', label: x.sections.loyalty },
    { to: '/account/subscriptions', label: x.sections.subscriptions },
    { to: '/account/alerts', label: x.sections.alerts },
    { to: '/account/gift-cards', label: x.sections.giftCards },
    { to: '/account/agent', label: x.sections.agent, hint: x.quick.agent },
    { to: '/account/addresses', label: x.sections.addresses, hint: x.quick.addresses },
    { to: '/account/profile', label: x.sections.profile },
    { to: '/account/notifications', label: x.sections.notifications, hint: x.quick.notifications },
    { to: '/care', label: x.quick.care },
    ...(customerId === DEMO_B2B_CUSTOMER_ID ? [{ to: '/b2b', label: x.sections.company }] : []),
  ];
  return (
    <section aria-labelledby="account-quick" className="flex flex-col gap-4">
      <div className="flex flex-col gap-1">
        <h2 id="account-quick" className="type-heading">{x.quickLinks}</h2>
        <p className="text-muted">{s.quickLead}</p>
      </div>
      <ul className="grid gap-3 sm:grid-cols-2 xl:grid-cols-3">
        {links.map((link) => (
          <li key={link.to}>
            <Link
              to={link.to}
              className="focus-ring group flex min-h-11 items-center justify-between gap-4 rounded-skin border-skin border-line bg-surface p-4 transition motion-strike hover:border-accent"
            >
              <span className="flex flex-col">
                <span className="font-semibold">{link.label}</span>
                {link.hint ? <span className="type-small text-muted">{link.hint}</span> : null}
              </span>
              <ArrowRight aria-hidden="true" className="size-5 shrink-0 text-muted transition motion-strike group-hover:translate-x-1 group-hover:text-accent motion-reduce:group-hover:translate-x-0" />
            </Link>
          </li>
        ))}
      </ul>
    </section>
  );
}

export function Overview() {
  const x = useText(accountText);
  const s = useText(settingsText).overview;
  const customerId = useCustomerId();
  const name = useSession((st) => st.customer?.name) ?? '';
  const lists = useLists();
  const alertCount = lists.stockAlerts.length + lists.priceAlerts.length + lists.waitlist.length;
  const hour = new Date(clock.now()).getHours();
  const first = name.split(' ')[0] ?? name;

  return (
    <div className="flex flex-col gap-10">
      <PageHeader title={first ? x.greeting(first, hour) : x.sections.overview} lead={x.overviewLead} />
      <div className="grid gap-4 lg:grid-cols-3">
        <LatestOrder customerId={customerId} />
        <LoyaltyPanel customerId={customerId} />
      </div>
      <div className="grid gap-4 md:grid-cols-3">
        <NextDelivery customerId={customerId} />
        <TileLink to="/account/alerts">
          <StatTile
            className="w-full"
            label={x.alerts}
            value={alertCount > 0 ? x.alertsCount(alertCount) : s.noAlerts}
            detail={x.alertsDetail}
            footer={<span className="type-small font-semibold text-accent">{s.manageAlerts}</span>}
          />
        </TileLink>
        <GiftBalance customerId={customerId} />
      </div>
      <RecentlyViewed />
      <QuickLinks customerId={customerId} />
    </div>
  );
}

import { useCallback, useEffect, useRef, useState } from 'react';
import type { ReactNode } from 'react';
import { Link, useLocation, useNavigate } from 'react-router';
import { Button, buttonClass } from '@kovan/ds/components/Button';
import { Badge, Banner, Skeleton, StatusPill } from '@kovan/ds/components/Feedback';
import { ImageSlot } from '@kovan/ds/components/Product';
import { Empty, NotFound, StateView } from '../../app/StateView';
import { useI18n, useText } from '../../i18n/core';
import { cardName, paymentMethodsText } from '../../i18n/paymentMethods';
import { serverDay } from '../../lib/points';
import { useAsync } from '../../lib/useAsync';
import type { Async } from '../../lib/useAsync';
import { listDeliveryMethods } from '../delivery';
import type { DeliveryMethod } from '../delivery';
import { localized } from '../family';
import { loadPaymentMethods, usePaymentMethods } from '../paymentMethods';
import { loadSubscriptions, pauseSubscription, skipDelivery, SUBSCRIPTIONS_PAGE, useSubscriptions } from '../subscriptions';
import type { Subscription } from '../subscriptions';
import { subscribingText } from '../../i18n/subscribing';
import { failureText, subscriptionText } from '../../i18n/subscriptions';
import { detailOf, nameOf, useNames } from '../useNames';
import type { Named } from '../useNames';
import { POLL_MS } from '../useOrder';
import { usePress } from '../usePress';
import { addressLines, listAddresses } from './addresses';
import type { SavedAddress } from './addresses';
import { Refused } from './api';
import { useAccount } from './session';
import { SubscriptionDialog } from './SubscriptionDialogs';
import type { DialogKind, Told } from './SubscriptionDialogs';
import { useMe } from './useMe';

const reload = () => void loadSubscriptions();

/** Asks again for a while whether what is being set up stands. */
function useStarting(items: Subscription[] | undefined) {
  const starting = items?.some(({ state }) => state === 'starting') ?? false;
  useEffect(() => {
    if (!starting) return;
    let live = true;
    let tries = 0;
    let timer: ReturnType<typeof setTimeout>;
    const wait = () => {
      if (live && tries < POLL_MS.length) timer = setTimeout(() => void loadSubscriptions().then(wait), POLL_MS[tries++]);
    };
    wait();
    return () => {
      live = false;
      clearTimeout(timer);
    };
  }, [starting]);
}

export function SubscriptionsPage() {
  const x = useText(subscriptionText);
  const { userId, guestsCannotRegister } = useAccount();
  const { items, loading, failed, absent } = useSubscriptions();
  const me = useMe(userId);
  const y = useText(subscribingText);
  const navigate = useNavigate();
  const { state: told } = useLocation();
  const [started] = useState((told as { started?: unknown } | null)?.started === true);
  useStarting(items);

  useEffect(() => {
    // Told once: a reload or a way back finds nothing to tell.
    if (started) void navigate(SUBSCRIPTIONS_PAGE, { replace: true });
  }, []);
  useEffect(() => {
    reload();
    void loadPaymentMethods();
    // Another tab may have changed something meanwhile.
    const shown = () => {
      if (document.visibilityState !== 'visible') return;
      reload();
      void loadPaymentMethods();
    };
    document.addEventListener('visibilitychange', shown);
    return () => document.removeEventListener('visibilitychange', shown);
  }, []);

  if (absent) return <NotFound />;
  const guest = me.status === 'ready' && me.data.guest;
  // Whether nothing is there or nobody has an account is told only once both are known.
  const known = items && (items.length > 0 || me.status !== 'loading') ? items : undefined;
  const state: Async<Subscription[]> = known ? { status: 'ready', data: known } : failed && !loading ? { status: 'error', error: undefined } : { status: 'loading' };
  return (
    <>
      <div className="flex max-w-prose flex-col gap-2">
        <h1 className="type-display-lg">{x.title}</h1>
        <p className="text-muted">{x.lead}</p>
      </div>
      {started && (
        <div role="status">
          <Banner tone="success" title={y.started}>
            {y.startedBody}
          </Banner>
        </div>
      )}
      <StateView state={state} reload={reload} skeleton={<Skeleton className="h-64 w-full" label={x.loading} />}>
        {(all) => (
          <>
            {failed && (
              <Banner
                tone="warning"
                title={x.notRefreshed}
                action={
                  <Button variant="secondary" loading={loading} onClick={reload}>
                    {x.retry}
                  </Button>
                }
              />
            )}
            {all.length > 0 ? (
              <List items={all} userId={userId} />
            ) : guest ? (
              <Empty
                title={x.guestTitle}
                body={x.guestBody}
                action={
                  !guestsCannotRegister && (
                    <Link to="/register" state={{ from: SUBSCRIPTIONS_PAGE }} className={buttonClass({ variant: 'primary' })}>
                      {x.guestKeep}
                    </Link>
                  )
                }
              />
            ) : (
              <Empty
                title={x.emptyTitle}
                body={x.emptyBody}
                action={
                  <Link to="/products" className={buttonClass({ variant: 'primary' })}>
                    {x.toShop}
                  </Link>
                }
              />
            )}
          </>
        )}
      </StateView>
    </>
  );
}

function List({ items, userId }: { items: Subscription[]; userId: string }) {
  const x = useText(subscriptionText);
  const { lang } = useI18n();
  const { named } = useNames(items.map(({ productId }) => productId));
  const methods = useAsync(listDeliveryMethods, []);
  const addresses = useAsync(() => listAddresses(userId), [userId]);
  const [dialog, setDialog] = useState<{ kind: DialogKind; sub: Subscription }>();
  const [told, setTold] = useState<Told>();
  const offered = methods.status === 'ready' ? methods.data : [];
  const titleOf = (sub: Subscription) => [nameOf(named[sub.productId], lang) || x.unnamed, detailOf(named[sub.productId], lang)].filter(Boolean).join(', ');
  const tell = useCallback((news?: Told) => setTold(news), []);
  const notice = told && (
    <Banner tone={told.tone} title={told.title}>
      {told.body}
    </Banner>
  );
  return (
    <>
      {told && !items.some(({ id }) => id === told.id) && notice}
      <ul aria-label={x.listLabel} className="flex flex-col gap-6">
        {items.map((sub) => (
          <li key={sub.id}>
            <Card
              sub={sub}
              name={titleOf(sub)}
              named={named[sub.productId]}
              userId={userId}
              methods={offered}
              addresses={addresses}
              notice={told?.id === sub.id ? notice : undefined}
              onTold={tell}
              onOpen={(kind) => {
                setTold(undefined);
                setDialog({ kind, sub });
              }}
            />
          </li>
        ))}
      </ul>
      {dialog && <SubscriptionDialog {...dialog} name={titleOf(dialog.sub)} userId={userId} methods={offered} addresses={addresses} onClose={() => setDialog(undefined)} onTold={tell} />}
    </>
  );
}

const TONES = { starting: 'info', active: 'success', paused: 'warning', ended: 'neutral' } as const;

interface CardProps {
  sub: Subscription;
  name: string;
  named?: Named;
  userId: string;
  methods: DeliveryMethod[];
  addresses: Async<SavedAddress[]>;
  notice?: ReactNode;
  onTold: (told?: Told) => void;
  onOpen: (kind: DialogKind) => void;
}

function Card({ sub, name, named, userId, methods, addresses, notice, onTold, onOpen }: CardProps) {
  const x = useText(subscriptionText);
  const p = useText(paymentMethodsText);
  const { lang, locale, moneyIn } = useI18n();
  const saved = usePaymentMethods();
  const { busy, press } = usePress();
  const heading = useRef<HTMLHeadingElement>(null);
  const day = (value: string) => serverDay(value, locale);
  const { open, state } = sub;

  // The button that was pressed may be gone with the change.
  useEffect(() => {
    if (notice && (document.activeElement === null || document.activeElement === document.body)) heading.current?.focus();
  }, [notice]);

  const run = (call: () => Promise<Subscription>, title: string) => {
    onTold(undefined);
    void press(
      call,
      () => {
        onTold({ id: sub.id, tone: 'success', title });
        heading.current?.focus();
      },
      (error) => onTold({ id: sub.id, tone: 'danger', ...failureText(x, error instanceof Refused ? error.status : 0, error instanceof Refused ? error.reason : '') }),
    );
  };

  const charging = open?.charging === true;
  const target = state !== 'active' || charging ? undefined : open ? { number: open.number, skipped: open.skipped } : { number: sub.nextNumber, skipped: sub.nextSkipped };
  const changeable = (state === 'active' || state === 'paused') && !charging;
  const card = saved.methods?.find(({ id }) => id === sub.methodId);
  const address = addresses.status === 'ready' ? addresses.data.find(({ id }) => id === sub.addressId) : undefined;
  const method = methods.find(({ key }) => key === sub.delivery);
  const said = (value: string, skipped: boolean) => (skipped ? x.skippedOn(day(value)) : day(value));

  const small = (label: string, spoken: string, onClick: () => void) => (
    <Button size="sm" variant="secondary" disabled={busy} aria-label={spoken} onClick={onClick}>
      {label}
    </Button>
  );
  return (
    <article aria-label={name} className="flex flex-col gap-5 rounded-skin border-skin border-line bg-surface p-5 md:p-6">
      <div className="flex gap-4">
        <ImageSlot shape="neutral" image={named?.card?.image?.path} alt="" className="w-20 shrink-0 self-start md:w-28" />
        <div className="flex min-w-0 flex-1 flex-wrap items-start justify-between gap-3">
          <div className="flex min-w-0 flex-col gap-1">
            <h2 ref={heading} tabIndex={-1} className="focus-ring break-words rounded-sm type-title">
              {name}
            </h2>
            <p className="text-muted">{x.contents(sub.quantity, x.every(sub.rhythm))}</p>
            {sub.discount > 0 && <Badge tone="accent">{x.discount(sub.discount)}</Badge>}
          </div>
          <StatusPill tone={TONES[state]} label={x.states[state]} />
        </div>
      </div>
      {notice}
      <Situation sub={sub} onOpen={onOpen} />
      {state !== 'ended' && (
        <dl className="grid gap-4 sm:grid-cols-2">
          {(open || sub.next) && (
            <Fact label={x.next}>
              {state === 'paused' ? sub.next && x.wouldGoOn(day(sub.next)) : open ? said(open.day, open.skipped) : said(sub.next!, sub.nextSkipped)}
              {state === 'active' && open && sub.next && <span className="type-small font-normal text-muted">{x.nextTold(said(sub.next, sub.nextSkipped))}</span>}
            </Fact>
          )}
          <Fact label={x.perDelivery}>{sub.total === undefined ? <span className="font-normal">{x.totalUnknown}</span> : <><span className="tabular-nums">{moneyIn(sub.total, sub.currency)}</span><span className="type-small font-normal text-muted">{x.totalMayChange}</span></>}</Fact>
          <Fact label={x.address}>{address ? addressLines(address.address).join(', ') : addresses.status === 'ready' ? x.addressGone : addresses.status === 'error' && x.unread}</Fact>
          <Fact label={x.delivery}>{localized(method?.names ?? {}, lang, sub.delivery)}</Fact>
          <Fact label={x.card}>{card ? cardName(p, card) : saved.methods ? x.cardGone : !saved.loading && x.unread}</Fact>
        </dl>
      )}
      <div className="flex flex-wrap gap-3">
        {target && (target.skipped ? small(x.unskip, x.unskipLabel(name), () => run(() => skipDelivery(sub.id, target.number, false, userId), x.done.unskip)) : small(x.skip, x.skipLabel(name), () => run(() => skipDelivery(sub.id, target.number, true, userId), x.done.skip)))}
        {changeable && (
          <>
            {small(x.edit, x.editLabel(name), () => onOpen('contents'))}
            {small(x.rhythm, x.rhythmLabel(name), () => onOpen('rhythm'))}
            {state === 'active' && sub.nearest && small(x.day, x.dayLabel(name), () => onOpen('day'))}
            {small(x.changeAddress, x.addressLabel(name), () => onOpen('address'))}
            {small(x.changeCard, x.cardLabel(name), () => onOpen('card'))}
          </>
        )}
        {state === 'active' && small(x.pause, x.pauseLabel(name), () => run(() => pauseSubscription(sub.id, userId), x.done.pause))}
        {state === 'paused' && small(x.resume, x.resumeLabel(name), () => onOpen('resume'))}
        {state === 'ended' && sub.takeUpUntil !== undefined && small(x.takeUpAgain, x.takeUpLabel(name), () => onOpen('resume'))}
        {(state === 'active' || state === 'paused') && (
          <Button size="sm" variant="ghost" disabled={busy} aria-label={x.endLabel(name)} onClick={() => onOpen('end')}>
            {x.end}
          </Button>
        )}
      </div>
    </article>
  );
}

function Fact({ label, children }: { label: string; children: ReactNode }) {
  return (
    <div className="flex flex-col gap-1">
      <dt className="type-caption font-semibold uppercase text-muted">{label}</dt>
      <dd className="flex flex-col gap-1 break-words font-semibold">{children}</dd>
    </div>
  );
}

/** Why it stands as it does, and what can be done about it. */
function Situation({ sub, onOpen }: { sub: Subscription; onOpen: (kind: DialogKind) => void }) {
  const x = useText(subscriptionText);
  const { locale } = useI18n();
  const { state, open, obstacle, reason, takeUpDay, nextTryDay } = sub;
  const why = reason !== undefined && Object.hasOwn(x.reasons, reason) ? x.reasons[reason] : undefined;
  const pay = open?.orderToPay !== undefined && (
    <Banner tone="warning" title={x.payTitle} action={<Link to={`/orders/${encodeURIComponent(open.orderToPay)}`} className={buttonClass({ variant: 'primary', size: 'sm' })}>{x.pay}</Link>}>
      {x.payBody}
    </Banner>
  );
  const charge = pay || (open?.charging && <Banner title={x.chargingTitle}>{x.chargingBody(serverDay(open.day, locale))}</Banner>);
  if (state === 'starting') return <p>{x.startingBody}</p>;
  if (state !== 'active') {
    return (
      <>
        <p>
          {why} {state === 'paused' ? x.pausedBody : x.endedBody} {takeUpDay !== undefined && x.takeUp(serverDay(takeUpDay, locale))}
        </p>
        {charge}
      </>
    );
  }
  if (charge) return charge;
  if (obstacle === undefined) return null;
  const [title, body] = Object.hasOwn(x.obstacles, obstacle) ? x.obstacles[obstacle]! : x.obstacleOther;
  // A delivery that has to be told again waits for that, whatever its next try and its card.
  const waits = obstacle === 'charge_declined' && open?.told;
  const next = waits && nextTryDay !== undefined && open.nextTry !== undefined && open.nextTry > Date.now() && x.nextTry(serverDay(nextTryDay, locale));
  const fix = ({ method_unusable: 'card', charge_declined: 'card', no_address: 'address', no_delivery: 'contents', total_too_small: 'contents' } as Record<string, DialogKind>)[obstacle];
  const words = { card: x.changeCard, address: x.changeAddress, contents: x.edit } as Record<string, string>;
  return (
    <Banner
      tone="warning"
      title={title}
      action={
        obstacle === 'email_not_verified' ? (
          <Link to="/account/profile" className={buttonClass({ variant: 'secondary', size: 'sm' })}>
            {x.toProfile}
          </Link>
        ) : (
          fix && (
            <Button variant="secondary" size="sm" onClick={() => onOpen(fix)}>
              {words[fix]}
            </Button>
          )
        )
      }
    >
      {body} {next} {waits && x.otherCard}
    </Banner>
  );
}

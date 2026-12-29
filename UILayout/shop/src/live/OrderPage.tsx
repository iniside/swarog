import { useEffect, useRef, useState } from 'react';
import type { ReactNode } from 'react';
import { Link, useLocation, useParams } from 'react-router';
import { Button, buttonClass } from '@kovan/ds/components/Button';
import { ConfirmSeal, ReservationBar } from '@kovan/ds/components/Checkout';
import { OrderSummary } from '@kovan/ds/components/Commerce';
import { Banner, Skeleton } from '@kovan/ds/components/Feedback';
import { OrderPointsLine } from '../features/points/OrderPointsLine';
import { useI18n, useText } from '../i18n/core';
import { ofSubscription, subscribingText } from '../i18n/subscribing';
import { loyaltyText } from '../i18n/loyalty';
import { useAsync } from '../lib/useAsync';
import { useAccount } from './account/session';
import { useMe } from './account/useMe';
import { companyIgnored, extrasIgnored, readAttempt, sameOrder, useAttempt } from './checkout/attempt';
import type { Attempt } from './checkout/attempt';
import { Known, StepHeading } from './checkout/Frame';
import { GiftCardOnOrder } from './checkout/GiftCardParts';
import { giftCardText } from './checkout/giftCardText';
import { leave } from './checkout/leave';
import { choosePayment, PaymentChoice } from './checkout/PaymentChoice';
import { abandonOrder, changeCard, payByCard, payOrder } from './checkout/placeOrder';
import type { MethodRefusal, Outcome } from './checkout/placeOrder';
import { requestPage } from './approvals';
import { approvalText } from './approvalText';
import { orderLineOf, useCart } from './cart';
import { CartExtras } from './CartExtras';
import { useCompany } from './company';
import { useNetGross } from './CompanyParts';
import { companyText } from './companyText';
import { useCartCode } from './useCartPricing';
import { useDraft } from './checkout/draft';
import { GuestOffer } from './GuestOffer';
import { lockerText } from './checkout/lockerText';
import { isLocker } from './delivery';
import { OrderLockerChoice } from './OrderLockerChoice';
import type { Kept } from './OrderLockerChoice';
import { mayStillBePaid, settleOrder, wasPaid } from './checkout/settle';
import { checkoutText } from './checkout/text';
import { extrasText } from './extrasText';
import { localized } from './family';
import { listPaymentProviders, shopPrice } from './orders';
import type { LiveOrder } from './orders';
import { useMyCards } from './giftCards';
import { soldExtras } from './quote';
import { History, Shipment } from './OrderHistory';
import { OrderProblem } from './OrderProblem';
import { PRESENT_FORM, PresentOnOrder } from './PresentOnOrder';
import { OrderReviews } from './OrderReviews';
import { checkoutOf } from './requestOrder';
import { orderText, stateName } from './orderText';
import { Returns } from './ReturnsSection';
import { setRows, setText } from './setText';
import { now, useOrder } from './useOrder';
import type { OrderRead } from './useOrder';
import { SUBSCRIPTIONS_PAGE } from './subscriptions';
import { useOrderPoints } from './useOrderPoints';
import { useArrival, useShipment } from './useShipment';
import type { ShipmentRead } from './useShipment';

/** How long the store holds an order's stock, for drawing how much of it is gone. */
const HOLD_MS = 35 * 60_000;

/** One order: where the payment provider sends the customer back, and where they come later. */
export function OrderPage() {
  const x = useText(orderText);
  const c = useText(checkoutText);
  const { id = '' } = useParams();
  const { status, userId } = useAccount();
  return (
    <Known>
      {status === 'signedIn' ? (
        <Order key={`${userId} ${id}`} id={id} userId={userId} />
      ) : (
        <Unshown
          title={readAttempt()?.orderId === id ? x.lostTitle : x.signInTitle}
          body={readAttempt()?.orderId === id ? x.lostBody : x.signInBody}
          action={
            status === 'signedOut' && (
              <Link to="/signin" state={{ from: `/orders/${encodeURIComponent(id)}` }} className={buttonClass({ variant: 'primary', size: 'lg' })}>
                {c.signIn}
              </Link>
            )
          }
        />
      )}
    </Known>
  );
}

function Unshown({ title, body, action }: { title: string; body: string; action?: ReactNode }) {
  return (
    <div className="flex flex-col items-start gap-4">
      <StepHeading title={title} />
      <p>{body}</p>
      {action}
    </div>
  );
}

function Order({ id, userId }: { id: string; userId: string }) {
  const x = useText(orderText);
  const c = useText(checkoutText);
  const read = useOrder(id, userId);
  const { order } = read;
  useEffect(() => {
    if (order && !(read.asking && mayStillBePaid(order))) void settleOrder(order);
  }, [order, read.asking]);

  if (!read.read) {
    return read.failed ? (
      <Banner tone="danger" title={x.failed} action={<Button variant="secondary" onClick={read.again}>{c.retry}</Button>}>
        {c.downBody}
      </Banner>
    ) : (
      <Skeleton className="h-40 w-full" label={c.loading} />
    );
  }
  // Somebody else's order and an unknown id are told alike.
  if (!order) return <NoOrder id={id} userId={userId} />;
  return <Shown order={order} userId={userId} read={read} />;
}

/** A guest may have followed the link of a mail to an order of their account. */
function NoOrder({ id, userId }: { id: string; userId: string }) {
  const x = useText(orderText);
  const c = useText(checkoutText);
  const me = useMe(userId);
  const guest = me.status === 'ready' && me.data.guest;
  return (
    <Unshown
      title={x.none}
      body={guest ? `${x.noneBody} ${x.noneGuest}` : x.noneBody}
      action={
        guest && (
          <Link to="/signin" state={{ from: `/orders/${encodeURIComponent(id)}`, notTheGuests: true }} className={buttonClass({ variant: 'primary', size: 'lg' })}>
            {c.signIn}
          </Link>
        )
      }
    />
  );
}

function Shown({ order, userId, read }: { order: LiveOrder; userId: string; read: OrderRead }) {
  const x = useText(orderText);
  const a = useText(approvalText).order;
  const b = useText(subscribingText);
  const l = useText(loyaltyText);
  const { attempt } = useAttempt();
  const me = useMe(userId);
  const { guestsCannotRegister } = useAccount();
  const mine = attempt?.orderId === order.id && attempt.userId === userId ? attempt : undefined;
  /** This browser opened the order's payment page: the customer is coming back from it. */
  const back = mine?.opened === true;
  const name = order.number ?? order.id;

  const paid = wasPaid(order);
  /** Over by the clock or the sweep, and the payment opened from here may still arrive: not told as over yet. */
  const late = read.asking && mayStillBePaid(order);
  const waiting = order.payable && back && read.asking;
  const line = waiting ? x.waiting : stateName(x, order, late);
  const state = order.payable
    ? { body: waiting ? x.waitingBody : x.unconfirmedBody, seal: 'waiting' as const }
    : late
      ? { body: x.lateBody, seal: 'waiting' as const }
      : order.refunding
        ? { body: x.refundingBody, seal: 'waiting' as const }
        : {
          paid: { body: x.paidBody, seal: 'confirmed' as const },
          fulfilled: { body: x.paidBody, seal: 'confirmed' as const },
          refunded: { body: x.refundedBody, seal: 'confirmed' as const },
          chargeback: { body: x.chargebackBody, seal: 'failed' as const },
          cancelled: { body: order.subscription ? b.orderUnpaid : x.cancelledBody, seal: 'failed' as const },
          pending: order.charging ? { body: x.chargingBody, seal: 'waiting' as const } : { body: order.subscription ? b.orderUnpaid : x.expiredBody, seal: 'failed' as const },
        }[order.state];
  const shipment = useShipment(order, userId);
  useArrival(order, shipment.shipment, read.again);
  const locker = lockerState(order, shipment);
  const kept = useRef<Kept>(undefined);
  const [presentLost, setPresentLost] = useState(false);
  const [presentUnsent, setPresentUnsent] = useState(false);
  const points = useOrderPoints(order, userId);
  const guest = me.status === 'ready' && me.data.guest;

  return (
    <div className="mx-auto flex w-full max-w-2xl flex-col gap-6">
      <StepHeading title={x.title(name)} />
      <ConfirmSeal state={state.seal} label={line} />
      <p className="text-center text-muted">{state.body}</p>
      {order.subscription && (
        <p className="text-center">
          {ofSubscription(b, order.subscription.percent)}.{' '}
          <Link to={SUBSCRIPTIONS_PAGE} className="focus-ring rounded-sm underline">
            {b.toMine}
          </Link>
        </p>
      )}
      {read.failed && (
        <Banner tone="warning" title={x.stale} action={<Button variant="secondary" size="sm" onClick={read.again}>{x.again}</Button>} />
      )}
      <OrderProblem order={order} userId={userId} shipment={shipment} again={read.again} />
      {order.payable && <Unpaid order={order} userId={userId} attempt={mine} read={read} shipment={shipment} kept={kept} guest={guest} presentUnsent={presentUnsent} onPresent={setPresentLost} />}
      {order.state === 'paid' && !order.refunding && locker === 'missing' && <OrderLockerChoice order={order} userId={userId} shipment={shipment} mine={mine} kept={kept} again={read.again} onPresent={setPresentLost} />}
      {!paid && !order.payable && !order.subscription && !late && (
        <>
          {order.approvalId !== undefined && order.company && (
            <Link to={requestPage(order.company.id, order.approvalId)} className={buttonClass({ variant: 'primary', size: 'lg' })}>
              {a.toRequest}
            </Link>
          )}
          <Link to="/cart" className={buttonClass({ variant: order.approvalId !== undefined && order.company ? 'secondary' : 'primary', size: 'lg' })}>
            {x.toCart}
          </Link>
        </>
      )}
      <PresentOnOrder order={order} userId={userId} shipment={shipment} mine={mine} onUnsent={setPresentUnsent} dropped={presentLost} onSaved={setPresentLost} again={read.again} />
      <Summary order={order} />
      {points && <OrderPointsLine order={points} note={guest && (guestsCannotRegister ? l.guest : `${l.guest} ${l.guestKeep}`)} />}
      <History order={order} shipment={shipment.shipment ?? undefined} />
      <Shipment order={order} read={shipment} />
      {paid && <Returns order={order} userId={userId} again={read.again} />}
      {order.state === 'fulfilled' && <OrderReviews order={order} userId={userId} />}
      {guest && <GuestOffer order={order} points={points !== null} />}
      {paid && (
        <Link to="/products" className={buttonClass({ variant: 'secondary' })}>
          {x.shop}
        </Link>
      )}
    </div>
  );
}

/**
 * What the page knows of the locker of an order: `missing` only where the server answered so and one can
 * still be taken. No answer is `unknown`. Undefined for a courier.
 */
function lockerState(order: LiveOrder, { shipment, failed }: ShipmentRead) {
  if (!isLocker(order.delivery)) return undefined;
  if (shipment === undefined) return failed ? 'unknown' : 'loading';
  return shipment === null || (!shipment.locker && shipment.status === 'awaiting') ? 'missing' : 'held';
}

/** A change of address, locker or present begun in the checkout for this very order and not sent. */
function useUnsentChange(attempt: Attempt | undefined) {
  const lines = useCart((s) => s.lines);
  const code = useCartCode();
  const { companyId } = useCompany();
  const { method, address, email, typed, savedId, locker, present, requestId: begunFor } = useDraft();
  const requestId = attempt?.requestId;
  const begun = [address, email, typed, savedId, locker, present].some((part) => part !== undefined);
  // The checkout of a request starts from what was sent, for its own company, and not from the cart.
  if (!begun || !attempt?.addressed || begunFor !== requestId || !sameOrder(attempt, requestId !== undefined ? { ...attempt, code: undefined, companyId: attempt.companyId, requestId, method } : { lines: lines.map(orderLineOf), method, code, companyId, requestId })) return undefined;
  return `${checkoutOf(attempt)}/${address && email ? 'review' : 'address'}`;
}

/** The last press, as the page tells about it. */
type Told = Extract<Outcome['kind'], 'payFailed' | 'payElsewhere' | 'providers' | 'otherUser' | 'lost'> | MethodRefusal | 'choose' | 'cancelFailed';

function Unpaid({ order, userId, attempt, read, shipment, kept, guest, presentUnsent, onPresent }: { order: LiveOrder; userId: string; attempt?: Attempt; read: OrderRead; shipment: ShipmentRead; kept: { current?: Kept }; guest: boolean; /** The form below holds a present that is not sent. */ presentUnsent: boolean; onPresent: (dropped: boolean) => void }) {
  const p = useText(lockerText);
  const locker = lockerState(order, shipment);
  const unsent = useUnsentChange(attempt);
  const y = useText(companyText);
  const e = useText(extrasText);
  const ignored = attempt === undefined ? undefined : companyIgnored(attempt, order) ? y : extrasIgnored(attempt, order) ? e : undefined;
  const x = useText(orderText);
  const c = useText(checkoutText);
  const providers = useAsync(listPaymentProviders, []);
  const [picked, setPicked] = useState<string>();
  // The review page sends the customer here with the reason it could not change the method.
  const sent = useLocation().state as { refused?: MethodRefusal; card?: string } | null;
  const [told, setTold] = useState<Told | undefined>(sent?.refused);
  /** The word about the gift card, told until the next press. */
  const [cardTold, setCardTold] = useState(sent?.card);
  const t = useText(giftCardText);
  const { card } = order;
  const mine = useMyCards(userId, !card && !order.company && !order.subscription);
  const left = card?.left ?? order.total;
  /** The card pays for all of it. */
  const covered = card?.state === 'on' && card.left === 0;
  const [busy, setBusy] = useState<'pay' | 'cancel' | 'card'>();
  /** Of the last refused change: whether the earlier method is known. */
  const [namesEarlier, setNamesEarlier] = useState(false);
  /** Ahead of `busy`, which a second click in the same moment does not see yet. */
  const running = useRef(false);
  const here = useRef(true);
  /** The time the server was already asked about after the countdown ended. */
  const ended = useRef<string>(undefined);
  const alert = useRef<HTMLDivElement>(null);
  const choice = choosePayment(attempt, providers.status === 'ready' ? providers.data : [], picked, left, order.currency);
  /** Paying an order that holds no address would leave it with nowhere to go. */
  const unaddressed = locker !== 'held' && attempt !== undefined && !attempt.addressed;
  /** The payment is not offered: the order has nowhere to go, or it is not yet known whether it has. */
  const held = locker === 'missing' || locker === 'loading' || unaddressed || ignored !== undefined;

  const { again, take } = read;
  useEffect(() => {
    here.current = true;
    // Back from the provider's page, the browser may show this one as it was left.
    const shown = (event: PageTransitionEvent) => {
      if (!event.persisted) return;
      running.current = false;
      setBusy(undefined);
      again();
    };
    window.addEventListener('pageshow', shown);
    return () => {
      here.current = false;
      window.removeEventListener('pageshow', shown);
    };
  }, [again]);
  useEffect(() => {
    if (told || cardTold) alert.current?.focus();
  }, [told, cardTold]);

  async function change(cardId: string | undefined) {
    if (running.current) return;
    running.current = true;
    setBusy('card');
    setTold(undefined);
    setCardTold(undefined);
    const changed = await changeCard(order.id, userId, cardId);
    running.current = false;
    if (!here.current) return;
    setBusy(undefined);
    setPicked(undefined);
    if (typeof changed !== 'string') {
      take(changed);
      return;
    }
    setCardTold(changed);
    // The balance shown may be what the refusal is about.
    mine.reload();
    again();
  }

  async function pay() {
    if (running.current) return;
    if (!covered && !choice.chosen) {
      setTold('choose');
      return;
    }
    running.current = true;
    setBusy('pay');
    setTold(undefined);
    setCardTold(undefined);
    const outcome = covered ? await payByCard(order.id, userId) : await payOrder(order.id, userId, choice.chosen!, left);
    if (!here.current) return;
    // A second tab may change the method meanwhile: from now on what is remembered says which one is open.
    if (outcome.kind === 'leave' || outcome.kind === 'methodRefused') setPicked(undefined);
    if (outcome.kind === 'leave') {
      leave(outcome.url);
      return;
    }
    running.current = false;
    setBusy(undefined);
    if (outcome.kind === 'order') again();
    else if (outcome.kind === 'card') {
      setCardTold(outcome.word);
      again();
    } else if (outcome.kind === 'methodRefused') {
      setTold(outcome.word);
      setNamesEarlier(outcome.namesEarlier);
      if (outcome.word === 'session_paid') again();
    } else setTold(outcome.kind as Told);
    if (outcome.kind === 'providers') providers.reload();
  }

  async function cancel() {
    if (running.current) return;
    running.current = true;
    setBusy('cancel');
    setTold(undefined);
    setCardTold(undefined);
    const outcome = await abandonOrder(order.id, userId);
    running.current = false;
    if (!here.current) return;
    setBusy(undefined);
    if (outcome.kind === 'cancelFailed') setTold('cancelFailed');
    else again();
  }

  const words = told && {
    choose: [c.choose, c.chooseBody],
    providers: [c.providersOutcome, c.providersOutcomeBody],
    payFailed: [c.payFailed, c.payFailedBody],
    payElsewhere: [c.payElsewhere, x.payElsewhereBody],
    otherUser: [c.otherUser, c.otherUserBody],
    cancelFailed: [c.cancelFailed, c.cancelFailedBody],
    lost: [c.lost, c.payFailedBody],
    session_paid: [c.sessionPaid, c.sessionPaidBody],
    session_still_open: [c.notChanged, namesEarlier ? c.stillOpenBody : c.stillOpenUnnamedBody],
    session_no_answer: [c.notChanged, c.noAnswerBody],
  }[told];

  return (
    <>
      {read.endsAt !== undefined && (
        <ReservationBar
          startedAt={read.endsAt - Math.max(HOLD_MS, order.timeLeft ?? 0)}
          endsAt={read.endsAt}
          now={now}
          label={x.timeLeft}
          text={x.timeText}
          expiredLabel={x.timeUp}
          onExpire={() => {
            if (ended.current === order.payableUntil) return;
            ended.current = order.payableUntil;
            again();
          }}
        />
      )}
      {!read.asking && (
        <Button variant="secondary" onClick={again}>
          {x.again}
        </Button>
      )}
      {cardTold && !words && (
        <div ref={alert} tabIndex={-1} className="focus-ring rounded-skin">
          <Banner tone="warning" title={t.check}>
            {t.refused[cardTold] ?? t.refused.lost}
          </Banner>
        </div>
      )}
      {words && !(choice.closed && told === 'payElsewhere') && (
        <div ref={alert} tabIndex={-1} className="focus-ring rounded-skin">
          <Banner tone={told === 'choose' ? 'warning' : 'danger'} title={words[0]!}>
            {words[1]}
          </Banner>
        </div>
      )}
      <section aria-label={c.payment} className="flex flex-col gap-3 border-t border-line pt-4">
        {ignored ? (
          <Banner tone="warning" title={ignored.ignored}>
            {ignored.ignoredBody}
          </Banner>
        ) : locker === 'missing' ? (
          <OrderLockerChoice order={order} userId={userId} shipment={shipment} mine={attempt} kept={kept} again={again} onPresent={onPresent} />
        ) : locker === 'loading' ? (
          <Skeleton className="h-12 w-full" label={c.loading} />
        ) : unaddressed ? (
          <Banner tone="warning" title={x.noAddress} action={<Link to={`${checkoutOf(attempt)}/address`} className={buttonClass({ variant: 'secondary', size: 'sm' })}>{x.toAddress}</Link>}>
            {x.noAddressBody}
          </Banner>
        ) : (
          <>
            {locker === 'unknown' && !attempt && <p className="type-small text-warning">{p.unreadUnknown}</p>}
            {presentUnsent ? (
              <Banner tone="warning" title={p.unsent} action={<Button variant="secondary" size="sm" onClick={() => document.getElementById(PRESENT_FORM)?.focus()}>{p.finish}</Button>} />
            ) : (
              unsent && <Banner tone="warning" title={p.unsent} action={<Link to={unsent} className={buttonClass({ variant: 'secondary', size: 'sm' })}>{p.finish}</Link>} />
            )}
            <GiftCardOnOrder order={order} mine={mine} guest={guest} changing={busy === 'card'} busy={busy === 'pay' || busy === 'cancel'} onChange={(cardId) => void change(cardId)} />
            {(!card || card.state === 'on') && !covered && <PaymentChoice providers={providers} choice={choice} busy={busy !== undefined} cancelling={busy === 'cancel'} onPick={setPicked} onCancel={() => void cancel()} />}
            {(covered || ((!card || card.state === 'on') && choice.options.length > 0)) && (
              <Button size="lg" loading={busy === 'pay'} disabled={busy === 'cancel' || busy === 'card'} onClick={() => void pay()}>
                {covered ? t.payAll : x.pay}
              </Button>
            )}
            <p role="status" className="type-small text-muted">
              {busy === 'pay' && (covered ? t.paying : x.opening)}
            </p>
          </>
        )}
        {/* A closed provider's banner offers the cancel itself. */}
        {(held || covered || (card && card.state !== 'on') || !choice.closed) && (
          <Button variant="ghost" loading={busy === 'cancel'} disabled={busy === 'pay' || busy === 'card'} onClick={() => void cancel()}>
            {x.cancel}
          </Button>
        )}
        <p className="type-small text-muted">{x.cancelNote}</p>
      </section>
    </>
  );
}

function Summary({ order }: { order: LiveOrder }) {
  const x = useText(orderText);
  const c = useText(checkoutText);
  const s = useText(setText);
  const { lang, moneyIn } = useI18n();
  const y = useText(companyText);
  const money = (minor: number) => moneyIn(minor, order.currency);
  const e = useText(extrasText);
  const both = useNetGross(order.currency);
  const { delivery, code, sets, company, card, refundedInParts } = order;
  const t = useText(giftCardText);
  /** An order that is over without a payment took nothing from the card. */
  const byCard = card?.amount !== undefined && (order.payable || wasPaid(order)) ? card.amount : undefined;
  /** Where the money given back went, by what of it the card has. */
  const returned = (all: number, toCard: number) => [...(toCard > 0 ? [t.refundToCard(money(toCard))] : []), ...(all > toCard ? [t.refundElsewhere(money(all - toCard))] : [])];
  const whole = order.state === 'refunded' && byCard !== undefined;
  /** What the lines come to at the shop's prices. */
  const before = (sets ?? []).reduce((sum, set) => sum + set.takenOff, order.linesTotal + (code?.takenOff ?? 0));
  return (
    <section aria-label={x.products} className="flex flex-col gap-3 border-t border-line pt-4">
      {company && (
        <section aria-label={y.company} className="flex flex-col gap-2">
          <h2 className="type-title">{y.company}</h2>
          <address className="not-italic">
            {[company.name, company.taxNumber && y.taxNumber(company.taxNumber), company.address.line1, company.address.line2, [company.address.postal_code, company.address.city].filter(Boolean).join(' '), company.address.country].filter(Boolean).map((row, at) => (
              <div key={at}>{row}</div>
            ))}
          </address>
        </section>
      )}
      <h2 className="type-title">{x.products}</h2>
      <ul className="flex flex-col gap-2">
        {order.lines.map((line, at) => {
          const set = sets?.find(({ id }) => id === line.set);
          return (
            <li key={at} className="flex justify-between gap-4">
              <span className="flex flex-col">
                <span>
                  {line.title} × {line.quantity}
                </span>
                {company && <span className="type-small text-muted">{y.each(both(line.net, line.unitPrice))}</span>}
                {set && <span className="type-small text-success">{s.inSet(line.quantity, s.tag(set.percent), money(line.listPrice ?? line.unitPrice))}</span>}
                {code && line.listPrice! > line.unitPrice && <span className="type-small text-muted">{x.withCode(money(line.unitPrice))}</span>}
                {line.extras && <CartExtras line={line} priced={soldExtras(line)} money={money} />}
              </span>
              <span className="tabular-nums">{company ? both(line.netTotal, line.unitPrice * line.quantity) : money(shopPrice(line) * line.quantity)}</span>
            </li>
          );
        })}
      </ul>
      <OrderSummary
        title={x.summary}
        rows={[
          { label: company ? y.sumGross : x.sum, value: money(before) },
          ...setRows(sets, s, lang, money),
          ...(code ? [{ label: sets ? x.codeRow(code.code) : x.code(code.code, code.percent), value: `−${money(code.takenOff)}` }] : []),
          ...(order.extrasTotal ? [{ label: e.row, value: money(order.extrasTotal) }] : []),
          ...(delivery ? [{ label: `${x.delivery}: ${localized(delivery.names, lang, delivery.key)}`, value: delivery.price === 0 ? x.free : company ? both(delivery.net, delivery.price) : money(delivery.price) }] : []),
          ...(company && order.net !== undefined ? [{ label: y.netTotal, value: money(order.net) }] : []),
        ]}
        totalLabel={company ? y.toPay : x.total}
        total={money(order.total)}
        totalNote={order.vat === undefined ? undefined : c.vatIncluded(money(order.vat))}
        after={byCard === undefined ? undefined : [{ label: t.fromCard(card!.number ?? ''), value: `−${money(byCard)}` }, ...(card!.left > 0 || order.payable ? [{ label: order.payable ? t.leftToPay : t.paidOtherwise, value: money(card!.left) }] : [])]}
      />
      {refundedInParts !== undefined && !whole && <p className="font-semibold">{x.refundedPart(money(refundedInParts))}</p>}
      {(whole ? returned(order.total, byCard) : refundedInParts !== undefined && card?.refunded !== undefined ? returned(refundedInParts, card.refunded) : []).map((part) => (
        <p key={part}>{part}</p>
      ))}
    </section>
  );
}

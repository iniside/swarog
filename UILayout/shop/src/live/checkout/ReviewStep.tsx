import { useEffect, useRef, useState } from 'react';
import type { ReactNode } from 'react';
import { Link, useNavigate } from 'react-router';
import { Button, buttonClass } from '@kovan/ds/components/Button';
import { Banner, Skeleton } from '@kovan/ds/components/Feedback';
import { useI18n, useText } from '../../i18n/core';
import { useAsync } from '../../lib/useAsync';
import { addressLines } from '../account/addresses';
import { useAccount } from '../account/session';
import { useMe } from '../account/useMe';
import { approvalText } from '../approvalText';
import { dropCode, lineKey } from '../cart';
import { CartExtras } from '../CartExtras';
import { useNetGross, useOverLimit } from '../CompanyParts';
import { APPROVAL_UNSUPPORTED, APPROVAL_USED, COMPANY_OVER_LIMIT } from '../companyPrices';
import { companyText } from '../companyText';
import { codeText, reasonOf } from '../codeText';
import type { DeliveryMethod } from '../delivery';
import { extrasText } from '../extrasText';
import { localized } from '../family';
import { usable, useMyCards } from '../giftCards';
import type { LockerWord } from '../lockers';
import { getShipment, listPaymentProviders, lockerOf } from '../orders';
import { CODE_ALREADY_USED, CODE_HELD_BY_UNPAID_ORDER } from '../quote';
import type { CartPrice, OrderLimit } from '../quote';
import { PresentShown } from '../PresentParts';
import { presentToSend } from '../presents';
import type { PresentWord } from '../presents';
import { presentText } from '../presentText';
import { useApprovalReason } from '../RequestNotice';
import { useCheckoutPaths, useRequestOrder } from '../requestOrder';
import { inSetNotes, loweredNotes, setText } from '../setText';
import { extrasOf, pieceOf, refusedExtras } from '../useCartPricing';
import type { Pricing } from '../useCartPricing';
import { linesOf, lineName, useCartRows } from '../useCartRows';
import type { CartRow, CartRows } from '../useCartRows';
import { AskApproval } from './AskApproval';
import { strayAttempt, useAttempt } from './attempt';
import type { Attempt } from './attempt';
import { useDraft } from './draft';
import { CheckoutLayout, focusHeading, Gate, retrying, useAddressed, useResumed } from './Frame';
import { CardSplit, GiftCardPicker } from './GiftCardParts';
import { giftCardText } from './giftCardText';
import { leave } from './leave';
import { LockerCard } from './LockerSearch';
import { lockerText } from './lockerText';
import { choosePayment, PaymentChoice } from './PaymentChoice';
import { abandonOrder, placeOrder } from './placeOrder';
import type { MethodRefusal, Outcome } from './placeOrder';
import { checkoutText } from './text';
import { useDelivery } from './useDelivery';

/** The last press, as the page tells about it. */
type Told = { kind: Exclude<Outcome['kind'], 'leave' | 'order' | 'card' | 'methodRefused' | 'lockerRefused' | 'presentRefused'> | MethodRefusal | LockerWord | PresentWord | 'choose' | 'cancelFailed'; total: string; code?: string; word?: string; namesEarlier?: boolean; orderId?: string; limit?: OrderLimit; price?: CartPrice };

export function ReviewStep() {
  const x = useText(checkoutText);
  const cart = useCartRows();
  const { methods, chosen, pricing, delivery } = useDelivery(cart);
  return (
    <Gate step="review" cart={cart}>
      <CheckoutLayout step="review" title={x.reviewTitle} cart={cart} pricing={pricing} delivery={delivery}>
        {/* Mounted anew for another buyer, so nothing told about one is shown to the other. */}
        <Review key={pricing.companyId ?? ''} cart={cart} pricing={pricing} chosen={chosen} delivery={delivery} methods={methods} />
      </CheckoutLayout>
    </Gate>
  );
}

function Part({ title, change, to, children }: { title: string; change: string; to: string; children: ReactNode }) {
  return (
    <section aria-label={title} className="flex flex-col gap-2 border-t border-line pt-4">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <h2 className="type-title">{title}</h2>
        <Link to={to} className="focus-ring inline-flex min-h-11 items-center rounded-sm type-small underline">
          {change}
        </Link>
      </div>
      {children}
    </section>
  );
}

/** The locker the made order holds; until the server names it, or without an answer, only that it holds one. */
function HeldLocker({ attempt, userId }: { attempt?: Attempt; userId: string }) {
  const p = useText(lockerText);
  const read = useAsync(async () => (attempt?.orderId ? getShipment(attempt.orderId, userId) : undefined), [attempt, userId]);
  // Another tab may have changed the locker, and a change that writes the same attempt again tells no event.
  const { reload } = read;
  useEffect(() => {
    const visible = () => document.visibilityState === 'visible' && reload();
    const restored = (event: PageTransitionEvent) => event.persisted && reload();
    document.addEventListener('visibilitychange', visible);
    window.addEventListener('focus', reload);
    window.addEventListener('pageshow', restored);
    return () => {
      document.removeEventListener('visibilitychange', visible);
      window.removeEventListener('focus', reload);
      window.removeEventListener('pageshow', restored);
    };
  }, [reload]);
  const held = read.status === 'ready' && read.data ? lockerOf(read.data) : undefined;
  return held ? <LockerCard locker={held} /> : <p>{p.heldShort}</p>;
}

function Review({ cart, pricing, chosen, delivery, methods }: { cart: CartRows; pricing: Pricing; chosen?: DeliveryMethod; delivery?: number | null; methods: { status: 'loading' | 'error' | 'ready'; reload: () => void } }) {
  const x = useText(checkoutText);
  const p = useText(lockerText);
  const g = useText(presentText);
  const k = useText(codeText);
  const s = useText(setText);
  const { lang, moneyIn } = useI18n();
  const y = useText(companyText);
  const e = useText(extrasText);
  const { code, price, companyId } = pricing;
  const currency = price?.currency ?? cart.currency!;
  const money = (minor: number) => moneyIn(minor, currency);
  const both = useNetGross(currency);
  const overLimit = useOverLimit();
  const approvalReason = useApprovalReason();
  const a = useText(approvalText).order;
  const { start, products } = useCheckoutPaths();
  const requestId = useRequestOrder()?.id;
  const approved = pricing.approval?.fits === true;
  const navigate = useNavigate();
  const { status, userId } = useAccount();
  const { attempt } = useAttempt();
  const { address, email, method, toLocker, locker, present } = useDraft();
  const addressed = useAddressed(cart);
  const resumed = useResumed(cart);
  const providers = useAsync(listPaymentProviders, []);
  const [picked, setPicked] = useState<string>();
  const [cardId, setCardId] = useState<string>();
  const t = useText(giftCardText);
  const [told, setTold] = useState<Told>();
  const [busy, setBusy] = useState(false);
  const [cancelling, setCancelling] = useState(false);
  /** Ahead of `busy`, which a second click in the same moment does not see yet. */
  const running = useRef(false);
  const here = useRef(true);
  const alert = useRef<HTMLDivElement>(null);
  const firstDelivery = useRef<string>(undefined);

  useEffect(() => {
    here.current = true;
    // Back from the provider's page, the browser may show this one as it was left.
    const shown = (event: PageTransitionEvent) => {
      if (!event.persisted) return;
      running.current = false;
      setBusy(false);
    };
    window.addEventListener('pageshow', shown);
    return () => {
      here.current = false;
      window.removeEventListener('pageshow', shown);
    };
  }, []);
  useEffect(() => {
    if (told) alert.current?.focus();
  }, [told]);

  const ready = cart.check.status === 'done' && methods.status === 'ready';
  const stale = ready && delivery === undefined;
  /** The company's price is still to come, and the page counts none of its own. */
  const unpriced = companyId !== undefined && !price;
  const cost = delivery === undefined ? undefined : delivery === null ? x.noChargeShort : unpriced ? '—' : delivery === 0 ? x.free : price?.company ? both(price.company.deliveryNet, delivery) : money(delivery);
  if (ready && !unpriced) firstDelivery.current ??= cost;
  /** An order already made keeps its method when the shop offers it no more. */
  const way = chosen ?? pricing.order?.delivery;
  const total = price?.total ?? cart.sum + (delivery ?? 0);
  /** Ordered only at the shop's own total, and with a code or an extra only when it counts: else the customer takes it off. */
  const priced = refusedExtras(pricing, cart).length === 0 && (pricing.status === 'none' || (price !== undefined && pricing.status === 'ready' && !pricing.refusal && !pricing.obstacle));

  /** Only a manager's approval lets this cart be ordered. */
  const over = pricing.obstacle?.reason === COMPANY_OVER_LIMIT && price !== undefined && delivery !== undefined;

  /** The approval made an order already, or cannot be used here now: this one is neither ordered nor asked about again. */
  const shut = pricing.approval?.reason === APPROVAL_USED || (over && pricing.approval?.reason === APPROVAL_UNSUPPORTED);

  const lineAmount = (row: CartRow) => {
    const amounts = price?.company?.lines[lineKey(row.line)];
    return amounts ? both(amounts.netTotal, amounts.total) : unpriced ? '—' : money(pieceOf(pricing, row).price * row.line.quantity);
  };

  /** The card the order already made holds; it is changed on the order's own page. */
  const held = pricing.order?.total === total ? pricing.order.card : undefined;
  const mine = useMyCards(userId, status === 'signedIn' && companyId === undefined && requestId === undefined && total > 0 && !held);
  const me = useMe(userId, mine.cards !== null);
  const card = mine.cards?.find((one) => one.id === cardId && usable(one, currency));
  /** What is left to pay beside the card. The store may hold another amount; the press then ends on the order's page. */
  const left = held ? held.left : card ? Math.max(0, total - card.balance) : total;
  const covered = left === 0 && (held ?? card) !== undefined;
  const choice = choosePayment(resumed, providers.status === 'ready' ? providers.data : [], picked, left, currency);
  const { closed, options, chosen: paying } = choice;

  async function press() {
    if (running.current) return;
    if (!paying && !covered) {
      setTold({ kind: 'choose', total: '' });
      return;
    }
    running.current = true;
    setBusy(true);
    setTold(undefined);
    const outcome = await placeOrder({ lines: linesOf(cart), method: method ?? null, total, currency, ...(!covered && { way: paying }), ...(card && { giftCard: card.id }), ...((held ?? card) && { left }), companyId, ...(requestId !== undefined && { requestId, approved }), ...(price && { price }) });
    // The customer went elsewhere meanwhile; the order waits for them.
    if (!here.current) return;
    // A second tab may change the method meanwhile: from now on what is remembered says which one is open.
    if (outcome.kind === 'leave' || outcome.kind === 'methodRefused') setPicked(undefined);
    if (outcome.kind === 'leave') {
      leave(outcome.url);
      return;
    }
    running.current = false;
    setBusy(false);
    if (outcome.kind === 'order') {
      void navigate(`/orders/${encodeURIComponent(outcome.id)}`);
      return;
    }
    if (outcome.kind === 'card') {
      void navigate(`/orders/${encodeURIComponent(outcome.id)}`, { state: { card: outcome.word } });
      return;
    }
    // Paid already: the order's page reads it again and says so while the payment is not booked yet.
    if (outcome.kind === 'methodRefused' && outcome.word === 'session_paid') {
      void navigate(`/orders/${encodeURIComponent(outcome.id)}`, { state: { refused: outcome.word } });
      return;
    }
    if (outcome.kind === 'companyIgnored' || outcome.kind === 'extrasIgnored' || outcome.kind === 'presentIgnored') {
      setTold({ kind: outcome.kind, total: '', orderId: outcome.id });
      return;
    }
    if (outcome.kind === 'lockerRefused' || outcome.kind === 'presentRefused') {
      setTold({ kind: outcome.word, total: '', orderId: outcome.id });
      return;
    }
    const refusal = outcome.kind === 'refused' ? outcome.word : undefined;
    const word = refusal === COMPANY_OVER_LIMIT && approved ? APPROVAL_UNSUPPORTED : refusal;
    setTold({ kind: outcome.kind === 'methodRefused' ? outcome.word : outcome.kind, total: money(total), code, word, limit: outcome.kind === 'refused' && word === refusal ? outcome.limit : undefined, price, namesEarlier: outcome.kind === 'methodRefused' && outcome.namesEarlier });
    if (outcome.kind === 'refused') {
      if (word === CODE_ALREADY_USED && code !== undefined) dropCode(code);
      cart.check.again();
      methods.reload();
    }
    if (outcome.kind === 'providers') providers.reload();
  }

  async function abandon({ orderId, userId: owner }: Attempt) {
    if (running.current) return;
    running.current = true;
    setCancelling(true);
    const outcome = await abandonOrder(orderId!, owner);
    running.current = false;
    if (!here.current) return;
    setCancelling(false);
    if (outcome.kind === 'order') void navigate(`/orders/${encodeURIComponent(outcome.id)}`);
    else setTold(outcome.kind === 'cancelFailed' ? { kind: 'cancelFailed', total: '' } : undefined);
  }

  const words = {
    choose: [x.choose, x.chooseBody],
    refused: [x.refused, x.refusedBody],
    providers: [x.providersOutcome, x.providersOutcomeBody],
    notStarted: [x.notStarted, x.notStartedBody],
    addressChanged: [x.addressChanged, x.addressChangedBody],
    addressGone: [x.addressGone, x.addressGoneBody],
    addressRefused: [x.addressRefused, x.addressRefusedBody],
    companyIgnored: [y.ignored, y.ignoredBody],
    extrasIgnored: [e.ignored, e.ignoredBody],
    presentIgnored: [g.ignored, g.ignoredBody],
    addressNeeded: [x.addressNeeded, x.addressNeededBody],
    otherUser: [x.otherUser, x.otherUserBody],
    payFailed: [x.payFailed, x.payFailedBody],
    payElsewhere: [x.payElsewhere, x.payElsewhereBody],
    cancelFailed: [x.cancelFailed, x.cancelFailedBody],
    lost: [x.lost, x.lostBody],
    session_paid: [x.sessionPaid, x.sessionPaidBody],
    session_still_open: [x.notChanged, told?.namesEarlier ? x.stillOpenBody : x.stillOpenUnnamedBody],
    session_no_answer: [x.notChanged, x.noAnswerBody],
    ...p.refused,
    ...g.refused,
  }[told?.kind ?? 'lost'];
  const word = told?.code !== undefined && told.word?.startsWith('code_') ? told.word : undefined;
  const extraWord = told?.word?.startsWith('extra_') ? told.word : undefined;
  const known = extraWord ? e.oneOf(e.refused[extraWord] ?? e.refusedOther) : told?.limit ? overLimit(told.limit, told.price) : (approvalReason(told?.word) ?? Object.entries(y.refused).find(([name]) => name === told?.word)?.[1]);
  const takeOff = word === CODE_HELD_BY_UNPAID_ORDER && code !== undefined && code === told?.code && (
    <Button
      variant="secondary"
      size="sm"
      aria-label={k.removeFor(code)}
      onClick={() => {
        focusHeading();
        setTold(undefined);
        dropCode(code);
      }}
    >
      {k.remove}
    </Button>
  );
  const away = (to: string, label: string) => (
    <Link to={to} className={buttonClass({ variant: 'secondary', size: 'sm' })}>
      {label}
    </Link>
  );
  /** Where to put right what the press was refused for; without one it is pressed again. */
  function wayOut() {
    switch (told?.kind) {
      case 'addressGone':
      case 'addressRefused':
      case 'addressNeeded':
      case 'locker_phone_needed':
      case 'present_not_allowed':
      case 'present_message_refused':
      case 'present_day_refused':
        return away(`${start}/address`, x.toAddress);
      case 'locker_code_needed':
      case 'unknown_locker':
        return away(`${start}/delivery`, p.choose);
      case 'locker_code_not_allowed':
        return away(`${start}/delivery`, x.toDeliveryStep);
      case 'no_locker_provider':
        return away(`${start}/delivery`, p.otherDelivery);
      case 'companyIgnored':
      case 'extrasIgnored':
      case 'presentIgnored':
        return (
          <div className="flex flex-wrap gap-2">
            {attempt?.orderId === told.orderId && (
              <Button variant="secondary" size="sm" loading={cancelling} onClick={() => void abandon(attempt!)}>
                {y.cancelIt}
              </Button>
            )}
            {away(`/orders/${encodeURIComponent(told.orderId!)}`, y.seeIt)}
          </div>
        );
      case 'locker_fixed':
      case 'present_fixed':
        return away(`/orders/${encodeURIComponent(told.orderId!)}`, p.toOrder);
      default:
        return extraWord ? away(products, x.toCart) : takeOff || undefined;
    }
  }

  return (
    <>
      {/* The payment part says what to do when the place the payment is open at is closed. */}
      {told && !(closed && told.kind === 'payElsewhere') && (
        <div ref={alert} tabIndex={-1} className="focus-ring rounded-skin">
          <Banner
            tone={told.kind === 'choose' ? 'warning' : 'danger'}
            title={words[0]!}
            action={wayOut()}
          >
            {known ?? (word ? reasonOf(k, word) : words[1])}
            {told.kind === 'refused' && ready && priced && delivery !== undefined && told.total !== money(total) && <> {x.totalWas(told.total, money(total))}</>}
          </Banner>
        </div>
      )}
      {!busy && strayAttempt(attempt, userId, { lines: linesOf(cart), method, code, companyId, requestId }) && (
        <Banner tone="info" title={x.stray}>
          {x.strayBody}
        </Banner>
      )}
      <Part title={x.products} change={requestId === undefined ? x.changeCart : a.change} to={products}>
        <ul className="flex flex-col gap-2">
          {cart.counted.map((row) => (
            <li key={lineKey(row.line)} className="flex justify-between gap-4">
              <span className="flex flex-col">
                <span>
                  {lineName(row.line, lang)} × {row.line.quantity}
                </span>
                {[...inSetNotes(price?.inSets?.[lineKey(row.line)], s, money), ...loweredNotes(price?.lowered?.[lineKey(row.line)], s, money)].map((note) => (
                  <span key={note} className="type-small text-success">
                    {note}
                  </span>
                ))}
                {row.line.extras && <CartExtras line={row.line} priced={extrasOf(pricing, row.line)} money={money} />}
              </span>
              <span className="tabular-nums">{lineAmount(row)}</span>
            </li>
          ))}
        </ul>
      </Part>
      <Part title={x.deliveryStep} change={toLocker ? p.changeLocker : x.changeDelivery} to={`${start}/delivery`}>
        {cost !== undefined && (
          <p>
            {way ? `${localized(way.names, lang, way.key)}: ${cost}` : x.noCharge} {chosen && x.days(chosen.estimatedDays)}
          </p>
        )}
        {toLocker && (locker ? <LockerCard locker={locker} /> : <HeldLocker attempt={resumed} userId={userId} />)}
        {ready && cost !== undefined && firstDelivery.current !== undefined && firstDelivery.current !== cost && <p className="text-warning">{x.deliveryWas(firstDelivery.current)}</p>}
        {methods.status === 'loading' && cost === undefined && <Skeleton className="h-12 w-full" label={x.loading} />}
        {methods.status === 'error' && (
          <Banner tone="danger" title={x.methodsFailed} action={<Button variant="secondary" onClick={retrying(methods.reload)}>{x.retry}</Button>}>
            {x.methodsFailedBody}
          </Banner>
        )}
        {stale && (
          <div role="alert">
            <Banner tone="warning" title={x.methodGone} action={<Link to={`${start}/delivery`} className={buttonClass({ variant: 'secondary', size: 'sm' })}>{x.toDeliveryStep}</Link>}>
              {x.methodGoneBody}
            </Banner>
          </div>
        )}
      </Part>
      <Part title={x.addressStep} change={toLocker ? p.changeContact : x.changeAddress} to={toLocker && !locker ? `${start}/delivery` : `${start}/address`}>
        {address ? (
          <>
            <address className="not-italic">
              {(toLocker ? [address.recipient, address.phone] : addressLines(address)).map((row, at) => (
                <div key={at}>{row}</div>
              ))}
            </address>
            <p>
              {x.email}: {email}
            </p>
          </>
        ) : (
          <p>{toLocker ? p.heldContact : x.addressHeld}</p>
        )}
      </Part>
      {companyId === undefined ? (
        <Part title={g.title} change={g.change} to={resumed?.orderId ? `/orders/${encodeURIComponent(resumed.orderId)}` : toLocker && !locker ? `${start}/delivery` : `${start}/address`}>
          {present?.on ? <PresentShown present={presentToSend(present)!} /> : <p>{addressed && !present ? g.onPage : g.not}</p>}
        </Part>
      ) : (
        present?.on && <p className="text-warning">{g.company}</p>
      )}
      {companyId !== undefined && (
        <AskApproval
          key={userId}
          companyId={companyId}
          userId={userId}
          order={over && !shut ? { lines: linesOf(cart), method: method ?? null, total } : undefined}
          ready={ready && pricing.status === 'ready'}
          sending={() => setTold(undefined)}
          again={() => {
            cart.check.again();
            methods.reload();
          }}
        />
      )}
      {!over && !shut && held && (
        <section aria-label={t.title} className="flex flex-col gap-2 border-t border-line pt-4">
          <h2 className="type-title">{t.title}</h2>
          {held.state === 'on' ? <CardSplit number={held.number} pays={held.amount ?? 0} left={held.left} currency={currency} /> : <p>{held.state === 'adding' ? t.adding : t.removing}</p>}
          <Link to={`/orders/${encodeURIComponent(pricing.order!.id)}`} className="focus-ring inline-flex min-h-11 items-center self-start rounded-sm type-small underline">
            {t.changeOnOrder}
          </Link>
        </section>
      )}
      {!over && !shut && mine.cards && me.status === 'ready' && (
        <section aria-label={t.title} className="flex flex-col gap-3 border-t border-line pt-4">
          <h2 className="type-title">{t.title}</h2>
          <GiftCardPicker mine={{ ...mine, cards: mine.cards }} currency={currency} picked={card?.id} onPick={setCardId} guest={me.data.guest} busy={busy} />
        </section>
      )}
      {!over && !shut && !covered && (
        <section aria-label={x.payment} className="flex flex-col gap-3 border-t border-line pt-4">
          <h2 className="type-title">{x.payment}</h2>
          <PaymentChoice providers={providers} choice={choice} busy={busy} cancelling={cancelling} onPick={setPicked} onCancel={(held) => void abandon(held)} />
          {options.length > 0 && <p className="type-small text-muted">{x.paymentBody}</p>}
        </section>
      )}
      {over || shut ? null : status === 'off' ? (
        <Banner tone="warning" title={x.noOrders}>
          {x.noOrdersBody}
        </Banner>
      ) : (
        <div className="flex flex-col items-start gap-3">
          {delivery !== undefined && (price || pricing.status === 'none') && (
            <p className="type-title">
              {companyId === undefined ? x.total : y.toPay}: <span className="tabular-nums">{money(total)}</span>
            </p>
          )}
          {card && <CardSplit number={card.number} pays={total - left} left={left} currency={currency} />}
          {companyId !== undefined && <p className="max-w-prose type-small text-muted">{y.seenBy}</p>}
          <Button size="lg" loading={busy} disabled={!busy && !(ready && priced && delivery !== undefined && (covered || options.length > 0))} onClick={() => void press()}>
            {covered ? t.orderAll : x.order}
          </Button>
          <p role="status" className="type-small text-muted">
            {busy && (covered ? t.ordering : x.ordering)}
          </p>
        </div>
      )}
    </>
  );
}

/** The changes of a subscription that ask something first. Each decides on the subscription as it was when it was opened. */
import { useRef, useState } from 'react';
import type { ReactNode } from 'react';
import { Link } from 'react-router';
import { Button, buttonClass } from '@kovan/ds/components/Button';
import { Radio } from '@kovan/ds/components/Choice';
import { Banner, Skeleton } from '@kovan/ds/components/Feedback';
import type { Tone } from '@kovan/ds/components/Feedback';
import { Input, Select } from '@kovan/ds/components/Field';
import { useI18n, useText } from '../../i18n/core';
import { cardName, expiryOf, paymentMethodsText } from '../../i18n/paymentMethods';
import { serverDay } from '../../lib/points';
import { useAsync } from '../../lib/useAsync';
import type { Async } from '../../lib/useAsync';
import { isLocker, offeredIn } from '../delivery';
import type { DeliveryMethod } from '../delivery';
import { localized } from '../family';
import { loadPaymentMethods, PAYMENT_METHODS_PAGE, usePaymentMethods } from '../paymentMethods';
import { changeSubscription, endSubscription, MAX_DAYS_TO_NEXT, MAX_QUANTITY, offeredRhythms, pauseSubscription, priceOf, resumeSubscription } from '../subscriptions';
import type { Change, Subscription } from '../subscriptions';
import { failureText, subscriptionText } from '../../i18n/subscriptions';
import { addressLines } from './addresses';
import type { SavedAddress } from './addresses';
import { Refused } from './api';
import { useSaveForm } from './Form';
import type { Errors } from './Form';
import { FormDialog } from './FormDialog';

export type DialogKind = 'contents' | 'rhythm' | 'day' | 'address' | 'card' | 'resume' | 'end';

/** What became of a press, for the page to tell. */
export interface Told {
  id: string;
  tone: Tone;
  title: string;
  body?: string;
}

export interface SubscriptionDialogProps {
  sub: Subscription;
  name: string;
  userId: string;
  methods: DeliveryMethod[];
  addresses: Async<SavedAddress[]> & { reload: () => void };
  onClose: () => void;
  onTold: (told: Told) => void;
}

/** After these the subscription is no longer what the dialog is about: the page tells them beside how it stands now. */
const MOVED_ON = ['changed_meanwhile', 'charge_on_its_way', 'still_starting', 'paused', 'ended', 'no_such_subscription'];

export function SubscriptionDialog({ kind, ...props }: SubscriptionDialogProps & { kind: DialogKind }) {
  const Body = { contents: Contents, rhythm: Rhythm, day: Day, address: Address, card: Card, resume: Resume, end: End }[kind];
  return <Body {...props} />;
}

interface FrameProps extends SubscriptionDialogProps {
  title: string;
  submit?: string;
  danger?: boolean;
  ready: boolean;
  check?: () => Errors;
  save: () => Promise<Omit<Told, 'id'>>;
  children: ReactNode;
}

function Frame({ sub, title, submit, danger, ready, check = () => ({}), save, onClose, onTold, children }: FrameProps) {
  const x = useText(subscriptionText);
  const told = useRef<Omit<Told, 'id'>>(undefined);
  const [problem, setProblem] = useState<{ title: string; body: string }>();
  const form = useSaveForm({
    check,
    save: async () => {
      setProblem(undefined);
      told.current = await save();
    },
    saved: () => {
      onClose();
      onTold({ ...told.current!, id: sub.id });
    },
    refused: (status, reason) => {
      const said = failureText(x, status, reason);
      if (MOVED_ON.includes(reason.split(':')[0]!)) {
        onClose();
        onTold({ ...said, tone: 'warning', id: sub.id });
      } else setProblem(said);
    },
  });
  return (
    <FormDialog id="subscription-change" title={title} submit={submit ?? x.save} danger={danger} form={form} busy={form.busy} ready={ready} problem={problem} onClose={onClose}>
      {children}
    </FormDialog>
  );
}

function useSaved({ sub, userId }: SubscriptionDialogProps) {
  const x = useText(subscriptionText);
  return async (change: Change): Promise<Omit<Told, 'id'>> => {
    await changeSubscription(sub, change, userId);
    return { tone: 'success', title: x.done.change };
  };
}

function useDay() {
  const { locale } = useI18n();
  return (day: string) => serverDay(day, locale);
}

function Contents(props: SubscriptionDialogProps) {
  const { sub, userId, methods } = props;
  const x = useText(subscriptionText);
  const { lang, moneyIn } = useI18n();
  const dayOf = useDay();
  const saved = useSaved(props);
  const [quantity, setQuantity] = useState(sub.quantity);
  const [method, setMethod] = useState(sub.delivery);
  const price = useAsync(() => priceOf(sub.id, quantity, method, userId), [quantity, method]);
  const offered = offeredIn(methods, sub.currency).offered.filter((one) => !isLocker(one));
  const options = offered.map((one) => ({ value: one.key, label: localized(one.names, lang, one.key) }));
  if (!options.some(({ value }) => value === sub.delivery)) options.unshift({ value: sub.delivery, label: localized(methods.find(({ key }) => key === sub.delivery)?.names ?? {}, lang, sub.delivery) });
  const change = { ...(quantity !== sub.quantity && { quantity }), ...(method !== sub.delivery && { delivery_method: method }) };
  const from = sub.state !== 'active' ? undefined : sub.open && !sub.open.skipped ? sub.open.day : sub.next;
  const refused = price.status === 'error' && price.error instanceof Refused ? price.error : undefined;
  const why = refused && failureText(x, refused.status, refused.reason);
  return (
    <Frame {...props} title={x.edit} ready={price.status === 'ready' && Object.keys(change).length > 0} save={() => saved(change)}>
      <Select label={x.quantity} value={String(quantity)} options={Array.from({ length: MAX_QUANTITY }, (_, at) => ({ value: String(at + 1), label: String(at + 1) }))} onChange={(event) => setQuantity(Number(event.target.value))} />
      <Select label={x.method} value={method} options={options} onChange={(event) => setMethod(event.target.value)} />
      <div role="status" className="flex flex-col gap-1 rounded-skin border-skin border-line bg-raised p-4">
        {price.status === 'loading' && <p className="text-muted">{x.counting}</p>}
        {price.status === 'ready' && (
          <>
            <p className="font-semibold">
              {x.newTotal}: <span className="tabular-nums">{moneyIn(price.data.total, price.data.currency)}</span>
            </p>
            <p className="type-small text-muted">{x.newTotalParts(moneyIn(price.data.products, price.data.currency), moneyIn(price.data.delivery, price.data.currency))}</p>
          </>
        )}
        {price.status === 'error' && (
          <>
            <p>{why?.title === x.failedTitle ? why.body : x.priceFailed}</p>
            <Button variant="secondary" size="sm" className="self-start" onClick={price.reload}>
              {x.retry}
            </Button>
          </>
        )}
      </div>
      {from !== undefined && <p className="type-small text-muted">{x.holdsFrom(dayOf(from))}</p>}
    </Frame>
  );
}

function Rhythm(props: SubscriptionDialogProps) {
  const { sub } = props;
  const x = useText(subscriptionText);
  const dayOf = useDay();
  const saved = useSaved(props);
  const [months, setMonths] = useState(sub.rhythm);
  const offered = useAsync(() => offeredRhythms(sub.productId), [sub.productId]);
  // Without an answer of the offers all are shown, and the server refuses what is not offered.
  const rhythms = sub.rhythms.filter((one) => one.months === sub.rhythm || offered.status === 'error' || (offered.status === 'ready' && offered.data.includes(one.months)));
  const picked = rhythms.find((one) => one.months === months);
  return (
    <Frame {...props} title={x.rhythm} ready={months !== sub.rhythm && picked !== undefined} save={() => saved({ rhythm_months: months, next_day: picked!.day })}>
      {offered.status === 'loading' ? (
        <Skeleton className="h-32 w-full" label={x.loading} />
      ) : rhythms.length < 2 ? (
        <p>{x.notOffered}</p>
      ) : (
        <Options legend={x.pickRhythm} name="rhythm" value={String(months)} onPick={(value) => setMonths(Number(value))} options={rhythms.map((one) => ({ value: String(one.months), label: x.every(one.months), hint: x.rhythmDay(dayOf(one.day)) }))} />
      )}
      {sub.open && !sub.open.skipped && <p className="type-small text-muted">{x.dayAfterOpen(dayOf(sub.open.day))}</p>}
    </Frame>
  );
}

const DAY_FIELD = 'subscription-day';

function Day(props: SubscriptionDialogProps) {
  const { sub } = props;
  const x = useText(subscriptionText);
  const dayOf = useDay();
  const saved = useSaved(props);
  const [day, setDay] = useState(sub.next ?? '');
  const [wrong, setWrong] = useState(false);
  const first = sub.nearest ?? '';
  const last = new Date(Date.now() + MAX_DAYS_TO_NEXT * 86_400_000).toISOString().slice(0, 10);
  const fits = day >= first && day <= last;
  return (
    <Frame
      {...props}
      title={x.day}
      ready={day !== sub.next}
      check={() => {
        setWrong(!fits);
        return fits ? {} : { [DAY_FIELD]: x.dayMissing };
      }}
      save={() => saved({ next_day: day })}
    >
      <Input id={DAY_FIELD} type="date" label={x.newDay} min={first} max={last} value={day} hint={x.dayHint(dayOf(first))} error={wrong && !fits ? `${x.dayMissing} ${x.dayHint(dayOf(first))}` : undefined} onChange={(event) => setDay(event.target.value)} />
      {sub.open && !sub.open.skipped && <p>{x.dayAfterOpen(dayOf(sub.open.day))}</p>}
    </Frame>
  );
}

function Address(props: SubscriptionDialogProps) {
  const { sub, addresses } = props;
  const x = useText(subscriptionText);
  const saved = useSaved(props);
  const book = addresses.status === 'ready' ? addresses.data : [];
  const [picked, setPicked] = useState(sub.addressId);
  const known = book.some(({ id }) => id === picked);
  return (
    <Frame {...props} title={x.changeAddress} ready={known && picked !== sub.addressId} save={() => saved({ address_id: picked })}>
      {addresses.status === 'loading' && <Skeleton className="h-32 w-full" label={x.loading} />}
      {addresses.status === 'error' && <Unread reload={addresses.reload} />}
      {addresses.status === 'ready' && book.length === 0 && <p>{x.noAddresses}</p>}
      {book.length > 0 && <Options legend={x.pickAddress} name="address" value={picked} onPick={setPicked} options={book.map(({ id, label, address }) => ({ value: id, label: label || address.recipient, hint: addressLines(address).join(', ') }))} />}
      <Link to="/account/addresses" className={buttonClass({ variant: 'ghost', size: 'sm', className: 'self-start' })}>
        {x.addresses}
      </Link>
    </Frame>
  );
}

function Card(props: SubscriptionDialogProps) {
  const { sub } = props;
  const x = useText(subscriptionText);
  const p = useText(paymentMethodsText);
  const saved = useSaved(props);
  const { methods, loading } = usePaymentMethods();
  const cards = (methods ?? []).filter(({ expired }) => !expired);
  const [picked, setPicked] = useState(sub.methodId);
  const known = cards.some(({ id }) => id === picked);
  // The same card counts while it is in the way: the bank may have renewed it.
  const news = picked !== sub.methodId || sub.obstacle === 'method_unusable';
  return (
    <Frame {...props} title={x.changeCard} ready={known && news} save={() => saved({ method_id: picked })}>
      {!methods && (loading ? <Skeleton className="h-32 w-full" label={x.loading} /> : <Unread reload={() => void loadPaymentMethods()} />)}
      {methods && cards.length === 0 && <p>{x.noCards}</p>}
      {cards.length > 0 && <Options legend={x.pickCard} name="card" value={picked} onPick={setPicked} options={cards.map((card) => ({ value: card.id, label: cardName(p, card), hint: p.expires(expiryOf(card)) }))} />}
      {sub.obstacle === 'charge_declined' && sub.open?.told && <p className="type-small">{x.cardAtOnce}</p>}
      <Link to={PAYMENT_METHODS_PAGE} className={buttonClass({ variant: 'ghost', size: 'sm', className: 'self-start' })}>
        {x.cards}
      </Link>
    </Frame>
  );
}

function Resume(props: SubscriptionDialogProps) {
  const { sub, userId } = props;
  const x = useText(subscriptionText);
  const dayOf = useDay();
  const [soon, setSoon] = useState(false);
  /** Of an ended one the usual day is not told before it goes on. */
  const sooner = sub.nearest !== undefined && (sub.next === undefined || sub.nearest < sub.next) ? sub.nearest : undefined;
  return (
    <Frame
      {...props}
      title={x.resumeTitle}
      submit={sub.state === 'ended' ? x.takeUpAgain : x.resume}
      ready
      save={async () => {
        const { kept, moved } = await resumeSubscription(sub.id, soon ? sooner : undefined, userId);
        if (moved === undefined) return { tone: 'warning', title: x.resumedUnsure, body: x.resumedUnsureBody };
        return moved || !kept.next ? { tone: 'success', title: x.done.resume } : { tone: 'warning', title: x.resumedOnly, body: x.resumedOnlyBody(dayOf(kept.next)) };
      }}
    >
      <p>{x.resumeBody}</p>
      {sooner ? (
        <Options
          legend={x.resumeDay}
          name="resume"
          value={soon ? 'soon' : 'usual'}
          onPick={(value) => setSoon(value === 'soon')}
          options={[
            { value: 'usual', label: x.resumeUsual(sub.next && dayOf(sub.next)) },
            { value: 'soon', label: x.resumeSoon(dayOf(sooner)) },
          ]}
        />
      ) : (
        sub.next && <p>{x.wouldGoOn(dayOf(sub.next))}</p>
      )}
    </Frame>
  );
}

function End(props: SubscriptionDialogProps) {
  const { sub, name, userId } = props;
  const x = useText(subscriptionText);
  const [pausing, setPausing] = useState(false);
  return (
    <Frame
      {...props}
      title={x.endTitle}
      submit={pausing ? x.pause : x.end}
      danger={!pausing}
      ready
      save={async () => {
        await (pausing ? pauseSubscription : endSubscription)(sub.id, userId);
        return { tone: 'success', title: pausing ? x.done.pause : x.done.end };
      }}
    >
      <p>{x.endBody(name)}</p>
      {sub.state === 'active' && (
        <Options
          legend={x.endPauseHint}
          name="end"
          value={pausing ? 'pause' : 'end'}
          onPick={(value) => setPausing(value === 'pause')}
          options={[
            { value: 'end', label: x.end },
            { value: 'pause', label: x.pauseInstead },
          ]}
        />
      )}
    </Frame>
  );
}

function Options({ legend, name, value, options, onPick }: { legend: string; name: string; value?: string; options: { value: string; label: string; hint?: string }[]; onPick: (value: string) => void }) {
  return (
    <fieldset className="flex min-w-0 flex-col gap-3">
      <legend className="pb-2 type-small font-semibold">{legend}</legend>
      {options.map((option) => (
        <Radio key={option.value} name={name} value={option.value} label={option.label} hint={option.hint} checked={option.value === value} onChange={() => onPick(option.value)} />
      ))}
    </fieldset>
  );
}

function Unread({ reload }: { reload: () => void }) {
  const x = useText(subscriptionText);
  return (
    <Banner tone="danger" title={x.readFailed} action={<Button variant="secondary" onClick={reload}>{x.retry}</Button>} />
  );
}

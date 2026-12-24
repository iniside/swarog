import { useEffect, useMemo, useState } from 'react';
import type { FormEvent } from 'react';
import { Link, useNavigate } from 'react-router';
import { Button } from '@kovan/ds/components/Button';
import { AddressForm } from '@kovan/ds/components/Checkout';
import type { AddressField, AddressValue } from '@kovan/ds/components/Checkout';
import { Radio } from '@kovan/ds/components/Choice';
import { Badge, Banner, Skeleton } from '@kovan/ds/components/Feedback';
import { Input } from '@kovan/ds/components/Field';
import { Icon } from '@kovan/ds/icons';
import { accountApi } from '../../api/account';
import { lockers } from '../../api/mock/seed/orders';
import type { SavedAddress } from '../../api/contract/account';
import type { CheckoutSession } from '../../api/contract/checkout';
import type { Address } from '../../api/contract/orders';
import { StepFrame } from '../../features/checkout/StepFrame';
import { checkoutTextA } from '../../features/checkout/textA';
import { addressErrorText, addressLabels, fromAddress, toAddress, validateAddress } from '../../features/checkout/validation';
import type { AddressErrors } from '../../features/checkout/validation';
import { useT, useText } from '../../i18n';
import { checkoutText } from '../../i18n/checkout';
import { useAsync } from '../../lib/useAsync';
import { useCart } from '../../state/cart';
import { setAddress } from '../../state/checkout';
import { clock } from '../../state/clock';
import { useSession } from '../../state/session';

const FIELD_ORDER: AddressField[] = ['name', 'company', 'vat_id', 'line1', 'line2', 'postcode', 'city', 'phone'];
const NEW = 'new';
const NONE_SAVED: SavedAddress[] = [];
const textLink = 'focus-ring inline-flex min-h-11 items-center gap-2 rounded-sm underline decoration-line underline-offset-4 transition motion-strike hover:decoration-accent';
const panel = 'flex flex-col gap-4 rounded-skin border-skin border-line bg-surface p-4 md:p-6';

export function CheckoutAddress() {
  const x = useText(checkoutText);
  return (
    <StepFrame step="address" title={x.address.heading} lead={x.address.shipsIn}>
      {(session) => <AddressStep session={session} />}
    </StepFrame>
  );
}

function isoDay(ms: number) {
  const d = new Date(ms);
  return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')}`;
}

function oneLine(address: Address) {
  return [address.line1, address.line2, `${address.postcode} ${address.city}`].filter(Boolean).join(', ');
}

function shown(problems: AddressErrors, touched: Set<AddressField>, all: boolean): AddressErrors {
  if (all) return problems;
  const out: AddressErrors = {};
  for (const field of touched) if (problems[field]) out[field] = problems[field];
  return out;
}

function AddressStep({ session }: { session: CheckoutSession }) {
  const x = useText(checkoutText);
  const a = useText(checkoutTextA);
  const { b2b } = useT();
  const navigate = useNavigate();
  const customer = useSession((s) => s.customer);
  const cartDate = useCart((s) => s.giftDate);
  const cartMessage = useCart((s) => s.giftMessage);
  const customerId = customer?.id;
  const saved = useAsync(() => (customerId ? accountApi.addresses(customerId) : Promise.resolve(NONE_SAVED)), [customerId]);
  const savedList = saved.status === 'ready' ? saved.data : NONE_SAVED;

  const [choice, setChoice] = useState<string | undefined>(session.address || !customerId ? NEW : undefined);
  const [value, setValue] = useState<AddressValue>(() => fromAddress(session.address));
  const [touched, setTouched] = useState<Set<AddressField>>(() => new Set());
  const [recipient, setRecipient] = useState<AddressValue>(() => fromAddress(session.recipient));
  const [giftTouched, setGiftTouched] = useState<Set<AddressField>>(() => new Set());
  const [deliverOn, setDeliverOn] = useState(session.deliver_on ?? cartDate ?? '');
  const [dateTouched, setDateTouched] = useState(false);
  const [submitted, setSubmitted] = useState(false);

  useEffect(() => {
    if (saved.status === 'loading') return;
    const list = saved.status === 'ready' ? saved.data : NONE_SAVED;
    if (b2b) {
      const company = list.find((s) => s.address.company);
      if (company) setValue((v) => (v.company ? v : { ...v, company: company.address.company ?? '', vat_id: company.address.vat_id ?? '' }));
    }
    if (choice !== undefined) return;
    const preferred = list.find((s) => s.is_default) ?? list[0];
    setChoice(preferred ? preferred.id : NEW);
  }, [saved, choice, b2b]);

  const minDate = isoDay(clock.now() + 24 * 60 * 60 * 1000);
  const message = session.gift_message ?? cartMessage;
  const words = x.address.errors;
  const labels = addressLabels(x.address.fields);
  // To a locker the order takes the locker's lines: only the person and the company are asked for.
  const toLocker = session.delivery?.kind === 'locker';
  const locker = lockers.find((l) => l.id === session.delivery?.locker_id);
  const selected = toLocker ? undefined : savedList.find((s) => s.id === choice);
  const shipValue = selected
    ? { ...fromAddress(selected.address), company: selected.address.company ?? value.company, vat_id: selected.address.vat_id ?? value.vat_id }
    : toLocker
      ? { ...value, line1: locker?.street ?? '', line2: locker?.id ?? '', postcode: '31-000', city: 'Kraków' }
      : value;

  const shipProblems = useMemo(() => validateAddress(shipValue, b2b), [shipValue, b2b]);
  const giftProblems = useMemo(() => (session.gift ? validateAddress(recipient, false) : {}), [session.gift, recipient]);
  const dateProblem = !session.gift ? undefined : deliverOn === '' ? a.deliverOnEmpty : deliverOn < minDate ? a.deliverOnEarly : undefined;

  const shipErrors = addressErrorText(shown(shipProblems, touched, submitted), words);
  const giftErrors = addressErrorText(shown(giftProblems, giftTouched, submitted), words);
  const dateError = submitted || dateTouched ? dateProblem : undefined;

  const invalid: { id: string; label: string; text: string }[] = [];
  const allShip = addressErrorText(shipProblems, words);
  const allGift = addressErrorText(giftProblems, words);
  for (const field of FIELD_ORDER) {
    const text = allShip[field];
    if (text) invalid.push({ id: `ship-${field}`, label: labels[field], text });
  }
  for (const field of FIELD_ORDER) {
    const text = allGift[field];
    if (text) invalid.push({ id: `gift-${field}`, label: labels[field], text });
  }
  if (dateProblem) invalid.push({ id: 'gift-date', label: x.address.deliverOn, text: dateProblem });

  const pickSaved = (id: string) => {
    setChoice(id);
    setSubmitted(false);
  };

  const useNew = () => {
    if (selected) setValue(shipValue);
    setChoice(NEW);
    setSubmitted(false);
  };

  const onSubmit = (event: FormEvent) => {
    event.preventDefault();
    setSubmitted(true);
    if (invalid.length > 0) {
      if (selected && Object.keys(shipProblems).length > 0) {
        setValue(shipValue);
        setChoice(NEW);
      }
      const first = invalid[0].id;
      requestAnimationFrame(() => document.getElementById(first)?.focus());
      return;
    }
    const ship = b2b ? shipValue : { ...shipValue, company: '', vat_id: '' };
    setAddress(toAddress(ship), session.gift ? { recipient: toAddress(recipient), deliver_on: deliverOn, gift_message: message } : {});
    navigate('/checkout/payment');
  };

  return (
    <form noValidate onSubmit={onSubmit} className="flex flex-col gap-6">
      {submitted && invalid.length > 0 ? (
        <Banner tone="danger" title={x.address.errorSummary(invalid.length)}>
          <ul className="mt-2 flex flex-col">
            {invalid.map((item) => (
              <li key={item.id}>
                <button type="button" className={`${textLink} type-small text-left`} onClick={() => document.getElementById(item.id)?.focus()} aria-label={`${a.fixField}: ${item.label}`}>
                  {item.label}: {item.text}
                </button>
              </li>
            ))}
          </ul>
        </Banner>
      ) : null}

      {session.gift ? (
        <Banner tone="accent" title={x.address.giftTitle}>
          {x.address.giftBody}
        </Banner>
      ) : null}

      {customerId && !toLocker ? (
        <SavedList state={saved.status} list={savedList} choice={choice} onPick={pickSaved} onNew={useNew} />
      ) : null}

      {toLocker ? (
        <div className={panel}>
          <p className="type-small text-muted">{session.email}</p>
          {(b2b ? (['name', 'phone', 'company', 'vat_id'] as const) : (['name', 'phone'] as const)).map((field) => (
            <Input
              key={field}
              id={`ship-${field}`}
              label={labels[field]}
              value={value[field]}
              error={shipErrors[field]}
              onChange={(e) => setValue((v) => ({ ...v, [field]: e.target.value }))}
              onBlur={() => setTouched((t) => new Set(t).add(field))}
            />
          ))}
        </div>
      ) : choice === NEW ? (
        <div className={panel}>
          <AddressForm
            idPrefix="ship"
            value={value}
            errors={shipErrors}
            onChange={(field, next) => setValue((v) => ({ ...v, [field]: next }))}
            onBlur={(field) => setTouched((t) => new Set(t).add(field))}
            labels={labels}
            business={b2b}
            legend={session.gift ? x.address.yours : b2b ? `${x.address.legend} · ${x.address.invoice}` : x.address.legend}
          />
        </div>
      ) : null}

      {session.gift ? (
        <div className={panel}>
          <AddressForm
            idPrefix="gift"
            value={recipient}
            errors={giftErrors}
            onChange={(field, next) => setRecipient((v) => ({ ...v, [field]: next }))}
            onBlur={(field) => setGiftTouched((t) => new Set(t).add(field))}
            labels={labels}
            legend={x.address.recipient}
          />
          <Input
            id="gift-date"
            type="date"
            label={x.address.deliverOn}
            hint={x.address.deliverOnHint}
            error={dateError}
            min={minDate}
            value={deliverOn}
            aria-required
            onChange={(e) => setDeliverOn(e.target.value)}
            onBlur={() => setDateTouched(true)}
          />
          <div className="flex flex-col gap-1">
            <p className="type-small font-semibold">{x.address.message}</p>
            <p className="type-body rounded-sm bg-raised p-3 text-muted">{message ? `“${message}”` : a.messageEmpty}</p>
            <Link to="/cart" className={`${textLink} type-small self-start`}>
              {a.messageEdit}
            </Link>
          </div>
          <p className="type-small flex items-start gap-2 text-muted">
            <Icon name="sparkles" size="sm" className="mt-1 text-accent" />
            <span>{a.slipNote}</span>
          </p>
        </div>
      ) : null}

      <div className="flex flex-col-reverse gap-3 sm:flex-row sm:items-center sm:justify-between">
        <Link to="/checkout/delivery" className={`${textLink} type-small text-muted`}>
          <Icon name="undo" size="sm" />
          {x.back}
        </Link>
        <Button type="submit" size="lg" iconEnd={<Icon name="truck" size="sm" />}>
          {x.address.next}
        </Button>
      </div>
    </form>
  );
}

function SavedList({ state, list, choice, onPick, onNew }: { state: 'loading' | 'error' | 'ready'; list: SavedAddress[]; choice?: string; onPick: (id: string) => void; onNew: () => void }) {
  const x = useText(checkoutText);
  const a = useText(checkoutTextA);
  if (state === 'loading') {
    return (
      <div className="flex flex-col gap-3" aria-busy="true">
        <Skeleton className="h-6 w-40" label={a.savedLoading} />
        <Skeleton className="h-16 w-full" />
        <Skeleton className="h-16 w-full" />
      </div>
    );
  }
  if (state === 'error') {
    return (
      <Banner tone="warning" title={x.address.loadError} />
    );
  }
  if (list.length === 0) return null;
  return (
    <fieldset className="flex flex-col gap-2">
      <legend className="type-title mb-2">{x.address.saved}</legend>
      {list.map((item) => (
        <Radio
          key={item.id}
          name="ship-saved"
          value={item.id}
          checked={choice === item.id}
          onChange={() => onPick(item.id)}
          className="rounded-skin border-skin border-line bg-surface p-4 transition motion-strike hover:border-muted has-checked:border-accent"
          label={
            <span className="flex flex-wrap items-center gap-2">
              <span className="font-semibold">{item.label}</span>
              {item.is_default ? <Badge tone="neutral">{x.address.isDefault}</Badge> : null}
            </span>
          }
          hint={`${item.address.name} · ${oneLine(item.address)}`}
        />
      ))}
      <Radio
        name="ship-saved"
        value={NEW}
        checked={choice === NEW}
        onChange={onNew}
        className="rounded-skin border-skin border-line bg-surface p-4 transition motion-strike hover:border-muted has-checked:border-accent"
        label={<span className="font-semibold">{x.address.useNew}</span>}
      />
    </fieldset>
  );
}

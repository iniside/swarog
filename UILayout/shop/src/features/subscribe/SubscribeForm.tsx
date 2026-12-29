/** The form of the start page, of the live shop and of the mockup: what it shows is read and decided by the page around it. */
import type { FormEvent, ReactNode } from 'react';
import { Button } from '@kovan/ds/components/Button';
import { Checkbox, Radio } from '@kovan/ds/components/Choice';
import { OrderSummary } from '@kovan/ds/components/Commerce';
import { Select } from '@kovan/ds/components/Field';
import { useText } from '../../i18n/core';
import { paymentMethodsText } from '../../i18n/paymentMethods';
import { subscribingText } from '../../i18n/subscribing';
import { subscriptionText } from '../../i18n/subscriptions';
import { QUANTITIES } from './BuyChoice';

export const FIELDS = { delivery: 'subscribe-delivery', address: 'subscribe-address', card: 'subscribe-card', agree: 'subscribe-agree' };

export interface PickOne {
  value?: string;
  options: { value: string; label: string; hint?: string }[];
  onPick: (value: string) => void;
  /** What stands below the options, or for them while there are none. */
  below?: ReactNode;
}

export interface ShownPrice {
  discount: number;
  /** As written for the customer. */
  unit: string;
  list: string;
  products: string;
  delivery: string;
  total: string;
}

export interface SubscribeFormProps {
  quantity: number;
  onQuantity: (quantity: number) => void;
  rhythm: number;
  rhythms: number[];
  onRhythm: (months: number) => void;
  delivery: PickOne;
  address: PickOne;
  card: PickOne;
  /** What stands for the price while there is none. */
  price?: ShownPrice;
  noPrice?: ReactNode;
  consent?: string;
  noConsent?: ReactNode;
  agreed: boolean;
  onAgree: (agreed: boolean) => void;
  /** The total the press is for; without it there is nothing to press. */
  total?: string;
  errors: Partial<Record<string, string>>;
  busy: boolean;
  /** It was sent and nobody answered: it can only be sent again as it was. */
  frozen?: boolean;
  onSubmit: (event: FormEvent) => void;
}

export function SubscribeForm(props: SubscribeFormProps) {
  const { quantity, rhythm, rhythms, price, consent, agreed, total, errors, busy, frozen = false } = props;
  const x = useText(subscribingText);
  const s = useText(subscriptionText);
  const p = useText(paymentMethodsText);
  const group = (id: string, legend: string, { value, options, onPick, below }: PickOne) => (
    <fieldset id={id} tabIndex={-1} disabled={frozen || busy} className="focus-ring flex min-w-0 flex-col gap-3 rounded-sm">
      <legend className="mb-2 type-title">{legend}</legend>
      {options.map((option) => (
        <Radio key={option.value} name={id} value={option.value} label={option.label} hint={option.hint} checked={option.value === value} onChange={() => onPick(option.value)} />
      ))}
      {errors[id] && value === undefined && <Wrong>{errors[id]}</Wrong>}
      {below}
    </fieldset>
  );
  return (
    <form noValidate onSubmit={props.onSubmit} className="grid gap-8 lg:grid-cols-3">
      <div className="flex min-w-0 flex-col gap-8 lg:col-span-2">
        <div className="grid gap-4 sm:grid-cols-2">
          <Select label={x.rhythm} disabled={frozen || busy} value={String(rhythm)} options={rhythms.map((months) => ({ value: String(months), label: s.every(months) }))} onChange={(event) => props.onRhythm(Number(event.target.value))} />
          <Select label={x.quantity} disabled={frozen || busy} value={String(quantity)} options={QUANTITIES} onChange={(event) => props.onQuantity(Number(event.target.value))} />
        </div>
        {group(FIELDS.delivery, x.delivery, props.delivery)}
        {group(FIELDS.address, x.address, props.address)}
        {group(FIELDS.card, x.card, props.card)}
        {!frozen && (
          <div className="flex flex-col gap-3">
            {consent === undefined ? (
              props.noConsent
            ) : (
              <>
                <section aria-label={p.consentLabel} className="rounded-skin border-skin border-line bg-raised p-4">
                  <p className="whitespace-pre-line">{consent}</p>
                </section>
                <Checkbox id={FIELDS.agree} label={p.agree} checked={agreed} disabled={busy} aria-invalid={!agreed && errors[FIELDS.agree] !== undefined} onChange={(event) => props.onAgree(event.target.checked)} />
                {!agreed && errors[FIELDS.agree] && <Wrong>{errors[FIELDS.agree]}</Wrong>}
              </>
            )}
          </div>
        )}
      </div>
      <div className="flex flex-col gap-4">
        <div role="status">
          {price ? (
            <OrderSummary
              title={x.price}
              rows={[
                { label: price.discount > 0 ? x.pieceOff(price.discount) : x.piece, value: price.discount > 0 ? x.instead(price.unit, price.list) : price.unit },
                { label: x.products(quantity), value: price.products },
                { label: x.deliveryRow, value: price.delivery },
              ]}
              totalLabel={x.total}
              total={price.total}
              totalNote={s.totalMayChange}
            />
          ) : (
            props.noPrice
          )}
        </div>
        <p className="type-small text-muted">{x.firstNow}</p>
        <Button type="submit" size="lg" loading={busy} disabled={total === undefined}>
          {total === undefined ? x.start : x.startTotal(total)}
        </Button>
      </div>
    </form>
  );
}

function Wrong({ children }: { children: ReactNode }) {
  return (
    <p role="alert" className="type-caption text-danger">
      {children}
    </p>
  );
}

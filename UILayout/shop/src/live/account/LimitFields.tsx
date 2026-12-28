/** The limit of a buyer as a manager types it. */
import { useState } from 'react';
import { Button } from '@kovan/ds/components/Button';
import { Checkbox } from '@kovan/ds/components/Choice';
import { Banner, Skeleton } from '@kovan/ds/components/Feedback';
import { Input, Select } from '@kovan/ds/components/Field';
import { useI18n, useText } from '../../i18n/core';
import { amountText, exponent, parseAmount } from '../../lib/money';
import { useAsync } from '../../lib/useAsync';
import { listDeliveryMethods } from '../delivery';
import { MAX_LIMIT } from '../people';
import { peopleText } from '../peopleText';
import type { OrderLimit } from '../quote';

/** `asked`: the form is about a limit now. `free`: it starts without one. */
export function useLimitField({ held, asked, free }: { held?: OrderLimit; asked: boolean; free: boolean }) {
  const x = useText(peopleText);
  const { moneyIn, locale } = useI18n();
  const [unlimited, setUnlimited] = useState(free);
  const [typed, setTyped] = useState(() => (held ? amountText(held.amount, held.currency, locale) : ''));
  const [picked, setPicked] = useState<string>();
  // An order is in the currency of its delivery, so those are the currencies a limit can be about.
  const sold = useAsync(async () => (asked ? (await listDeliveryMethods()).map((method) => method.currency) : []), [asked]);
  const currencies = [...new Set([...(held ? [held.currency] : []), ...(sold.status === 'ready' ? sold.data : [])])];
  const currency = picked ?? currencies[0];
  const minor = currency === undefined ? undefined : parseAmount(typed, currency, locale);
  const example = currency === undefined ? '' : amountText(Math.floor(2000.5 * 10 ** exponent(currency)), currency, locale);
  const limit: OrderLimit | undefined = asked && !unlimited && currency !== undefined && minor !== undefined ? { amount: minor, currency } : undefined;
  return {
    /** Undefined is none. */
    limit,
    ready: !asked || unlimited || currency !== undefined,
    check: () => (!asked || unlimited ? undefined : !limit || limit.amount === 0 ? x.amountInvalid(example) : limit.amount > MAX_LIMIT ? x.amountTooBig(moneyIn(MAX_LIMIT, limit.currency)) : undefined),
    unlimited,
    setUnlimited,
    typed,
    setTyped,
    currencies,
    currency,
    setPicked,
    hint: currency === undefined ? '' : minor ? x.amountMeans(moneyIn(minor, currency)) : x.amountExample(example),
    loading: sold.status === 'loading',
    reload: sold.reload,
  };
}

/** `id` is the amount's. */
export function LimitFields({ id, field, error }: { id: string; field: ReturnType<typeof useLimitField>; error?: string }) {
  const x = useText(peopleText);
  const { unlimited, currency, currencies } = field;
  return (
    <>
      <Checkbox label={x.withoutLimit} checked={unlimited} onChange={(event) => field.setUnlimited(event.target.checked)} />
      {!unlimited && currency !== undefined && (
        <>
          <Input
            id={id}
            label={x.amount(currency)}
            hint={field.hint}
            inputMode="decimal"
            autoComplete="off"
            value={field.typed}
            // A complaint goes as soon as the amount is right.
            error={error && field.check()}
            onChange={(event) => field.setTyped(event.target.value)}
          />
          {currencies.length > 1 && <Select label={x.currency} hint={x.currencyHint} value={currency} onChange={(event) => field.setPicked(event.target.value)} options={currencies.map((one) => ({ value: one, label: one }))} />}
        </>
      )}
      {!unlimited && currency === undefined && field.loading && <Skeleton className="h-16 w-full" label={x.loading} />}
      {!unlimited && currency === undefined && !field.loading && (
        <Banner tone="warning" title={x.noCurrency} action={<Button variant="secondary" size="sm" onClick={field.reload}>{x.retry}</Button>}>
          {x.noCurrencyBody}
        </Banner>
      )}
    </>
  );
}

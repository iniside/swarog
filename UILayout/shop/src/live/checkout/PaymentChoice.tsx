/** Which provider takes the payment and with which method: the review page and the order's page offer the same. */
import { Button } from '@kovan/ds/components/Button';
import { Radio } from '@kovan/ds/components/Choice';
import { PaymentMethodPicker } from '@kovan/ds/components/Commerce';
import { Banner, Skeleton } from '@kovan/ds/components/Feedback';
import { Icon } from '@kovan/ds/icons';
import { useText } from '../../i18n/core';
import type { Async } from '../../lib/useAsync';
import type { PaymentOption, PayMethod, PayTerms } from '../orders';
import type { Attempt } from './attempt';
import { retrying } from './Frame';
import { checkoutText } from './text';

export const providerName = (provider: string, fake: string) => (provider === 'fake' ? fake : provider.charAt(0).toUpperCase() + provider.slice(1));

/** One thing to choose: a method at a provider, or a provider that offers no choice. */
export interface Way {
  provider: string;
  method?: PayMethod;
}

const keyOf = (provider: string | undefined, method: string | undefined) => `${provider} ${method ?? ''}`;

const takes = ({ currency, minTotal, maxTotal }: PayTerms, total: number, of: string) =>
  (currency === undefined || currency === of) && (minTotal === undefined || total >= minTotal) && (maxTotal === undefined || total <= maxTotal);

/** A provider none of whose methods takes this order is offered as one without a choice. */
const waysFor = (offered: PaymentOption[], total: number, currency: string): Way[] =>
  offered.flatMap(({ provider, methods }) => {
    const fitting = methods.filter((method) => takes(method, total, currency));
    return fitting.length > 0 ? fitting.map(({ method }) => ({ provider, method })) : [{ provider }];
  });

/** `attempt` is the order's record in this browser; `picked` the key of what the customer chose here. */
export function choosePayment(attempt: Attempt | undefined, offered: PaymentOption[], picked: string | undefined, total: number, currency: string) {
  const all = waysFor(offered, total, currency);
  const held = attempt?.opened && all.some((way) => way.provider === attempt.provider) ? attempt.provider : undefined;
  /** Opened where no payments are taken now, while another provider takes them. */
  const closed = attempt?.opened && attempt.provider && all.length > 0 && !held ? attempt : undefined;
  const options = held ? all.filter((way) => way.provider === held) : closed ? [] : all;
  const find = (key: string) => options.find((way) => keyOf(way.provider, way.method) === key);
  // A remembered method that is offered no more is dropped; where its provider has no choice now, the provider stays.
  const chosen =
    options.length === 1
      ? options[0]
      : picked !== undefined
        ? find(picked)
        : (find(keyOf(attempt?.provider, attempt?.askedMethod ?? attempt?.payMethod)) ?? find(keyOf(attempt?.provider, undefined)));
  return { held, closed, options, chosen };
}

interface Props {
  providers: Async<PaymentOption[]> & { reload: () => void };
  choice: ReturnType<typeof choosePayment>;
  busy: boolean;
  cancelling: boolean;
  onPick: (key: string) => void;
  onCancel: (attempt: Attempt) => void;
}

export function PaymentChoice({ providers, choice: { held, closed, options, chosen }, busy, cancelling, onPick, onCancel }: Props) {
  const x = useText(checkoutText);
  const byMethod = options.some((way) => way.method);
  const several = new Set(options.map((way) => way.provider)).size > 1;
  const shown = options.map(({ provider, method }) => {
    const name = providerName(provider, x.payFake);
    return {
      value: keyOf(provider, method),
      label: !method ? name : several ? `${x.methodNames[method]} (${name})` : x.methodNames[method],
      hint: method ? x.methodHints[method] : '',
      icon: <Icon name={method === 'blik' ? 'phone' : 'card'} size="md" />,
    };
  });
  const selected = chosen ? keyOf(chosen.provider, chosen.method) : '';
  return (
    <>
      {providers.status === 'loading' && <Skeleton className="h-12 w-full" label={x.loading} />}
      {providers.status === 'error' && (
        <Banner tone="danger" title={x.providersFailed} action={<Button variant="secondary" onClick={retrying(providers.reload)}>{x.retry}</Button>}>
          {x.providersFailedBody}
        </Banner>
      )}
      {providers.status === 'ready' && providers.data.length === 0 && (
        <Banner tone="warning" title={x.noPayment}>
          {x.noPaymentBody}
        </Banner>
      )}
      {closed && (
        <Banner
          tone="warning"
          title={x.payGone(providerName(closed.provider!, x.payFake))}
          action={
            <Button variant="secondary" loading={cancelling} onClick={() => onCancel(closed)}>
              {x.cancelOrder}
            </Button>
          }
        >
          {x.payGoneBody}
        </Banner>
      )}
      {byMethod && !several && options[0]!.provider === 'fake' && <p className="type-small text-muted">{x.payFake}</p>}
      {options.length === 1 && (
        <p className="flex flex-col">
          <span className="font-semibold">{shown[0]!.label}</span>
          {shown[0]!.hint && <span className="type-small text-muted">{shown[0]!.hint}</span>}
        </p>
      )}
      {held && (
        <p className="type-small text-muted">
          {x.payOpen}
          {options.length > 1 && ` ${x.payOpenChange}`}
        </p>
      )}
      {options.length > 1 &&
        (byMethod ? (
          <fieldset disabled={busy} className="min-w-0">
            <PaymentMethodPicker label={x.payWith} options={shown} value={selected} onChange={onPick} />
          </fieldset>
        ) : (
          <fieldset className="flex flex-col gap-3">
            <legend className="mb-2">{x.payWith}</legend>
            {shown.map(({ value, label }) => (
              <Radio key={value} name="checkout-provider" checked={selected === value} disabled={busy} onChange={() => onPick(value)} label={label} />
            ))}
          </fieldset>
        ))}
    </>
  );
}

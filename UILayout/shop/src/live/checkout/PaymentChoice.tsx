/** Which provider takes the payment: the review page and the order's page offer the same. */
import { Button } from '@kovan/ds/components/Button';
import { Radio } from '@kovan/ds/components/Choice';
import { Banner, Skeleton } from '@kovan/ds/components/Feedback';
import { useText } from '../../i18n/core';
import type { Async } from '../../lib/useAsync';
import type { Attempt } from './attempt';
import { retrying } from './Frame';
import { checkoutText } from './text';

export const providerName = (provider: string, fake: string) => (provider === 'fake' ? fake : provider.charAt(0).toUpperCase() + provider.slice(1));

/** `attempt` is the order's record in this browser; `picked` what the customer chose here. */
export function chooseProvider(attempt: Attempt | undefined, offered: string[], picked: string | undefined) {
  const held = attempt?.opened && attempt.provider && offered.includes(attempt.provider) ? attempt.provider : undefined;
  /** Opened where no payments are taken now, while another provider takes them. */
  const closed = attempt?.opened && attempt.provider && offered.length > 0 && !held ? attempt : undefined;
  const options = held ? [held] : closed ? [] : offered;
  const wanted = options.length === 1 ? options[0] : (picked ?? attempt?.provider);
  return { held, closed, options, provider: options.find((name) => name === wanted) };
}

interface Props {
  providers: Async<string[]> & { reload: () => void };
  choice: ReturnType<typeof chooseProvider>;
  busy: boolean;
  cancelling: boolean;
  onPick: (provider: string) => void;
  onCancel: (attempt: Attempt) => void;
}

export function PaymentChoice({ providers, choice: { held, closed, options, provider }, busy, cancelling, onPick, onCancel }: Props) {
  const x = useText(checkoutText);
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
      {options.length === 1 && <p className="font-semibold">{providerName(options[0]!, x.payFake)}</p>}
      {held && <p className="type-small text-muted">{x.payOpen}</p>}
      {options.length > 1 && (
        <fieldset className="flex flex-col gap-3">
          <legend className="mb-2">{x.payWith}</legend>
          {options.map((name) => (
            <Radio key={name} name="checkout-provider" checked={provider === name} disabled={busy} onChange={() => onPick(name)} label={providerName(name, x.payFake)} />
          ))}
        </fieldset>
      )}
    </>
  );
}

/** The promo code of the live cart: the field of the cart page, and what the cart and the checkout say when it does not count or no price can be told. */
import { useEffect, useRef, useState } from 'react';
import type { ReactNode } from 'react';
import { Link, useNavigate } from 'react-router';
import { Button, buttonClass } from '@kovan/ds/components/Button';
import { Banner } from '@kovan/ds/components/Feedback';
import { Input } from '@kovan/ds/components/Field';
import { AppliedCode } from '../features/browse/AppliedCode';
import { useI18n, useText } from '../i18n/core';
import { codeOf, dropCode, setCode } from './cart';
import { abandonOrder } from './checkout/placeOrder';
import { codeText, reasonOf } from './codeText';
import { CODE_HELD_BY_UNPAID_ORDER } from './quote';
import { setText } from './setText';
import type { Holder, Pricing } from './useCartPricing';

function useReason({ refusal }: Pricing, currency: string | undefined) {
  const x = useText(codeText);
  const { moneyIn } = useI18n();
  return refusal && reasonOf(x, refusal.reason, refusal.least === undefined ? undefined : moneyIn(refusal.least, currency!));
}

export function CodePanel({ pricing, currency }: { pricing: Pricing; currency?: string }) {
  const x = useText(codeText);
  const { code, offered, status, price, refusal } = pricing;
  const reason = useReason(pricing, currency);
  /** What is in the field once it differs from the cart's code. */
  const [typed, setTyped] = useState<string>();
  const box = useRef<HTMLDivElement>(null);
  const applying = useRef(false);
  useEffect(() => {
    if (status === 'asking' || !applying.current) return;
    applying.current = false;
    // The field and its button are gone.
    if (price?.code) box.current?.focus();
  }, [status, price]);
  // The first quote can fail before the server is known to have one; it still needs its way to try again.
  if (!offered) return <CodeNotice pricing={pricing} currency={currency} refocus={() => {}} />;

  const held = refusal?.reason === CODE_HELD_BY_UNPAID_ORDER;
  /** The notice below has its own way to take the code off. */
  const noticed = status === 'failed' || held;
  const remove = (gone: string) => {
    box.current?.focus();
    setTyped(undefined);
    dropCode(gone);
  };
  return (
    <div ref={box} tabIndex={-1} aria-live="polite" className="focus-ring flex flex-col gap-3 rounded-skin">
      {code !== undefined && price?.code ? (
        <AppliedCode label={price.sets ? x.applied(code) : x.on(code, price.percent!)} remove={x.remove} removeLabel={x.removeFor(code)} onRemove={() => remove(code)} />
      ) : (
        <form
          noValidate
          className="flex flex-col gap-2"
          onSubmit={(event) => {
            event.preventDefault();
            const wanted = codeOf(typed ?? code ?? '');
            setTyped(undefined);
            applying.current = wanted !== '';
            if (wanted === '') {
              if (code !== undefined) dropCode(code);
            } else if (wanted === code) pricing.again();
            else setCode(wanted);
          }}
        >
          <div className="flex items-end gap-2">
            <Input
              className="flex-1"
              label={x.promo}
              autoComplete="off"
              autoCapitalize="characters"
              spellCheck={false}
              value={typed ?? code ?? ''}
              error={typed === undefined && !held ? reason : undefined}
              onChange={(event) => setTyped(event.target.value)}
            />
            <Button type="submit" variant="secondary" loading={status === 'asking'}>
              {x.apply}
            </Button>
          </div>
          {code !== undefined && !noticed && (
            <Button variant="ghost" size="sm" type="button" className="self-start" aria-label={x.removeFor(code)} onClick={() => remove(code)}>
              {x.remove}
            </Button>
          )}
        </form>
      )}
      {noticed && <CodeNotice pricing={pricing} currency={currency} refocus={() => box.current?.focus()} />}
    </div>
  );
}

/** Why the cart's code does not count now and what can be done. `refocus` takes the focus of a button that goes away. */
export function CodeNotice({ pricing, currency, refocus }: { pricing: Pricing; currency?: string; refocus: () => void }) {
  const x = useText(codeText);
  const s = useText(setText);
  const { code, status, refusal, quoteFailed } = pricing;
  const reason = useReason(pricing, currency);
  if (code === undefined) {
    // Without a code, a failed check of the cart is told by the page itself.
    if (status !== 'failed' || !quoteFailed) return null;
    return (
      <Banner
        tone="warning"
        title={s.failed}
        action={
          <Button
            variant="secondary"
            size="sm"
            onClick={() => {
              refocus();
              pricing.again();
            }}
          >
            {x.retry}
          </Button>
        }
      >
        {s.failedBody}
      </Banner>
    );
  }
  const remove = (
    <Button
      variant="secondary"
      size="sm"
      aria-label={x.removeFor(code)}
      onClick={() => {
        refocus();
        dropCode(code);
      }}
    >
      {x.remove}
    </Button>
  );
  if (status === 'failed') {
    return (
      <Banner
        tone="warning"
        title={x.failed(code)}
        action={
          <div className="flex flex-wrap gap-2">
            <Button
              variant="secondary"
              size="sm"
              onClick={() => {
                refocus();
                pricing.again();
              }}
            >
              {x.retry}
            </Button>
            {remove}
          </div>
        }
      >
        {x.failedBody}
      </Banner>
    );
  }
  if (!refusal) return null;
  if (refusal.holder) return <Held key={refusal.holder.orderId} holder={refusal.holder} refocus={refocus} remove={remove} />;
  return (
    <Banner tone="warning" title={x.notApplied(code)} action={remove}>
      {reason} {refusal.reason !== CODE_HELD_BY_UNPAID_ORDER && x.notAppliedBody}
    </Banner>
  );
}

function Held({ holder, refocus, remove }: { holder: Holder; refocus: () => void; remove: ReactNode }) {
  const x = useText(codeText);
  const navigate = useNavigate();
  const [busy, setBusy] = useState(false);
  const [failed, setFailed] = useState(false);
  const running = useRef(false);
  const here = useRef(true);
  useEffect(() => {
    here.current = true;
    return () => {
      here.current = false;
    };
  }, []);
  const page = `/orders/${encodeURIComponent(holder.orderId)}`;

  async function cancel() {
    if (running.current) return;
    running.current = true;
    setBusy(true);
    setFailed(false);
    const outcome = await abandonOrder(holder.orderId, holder.userId);
    running.current = false;
    // The cancelled order is forgotten at once, and this notice with it.
    if (outcome.kind === 'cancelled' && document.activeElement === document.body) refocus();
    if (!here.current) return;
    setBusy(false);
    if (outcome.kind === 'order') void navigate(page);
    else if (outcome.kind === 'cancelFailed') setFailed(true);
  }

  return (
    <Banner
      tone="warning"
      title={x.heldTitle}
      action={
        <div className="flex flex-wrap items-center gap-2">
          <Button variant="secondary" size="sm" loading={busy} onClick={() => void cancel()}>
            {x.cancel}
          </Button>
          <Link to={page} className={buttonClass({ variant: 'secondary', size: 'sm' })}>
            {x.toOrder}
          </Link>
          {remove}
        </div>
      }
    >
      {x.heldBody}
      {failed && (
        <p role="alert" className="text-danger">
          {x.cancelFailed}
        </p>
      )}
    </Banner>
  );
}

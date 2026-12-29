import { useEffect, useRef, useState } from 'react';
import { Link } from 'react-router';
import { Button, buttonClass } from '@kovan/ds/components/Button';
import { Checkbox } from '@kovan/ds/components/Choice';
import { Banner, Skeleton } from '@kovan/ds/components/Feedback';
import { useI18n, useText } from '../../i18n/core';
import { paymentMethodsText } from '../../i18n/paymentMethods';
import type { PaymentMethodsText } from '../../i18n/paymentMethods';
import { useAsync } from '../../lib/useAsync';
import { leave } from '../checkout/leave';
import { loadPaymentMethods, PAYMENT_METHODS_PAGE, readConsent, startSaving } from '../paymentMethods';
import { useSaveForm } from './Form';
import { FormDialog } from './FormDialog';
import { useAccount } from './session';
import { useMe } from './useMe';

const AGREE = 'saving-agree';

/** The server's word before the colon, when this page has a text for it. */
const wordOf = (x: PaymentMethodsText, reason: string) => {
  const word = reason.split(':')[0]!;
  return Object.hasOwn(x.refused, word) ? word : undefined;
};

/** The consent in the language of the page, and the way to the provider's page once it is agreed to. `back` is the page to come back to. */
export function AddMethodDialog({ userId, back = PAYMENT_METHODS_PAGE, onClose }: { userId: string; back?: string; onClose: () => void }) {
  const x = useText(paymentMethodsText);
  const { lang } = useI18n();
  const { guestsCannotRegister } = useAccount();
  const me = useMe(userId);
  const consent = useAsync(() => readConsent(lang), [lang]);
  /** The text that was agreed to: another language or version is asked about anew. */
  const [agreed, setAgreed] = useState<string>();
  const [refused, setRefused] = useState<{ status: number; reason: string }>();
  const [leaving, setLeaving] = useState(false);
  const page = useRef<string>(undefined);
  const here = useRef(true);
  const text = consent.status === 'ready' ? consent.data : undefined;
  const shown = text && `${lang} ${text.version}`;
  const agrees = shown !== undefined && agreed === shown;

  useEffect(() => {
    here.current = true;
    // Back from the provider's page, the browser may show this one as it was left.
    const restored = (event: PageTransitionEvent) => {
      if (event.persisted) setLeaving(false);
    };
    window.addEventListener('pageshow', restored);
    return () => {
      here.current = false;
      window.removeEventListener('pageshow', restored);
    };
  }, []);

  const form = useSaveForm({
    check: () => (agrees ? {} : { [AGREE]: x.agreeFirst }),
    save: async () => {
      setRefused(undefined);
      page.current = await startSaving(text!, lang, userId, back);
    },
    saved: () => {
      // Signed out or gone elsewhere meanwhile: nobody is sent away then.
      if (!here.current) return;
      setLeaving(true);
      leave(page.current!);
    },
    refused: (status, reason) => {
      setRefused({ status, reason });
      const word = wordOf(x, reason);
      if (word === 'consent_changed') {
        setAgreed(undefined);
        consent.reload();
      }
      if (word === 'no_payment_provider') void loadPaymentMethods();
    },
  });

  // A guest has no verified address, and a profile would not give them an account.
  const guest = me.status === 'ready' && me.data.guest;
  const said = refused && wordOf(x, refused.reason);
  const word = said === 'email_not_verified' && guest ? 'guest_account' : said;
  const body = refused && (word ? x.refused[word]! : refused.status === 429 ? x.limited : refused.status === 400 || refused.status === 403 || refused.status === 404 ? x.notHere : x.unavailable);
  return (
    <FormDialog id="add-payment-method" title={x.addTitle} submit={x.goOn} form={form} busy={form.busy || leaving} ready={text !== undefined} problem={body ? { title: x.addFailed, body } : undefined} onClose={onClose}>
      {word === 'email_not_verified' && (
        <Link to="/account/profile" className={buttonClass({ variant: 'secondary', size: 'sm' })}>
          {x.toProfile}
        </Link>
      )}
      {word === 'guest_account' && !guestsCannotRegister && (
        <Link to="/register" state={{ from: back }} className={buttonClass({ variant: 'secondary', size: 'sm' })}>
          {x.toRegister}
        </Link>
      )}
      <p>{x.addLead}</p>
      {consent.status === 'loading' && <Skeleton className="h-40 w-full" label={x.consentLoading} />}
      {consent.status === 'error' && (
        <Banner tone="danger" title={x.consentFailed} action={<Button variant="secondary" onClick={consent.reload}>{x.retry}</Button>} />
      )}
      {text && (
        <>
          <section aria-label={x.consentLabel} className="rounded-skin border-skin border-line bg-raised p-4">
            <p className="whitespace-pre-line">{text.text}</p>
          </section>
          <Checkbox
            id={AGREE}
            label={x.agree}
            checked={agrees}
            aria-invalid={!agrees && form.errors[AGREE] !== undefined}
            onChange={(event) => setAgreed(event.target.checked ? shown : undefined)}
          />
          {!agrees && form.errors[AGREE] && (
            <p role="alert" className="type-caption text-danger">
              {form.errors[AGREE]}
            </p>
          )}
        </>
      )}
    </FormDialog>
  );
}

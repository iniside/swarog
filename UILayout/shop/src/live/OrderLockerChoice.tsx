/** An order that goes to a parcel locker and has none: the choice of one, on the order's own page. */
import { useState } from 'react';
import { Link } from 'react-router';
import { Button, buttonClass } from '@kovan/ds/components/Button';
import { Banner } from '@kovan/ds/components/Feedback';
import { useText } from '../i18n/core';
import { useAsync } from '../lib/useAsync';
import { useSettings } from '../state/settings';
import { contactOf, fieldErrors, fieldsOf } from './account/addressFields';
import { useSaveForm } from './account/Form';
import { browserLock } from './account/lock';
import { pagesText } from './account/pagesText';
import { loadProfile } from './account/profile';
import { readAttempt, writeAttempt } from './checkout/attempt';
import type { Attempt } from './checkout/attempt';
import { ContactFields, EmailField, emailError } from './checkout/ContactFields';
import { clearPersonal, useDraft } from './checkout/draft';
import { keepOrderEmail } from './checkout/orderEmail';
import { LockerCard, LockerSearch } from './checkout/LockerSearch';
import { lockerText } from './checkout/lockerText';
import { wasPaid } from './checkout/settle';
import { checkoutText } from './checkout/text';
import { lockerWord } from './lockers';
import type { Locker, LockerWord } from './lockers';
import type { ShipmentRead } from './useShipment';
import { setOrderAddress } from './orders';
import type { LiveOrder } from './orders';
import { checkoutOf } from './requestOrder';

/** What the last press came to; `rejected` is a refusal of the fields, `changed` of the order as it stands. */
type Told = LockerWord | 'rejected' | 'changed' | 'unsure';

/** What was picked and typed, held by the page while the choice is off it for a new read. */
export interface Kept {
  locker?: Locker;
  recipient: string;
  phone: string;
  email?: string;
}

/** `mine` is this browser's record of this order, where it has one. */
export function OrderLockerChoice({ order, userId, shipment, mine, kept, again }: { order: LiveOrder; userId: string; shipment: ShipmentRead; mine?: Attempt; kept: { current?: Kept }; again: () => void }) {
  const x = useText(checkoutText);
  const p = useText(lockerText);
  const account = useText(pagesText);
  const draft = useDraft();
  const held = shipment.shipment?.address;
  const begun = mine ? draft.address : undefined;
  const [locker, setLocker] = useState(kept.current?.locker);
  const [recipient, setRecipient] = useState(kept.current?.recipient ?? held?.recipient ?? begun?.recipient ?? '');
  const [phone, setPhone] = useState(kept.current?.phone ?? (held?.phone || begun?.phone || ''));
  const [typedEmail, setEmail] = useState(kept.current ? kept.current.email : mine ? draft.email : undefined);
  // Only to fill the email in: a failed read leaves the field to the customer.
  const profile = useAsync(loadProfile, []);
  const email = typedEmail ?? (profile.status === 'ready' ? profile.data?.details.contact_email : undefined) ?? '';
  const [told, setTold] = useState<Told>();
  const paid = wasPaid(order);

  const form = useSaveForm({
    check: () => ({
      ...(!locker && { 'locker-query': p.needsLocker }),
      'checkout-email': emailError(email, x),
      ...fieldErrors({ ...fieldsOf(), recipient, phone }, ['recipient', 'phone'], account),
      ...(!phone.trim() && { 'address-phone': p.phoneRequired }),
    }),
    save: async () => {
      setTold(undefined);
      await setOrderAddress(order.id, contactOf({ recipient, phone }), email.trim(), useSettings.getState().lang, userId, locker!.code);
      await browserLock(async () => {
        const now = readAttempt();
        if (now?.orderId === order.id && now.userId === userId) writeAttempt({ ...now, addressed: true });
      }, 'kovan-order');
    },
    saved: () => {
      void keepOrderEmail(order.id, email, userId);
      if (mine) clearPersonal();
      shipment.forget();
      again();
    },
    refused: (status, reason) => setTold(lockerWord(reason) ?? (status === 400 ? 'rejected' : status === 404 || status === 409 ? 'changed' : 'unsure')),
  });

  const checkAgain = () => {
    setTold(undefined);
    kept.current = { locker, recipient, phone, email: typedEmail };
    shipment.forget();
    again();
  };
  const elsewhere = mine && !paid;
  const noProvider = {
    title: paid ? p.later : p.refused.no_locker_provider[0],
    body: paid ? p.laterBody : elsewhere ? p.anotherBody : p.cancelBody,
    action: elsewhere && (
      <Link to={`${checkoutOf(mine)}/delivery`} className={buttonClass({ variant: 'secondary', size: 'sm' })}>
        {p.otherDelivery}
      </Link>
    ),
  };
  const words =
    told === undefined
      ? undefined
      : told === 'no_locker_provider'
        ? [noProvider.title, noProvider.body]
        : told === 'rejected'
          ? [p.notSaved, p.notSavedBody]
          : told === 'changed'
            ? [p.notSaved, p.changedBody]
            : told === 'unsure'
              ? [p.unsure, p.unsureBody]
              : p.orderRefused[told];
  const reread = told === 'locker_fixed' || told === 'locker_code_not_allowed' || told === 'changed' || told === 'unsure';

  return (
    <section aria-label={p.missing} className="flex flex-col gap-4">
      <h2 className="type-title">{p.missing}</h2>
      <p>
        {p.missingBody} {order.payable && p.missingPay}
      </p>
      <LockerSearch chosen={locker} onPick={setLocker} unavailable={noProvider} />
      {form.errors['locker-query'] && !locker && <p className="type-small text-warning">{p.needsLocker}</p>}
      {locker && (
        <div className="flex flex-col gap-2 rounded-skin border-skin border-line bg-surface p-4">
          <h3 className="type-small text-muted">{p.chosen}</h3>
          <LockerCard locker={locker} />
        </div>
      )}
      <form noValidate onSubmit={(event) => void form.submit(event)} className="flex flex-col gap-4">
        <ContactFields
          recipient={recipient}
          phone={phone}
          errors={form.errors}
          onChange={(part) => {
            if (part.recipient !== undefined) setRecipient(part.recipient);
            if (part.phone !== undefined) setPhone(part.phone);
          }}
        />
        <EmailField value={email} error={form.errors['checkout-email']} onChange={setEmail} />
        {words && (
          <div ref={form.alert} tabIndex={-1} className="focus-ring rounded-skin">
            <Banner
              tone="danger"
              title={words[0]!}
              action={
                reread ? (
                  <Button variant="secondary" size="sm" onClick={checkAgain}>
                    {p.checkAgain}
                  </Button>
                ) : (
                  told === 'no_locker_provider' && noProvider.action
                )
              }
            >
              {words[1]}
            </Banner>
          </div>
        )}
        <Button type="submit" size="lg" loading={form.busy}>
          {p.send}
        </Button>
      </form>
    </section>
  );
}

/** The present of an order on its own page: what it has, and until the payment a change of it alone. */
import { useEffect, useRef, useState } from 'react';
import { Link } from 'react-router';
import { Button, buttonClass } from '@kovan/ds/components/Button';
import { Banner } from '@kovan/ds/components/Feedback';
import { useText } from '../i18n/core';
import { useAsync } from '../lib/useAsync';
import { useSettings } from '../state/settings';
import { contactOf } from './account/addressFields';
import { Refused } from './account/api';
import { useSaveForm } from './account/Form';
import { browserLock } from './account/lock';
import { loadProfile } from './account/profile';
import type { Attempt } from './checkout/attempt';
import { EmailField, emailError } from './checkout/ContactFields';
import { keepOrderEmail, orderEmail } from './checkout/orderEmail';
import { lockerText } from './checkout/lockerText';
import { wasPaid } from './checkout/settle';
import { checkoutText } from './checkout/text';
import { isLocker } from './delivery';
import { lockerWord } from './lockers';
import { getShipment, setOrderAddress } from './orders';
import type { LiveOrder } from './orders';
import { PresentFields, PresentShown } from './PresentParts';
import { draftOf, NO_PRESENT, presentDiffers, presentDropped, presentErrors, presentToSend, presentWord } from './presents';
import type { Present } from './presents';
import { presentText } from './presentText';
import { checkoutOf } from './requestOrder';
import type { ShipmentRead } from './useShipment';

/** The open form, which takes the focus when the page sends the customer back to it. */
export const PRESENT_FORM = 'present-change';

interface Props {
  order: LiveOrder;
  userId: string;
  shipment: ShipmentRead;
  /** This browser's record of this order, where it has one. */
  mine?: Attempt;
  /** Told whether something typed here is not sent. */
  onUnsent: (unsent: boolean) => void;
  /** The last save here was made by a service that does not keep a present. */
  dropped: boolean;
  onSaved: (dropped: boolean) => void;
  again: () => void;
}

/** An order to a locker that has none says it with the choice of one (`OrderLockerChoice`). */
export function PresentOnOrder({ order, userId, shipment, mine, onUnsent, dropped, onSaved, again }: Props) {
  const x = useText(presentText);
  const [open, setOpen] = useState(false);
  const held = shipment.shipment;
  const present = held?.present;
  const changes = order.payable && !order.company && !order.subscription && held?.status === 'awaiting' && !(isLocker(order.delivery) && !held.locker);
  if (!dropped && !present && !changes) return null;
  return (
    <section aria-label={x.title} className="flex flex-col gap-3 border-t border-line pt-4">
      {!(open && changes) && <h2 className="type-title">{x.title}</h2>}
      {dropped && (
        <div role="alert">
          <Banner tone="warning" title={x.ignored}>
            {wasPaid(order) ? x.ignoredPaid : x.ignoredOnPage}
          </Banner>
        </div>
      )}
      {open && changes ? (
        <Change
          order={order}
          userId={userId}
          present={present}
          mine={mine}
          onUnsent={onUnsent}
          close={() => setOpen(false)}
          saved={(lost) => {
            setOpen(false);
            onSaved(lost);
            shipment.forget();
            again();
          }}
          reread={() => {
            setOpen(false);
            shipment.forget();
            again();
          }}
        />
      ) : (
        <>
          {present ? <PresentShown present={present} /> : changes && <p>{x.not}</p>}
          {present && wasPaid(order) && <p className="type-small text-muted">{x.fixed}</p>}
          {changes && (
            <Button variant="secondary" onClick={() => setOpen(true)}>
              {present ? x.change : x.start}
            </Button>
          )}
        </>
      )}
    </section>
  );
}

/** The address call replaces the address and the email too, so the address is read again just before and the email is asked for. */
function Change({ order, userId, present, mine, onUnsent, close, saved, reread }: { order: LiveOrder; userId: string; present?: Present; mine?: Attempt; onUnsent: Props['onUnsent']; close: () => void; saved: (dropped: boolean) => void; reread: () => void }) {
  const x = useText(presentText);
  const c = useText(checkoutText);
  const p = useText(lockerText);
  const [value, setValue] = useState(draftOf(present) ?? { ...NO_PRESENT, on: true });
  const [typedEmail, setEmail] = useState(() => orderEmail(order.id));
  // Only to fill the email in: a failed read leaves the field to the customer.
  const profile = useAsync(loadProfile, []);
  const email = typedEmail ?? (profile.status === 'ready' ? profile.data?.details.contact_email : undefined) ?? '';
  const [told, setTold] = useState<'changed' | 'rejected' | 'unsure' | 'lockerUnchecked' | 'lockerOff' | 'lockerGone'>();
  const dropped = useRef(false);
  const unsent = presentDiffers(value, present);
  useEffect(() => {
    onUnsent(unsent);
    return () => onUnsent(false);
  }, [unsent, onUnsent]);

  const form = useSaveForm({
    check: () => ({ ...presentErrors(value, present, x), 'checkout-email': emailError(email, c) }),
    save: async () => {
      setTold(undefined);
      const sent = presentToSend(value);
      const kept = await browserLock(async () => {
        const now = await getShipment(order.id, userId);
        if (now?.status !== 'awaiting') throw new Refused(409);
        return setOrderAddress(order.id, now.locker ? contactOf(now.address) : now.address, email.trim(), useSettings.getState().lang, userId, now.locker?.code, sent);
      }, 'kovan-order');
      dropped.current = presentDropped(sent, kept);
    },
    saved: () => {
      void keepOrderEmail(order.id, email, userId);
      saved(dropped.current);
    },
    refused: (status, reason) => {
      const word = presentWord(reason);
      if (word === 'present_message_refused') return { 'present-message': x.fieldRefused[word] };
      if (word === 'present_day_refused') return { 'present-day': x.fieldRefused[word] };
      const locker = lockerWord(reason);
      if (locker === 'no_locker_answer') setTold('lockerUnchecked');
      else if (locker === 'no_locker_provider') setTold('lockerOff');
      else if (locker === 'unknown_locker') setTold('lockerGone');
      else setTold(word || locker || status === 404 || status === 409 ? 'changed' : status === 400 ? 'rejected' : 'unsure');
    },
  });

  return (
    <form id={PRESENT_FORM} tabIndex={-1} noValidate onSubmit={(event) => void form.submit(event)} aria-label={x.change} className="focus-ring flex flex-col gap-4 rounded-skin">
      <PresentFields value={value} errors={form.errors} onChange={setValue} />
      <EmailField value={email} hint={x.emailHint} error={form.errors['checkout-email']} onChange={setEmail} />
      {told && (
        <div ref={form.alert} tabIndex={-1} className="focus-ring rounded-skin">
          <Banner
            tone="danger"
            title={x.notSaved}
            action={
              told === 'changed' || told === 'unsure' ? (
                <Button variant="secondary" size="sm" onClick={reread}>
                  {x.checkAgain}
                </Button>
              ) : (
                told === 'lockerGone' &&
                mine && (
                  <Link to={`${checkoutOf(mine)}/delivery`} className={buttonClass({ variant: 'secondary', size: 'sm' })}>
                    {p.changeLocker}
                  </Link>
                )
              )
            }
          >
            {x[told]}
            {told === 'lockerGone' && ` ${mine ? x.lockerGoneChoose : x.lockerGoneCancel}`}
          </Banner>
        </div>
      )}
      <Button type="submit" size="lg" loading={form.busy}>
        {x.save}
      </Button>
      <Button variant="ghost" disabled={form.busy} onClick={close}>
        {x.close}
      </Button>
    </form>
  );
}

/** Who collects a parcel from a locker and how to reach them, for the checkout and the order page. */
import { Input } from '@kovan/ds/components/Field';
import { useText } from '../../i18n/core';
import type { Errors } from '../account/Form';
import { isOrderEmail } from '../account/rules';
import { lockerText } from './lockerText';
import { checkoutText } from './text';

export const emailError = (email: string, x: { emailRequired: string; emailInvalid: string }) => (!email.trim() ? x.emailRequired : !isOrderEmail(email) ? x.emailInvalid : undefined);

export function EmailField({ value, hint, error, onChange }: { value: string; hint?: string; error?: string; onChange: (value: string) => void }) {
  const x = useText(checkoutText);
  return <Input id="checkout-email" type="email" autoComplete="email" required label={x.email} hint={hint ?? x.emailHint} value={value} error={error} onChange={(e) => onChange(e.target.value)} />;
}

export function ContactFields({ recipient, phone, errors, onChange }: { recipient: string; phone: string; errors: Errors; onChange: (part: { recipient?: string; phone?: string }) => void }) {
  const p = useText(lockerText);
  return (
    <fieldset className="grid gap-4 sm:grid-cols-2">
      <legend className="mb-2 type-title">{p.contact}</legend>
      <Input id="address-recipient" autoComplete="name" required label={p.recipient} value={recipient} error={errors['address-recipient']} onChange={(e) => onChange({ recipient: e.target.value })} />
      <Input id="address-phone" type="tel" autoComplete="tel" required label={p.phone} hint={p.phoneHint} value={phone} error={errors['address-phone']} onChange={(e) => onChange({ phone: e.target.value })} />
    </fieldset>
  );
}

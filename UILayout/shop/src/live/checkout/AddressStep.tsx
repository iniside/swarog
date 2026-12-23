import { useEffect } from 'react';
import { Link, useNavigate } from 'react-router';
import { Button, buttonClass } from '@kovan/ds/components/Button';
import { Checkbox, Radio } from '@kovan/ds/components/Choice';
import { Banner, Skeleton } from '@kovan/ds/components/Feedback';
import { Input } from '@kovan/ds/components/Field';
import { useText } from '../../i18n/core';
import { useAsync } from '../../lib/useAsync';
import { ADDRESS_KEYS, addressOf, AddressFields, fieldErrors, fieldsOf } from '../account/addressFields';
import { listAddresses, MAX_ADDRESSES } from '../account/addresses';
import type { SavedAddress } from '../account/addresses';
import { useSaveForm } from '../account/Form';
import { pagesText } from '../account/pagesText';
import { loadProfile } from '../account/profile';
import { isOrderEmail } from '../account/rules';
import { useAccount } from '../account/session';
import { useCartPricing } from '../useCartPricing';
import { useCartRows } from '../useCartRows';
import { setDraft, useDraft } from './draft';
import { CheckoutLayout, Gate, retrying } from './Frame';
import { checkoutText } from './text';

const NEW = 'new';
const NONE: SavedAddress[] = [];

export function AddressStep() {
  const x = useText(checkoutText);
  const cart = useCartRows();
  const { method } = useDraft();
  const pricing = useCartPricing(cart, { method });
  const { status, userId } = useAccount();
  return (
    <Gate step="address" cart={cart}>
      <CheckoutLayout step="address" title={x.addressTitle} cart={cart} pricing={pricing}>
        <AddressForm key={userId} member={status === 'signedIn'} />
      </CheckoutLayout>
    </Gate>
  );
}

function AddressForm({ member }: { member: boolean }) {
  const x = useText(checkoutText);
  const account = useText(pagesText);
  const navigate = useNavigate();
  const draft = useDraft();
  const book = useAsync(() => (member ? listAddresses() : Promise.resolve(NONE)), [member]);
  // Only to fill in the email: a failed read leaves the field to the customer.
  const profile = useAsync(() => (member ? loadProfile() : Promise.resolve(undefined)), [member]);
  const contact = profile.status === 'ready' ? profile.data?.details.contact_email : undefined;
  useEffect(() => {
    if (contact && useDraft.getState().email === undefined) setDraft({ email: contact });
  }, [contact]);

  const saved = book.status === 'ready' ? book.data : NONE;
  // What was picked, else what was typed, else the default address.
  const wanted = draft.savedId ?? (draft.typed ? NEW : saved.find((entry) => entry.is_default)?.id);
  const picked = saved.find((entry) => entry.id === wanted);
  const typed = draft.typed ?? fieldsOf();
  const email = draft.email ?? '';

  const form = useSaveForm({
    check: () => ({
      'checkout-email': !email.trim() ? x.emailRequired : !isOrderEmail(email) ? x.emailInvalid : undefined,
      ...(picked ? {} : fieldErrors(typed, ADDRESS_KEYS, account)),
    }),
    save: async () =>
      setDraft({
        email: email.trim(),
        savedId: picked?.id,
        address: picked ? picked.address : addressOf(typed),
      }),
    saved: () => void navigate('/checkout/delivery'),
    refused: () => {},
  });

  if (book.status === 'loading') return <Skeleton className="h-64 w-full" label={x.loading} />;
  const full = saved.length >= MAX_ADDRESSES;

  return (
    <form noValidate onSubmit={(event) => void form.submit(event)} className="flex flex-col gap-6">
      <Input
        id="checkout-email"
        type="email"
        autoComplete="email"
        required
        label={x.email}
        hint={x.emailHint}
        value={email}
        error={form.errors['checkout-email']}
        onChange={(e) => setDraft({ email: e.target.value, address: undefined })}
      />
      {book.status === 'error' && (
        <Banner tone="warning" title={x.savedFailed} action={<Button variant="secondary" size="sm" onClick={retrying(book.reload)}>{x.retry}</Button>}>
          {x.savedFailedBody}
        </Banner>
      )}
      {saved.length > 0 && (
        <fieldset className="flex flex-col gap-3">
          <legend className="mb-2 type-title">{x.saved}</legend>
          {saved.map((entry) => {
            const a = entry.address;
            return (
              <Radio
                key={entry.id}
                name="checkout-address"
                checked={picked?.id === entry.id}
                onChange={() => setDraft({ savedId: entry.id, address: undefined })}
                label={entry.label || a.recipient}
                hint={[a.recipient, a.line1, a.line2, `${a.postal_code} ${a.city}`, a.country].filter(Boolean).join(', ')}
              />
            );
          })}
          <Radio name="checkout-address" checked={!picked} onChange={() => setDraft({ savedId: undefined, typed, address: undefined })} label={x.otherAddress} />
        </fieldset>
      )}
      {!picked && (
        <fieldset className="grid gap-4 sm:grid-cols-2">
          <legend className="mb-2 type-title">{x.newAddress}</legend>
          <AddressFields
            keys={ADDRESS_KEYS}
            fields={typed}
            errors={form.errors}
            onChange={(key, value) => setDraft({ typed: { ...typed, [key]: value }, savedId: undefined, address: undefined })}
          />
        </fieldset>
      )}
      {!picked && member && book.status === 'ready' && (full ? <p className="type-small text-muted">{x.bookFull}</p> : <Checkbox label={x.saveToBook} checked={draft.save ?? false} onChange={(e) => setDraft({ save: e.target.checked })} />)}
      <div className="flex flex-wrap items-center justify-between gap-3">
        <Link to="/cart" className={buttonClass({ variant: 'ghost' })}>
          {x.toCart}
        </Link>
        <Button type="submit" size="lg" loading={form.busy}>
          {x.toDelivery}
        </Button>
      </div>
    </form>
  );
}

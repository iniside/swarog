import { Link, useNavigate } from 'react-router';
import { Button, buttonClass } from '@kovan/ds/components/Button';
import { Checkbox, Radio } from '@kovan/ds/components/Choice';
import { Banner, Skeleton } from '@kovan/ds/components/Feedback';
import { Input } from '@kovan/ds/components/Field';
import { useText } from '../../i18n/core';
import { useAsync } from '../../lib/useAsync';
import { ADDRESS_KEYS, addressOf, AddressFields, contactOf, fieldErrors, fieldsOf } from '../account/addressFields';
import { listAddresses, MAX_ADDRESSES } from '../account/addresses';
import type { SavedAddress } from '../account/addresses';
import { useSaveForm } from '../account/Form';
import { pagesText } from '../account/pagesText';
import { loadProfile } from '../account/profile';
import { isOrderEmail } from '../account/rules';
import { useAccount } from '../account/session';
import { useCartRows } from '../useCartRows';
import { setDraft, useDraft } from './draft';
import { CheckoutLayout, Gate, retrying } from './Frame';
import { lockerText } from './lockerText';
import { checkoutText } from './text';
import { useDelivery } from './useDelivery';

const NEW = 'new';
const NONE: SavedAddress[] = [];

export function AddressStep() {
  const x = useText(checkoutText);
  const p = useText(lockerText);
  const { toLocker } = useDraft();
  const cart = useCartRows();
  const { pricing, delivery } = useDelivery(cart);
  const { status, userId } = useAccount();
  return (
    <Gate step="address" cart={cart}>
      <CheckoutLayout step="address" title={toLocker ? p.contactTitle : x.addressTitle} cart={cart} pricing={pricing} delivery={delivery}>
        {toLocker ? <ContactForm key={userId} member={status === 'signedIn'} /> : <AddressForm key={userId} member={status === 'signedIn'} />}
      </CheckoutLayout>
    </Gate>
  );
}

/** What a member has saved, to fill the step in from. */
function useSaved(member: boolean) {
  const book = useAsync(() => (member ? listAddresses() : Promise.resolve(NONE)), [member]);
  // Only to fill in the email: a failed read leaves the field to the customer.
  const profile = useAsync(() => (member ? loadProfile() : Promise.resolve(undefined)), [member]);
  return { book, saved: book.status === 'ready' ? book.data : NONE, contact: profile.status === 'ready' ? profile.data?.details.contact_email : undefined };
}

function EmailField({ value, error }: { value: string; error?: string }) {
  const x = useText(checkoutText);
  return (
    <Input
      id="checkout-email"
      type="email"
      autoComplete="email"
      required
      label={x.email}
      hint={x.emailHint}
      value={value}
      error={error}
      onChange={(e) => setDraft({ email: e.target.value, address: undefined })}
    />
  );
}

function StepButtons({ busy }: { busy: boolean }) {
  const x = useText(checkoutText);
  return (
    <div className="flex flex-wrap items-center justify-between gap-3">
      <Link to="/checkout/delivery" className={buttonClass({ variant: 'ghost' })}>
        {x.backToDelivery}
      </Link>
      <Button type="submit" size="lg" loading={busy}>
        {x.review}
      </Button>
    </div>
  );
}

const emailError = (email: string, x: { emailRequired: string; emailInvalid: string }) => (!email.trim() ? x.emailRequired : !isOrderEmail(email) ? x.emailInvalid : undefined);

/** For a parcel locker: who collects the parcel and how to reach them. */
function ContactForm({ member }: { member: boolean }) {
  const x = useText(checkoutText);
  const p = useText(lockerText);
  const account = useText(pagesText);
  const navigate = useNavigate();
  const draft = useDraft();
  const { book, saved, contact } = useSaved(member);
  const known = draft.typed ?? (saved.find((entry) => entry.id === draft.savedId) ?? saved.find((entry) => entry.is_default))?.address;
  const fields = { ...fieldsOf(), ...draft.typed, recipient: known?.recipient ?? '', phone: known?.phone ?? '' };
  const email = draft.email ?? contact ?? '';
  const change = (part: { recipient?: string; phone?: string }) => setDraft({ typed: { ...fields, ...part }, savedId: undefined, address: undefined });

  const form = useSaveForm({
    check: () => ({
      'checkout-email': emailError(email, x),
      ...fieldErrors(fields, ['recipient', 'phone'], account),
      ...(!fields.phone.trim() && { 'address-phone': p.phoneRequired }),
    }),
    save: async () => setDraft({ email: email.trim(), savedId: undefined, save: undefined, address: contactOf(fields) }),
    saved: () => void navigate('/checkout/review'),
    refused: () => {},
  });

  if (book.status === 'loading') return <Skeleton className="h-64 w-full" label={x.loading} />;
  return (
    <form noValidate onSubmit={(event) => void form.submit(event)} className="flex flex-col gap-6">
      <EmailField value={email} error={form.errors['checkout-email']} />
      {book.status === 'error' && (
        <Banner tone="warning" title={x.savedFailed} action={<Button variant="secondary" size="sm" onClick={retrying(book.reload)}>{x.retry}</Button>}>
          {p.copyFailedBody}
        </Banner>
      )}
      {saved.length > 0 && (
        <div role="group" aria-labelledby="contact-copy" className="flex flex-col gap-2">
          <p id="contact-copy" className="type-small text-muted">
            {p.copy}
          </p>
          <div className="flex flex-wrap gap-2">
            {saved.map(({ id, label, address }) => (
              <Button key={id} variant="secondary" size="sm" onClick={() => change({ recipient: address.recipient, phone: address.phone })}>
                {[label, address.recipient, address.phone].filter(Boolean).join(', ')}
              </Button>
            ))}
          </div>
        </div>
      )}
      <fieldset className="grid gap-4 sm:grid-cols-2">
        <legend className="mb-2 type-title">{p.contact}</legend>
        <Input
          id="address-recipient"
          autoComplete="name"
          required
          label={p.recipient}
          value={fields.recipient}
          error={form.errors['address-recipient']}
          onChange={(e) => change({ recipient: e.target.value })}
        />
        <Input
          id="address-phone"
          type="tel"
          autoComplete="tel"
          required
          label={p.phone}
          hint={p.phoneHint}
          value={fields.phone}
          error={form.errors['address-phone']}
          onChange={(e) => change({ phone: e.target.value })}
        />
      </fieldset>
      <StepButtons busy={form.busy} />
    </form>
  );
}

function AddressForm({ member }: { member: boolean }) {
  const x = useText(checkoutText);
  const account = useText(pagesText);
  const navigate = useNavigate();
  const draft = useDraft();
  const { book, saved, contact } = useSaved(member);
  // What was picked, else what was typed, else the default address.
  const wanted = draft.savedId ?? (draft.typed ? NEW : saved.find((entry) => entry.is_default)?.id);
  const picked = saved.find((entry) => entry.id === wanted);
  const typed = draft.typed ?? fieldsOf();
  // The account's address fills the field only: the draft holds what the customer gave.
  const email = draft.email ?? contact ?? '';

  const form = useSaveForm({
    check: () => ({
      'checkout-email': emailError(email, x),
      ...(picked ? {} : fieldErrors(typed, ADDRESS_KEYS, account)),
    }),
    save: async () =>
      setDraft({
        email: email.trim(),
        savedId: picked?.id,
        address: picked ? picked.address : addressOf(typed),
      }),
    saved: () => void navigate('/checkout/review'),
    refused: () => {},
  });

  if (book.status === 'loading') return <Skeleton className="h-64 w-full" label={x.loading} />;
  const full = saved.length >= MAX_ADDRESSES;

  return (
    <form noValidate onSubmit={(event) => void form.submit(event)} className="flex flex-col gap-6">
      <EmailField value={email} error={form.errors['checkout-email']} />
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
      <StepButtons busy={form.busy} />
    </form>
  );
}

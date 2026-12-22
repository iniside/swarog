import { useState } from 'react';
import { Button } from '@kovan/ds/components/Button';
import { Checkbox } from '@kovan/ds/components/Choice';
import { Banner } from '@kovan/ds/components/Feedback';
import { Input } from '@kovan/ds/components/Field';
import { Modal } from '@kovan/ds/components/Overlay';
import { useText } from '../../i18n/core';
import { addAddress, updateAddress } from './addresses';
import type { Address, Entry, SavedAddress } from './addresses';
import { useSaveForm } from './Form';
import { pagesText, refusalBody, tooLong } from './pagesText';
import { clean } from './rules';

/** The text fields in page order: byte cap, whether it must be filled, the browser's autofill name. */
const FIELDS = {
  label: [64, false, 'off'],
  recipient: [100, true, 'name'],
  line1: [200, true, 'address-line1'],
  line2: [200, false, 'address-line2'],
  postal_code: [20, true, 'postal-code'],
  city: [100, true, 'address-level2'],
  country: [2, true, 'country'],
  phone: [32, false, 'tel'],
} as const;
type Key = keyof typeof FIELDS;
const KEYS = Object.keys(FIELDS) as Key[];

function draftOf(saved?: SavedAddress): Record<Key, string> {
  const address: Partial<Address> = saved?.address ?? { country: 'PL' };
  return Object.fromEntries(KEYS.map((key) => [key, (key === 'label' ? saved?.label : address[key]) ?? ''])) as Record<Key, string>;
}

/** `existing` is absent for a new address; `first` when the book is empty. */
export function AddressDialog({ existing, first, onClose, onSaved, onRefused }: { existing?: SavedAddress; first: boolean; onClose: () => void; onSaved: () => void; onRefused: (status: number) => void }) {
  const text = useText(pagesText);
  const [draft, setDraft] = useState(() => draftOf(existing));
  const [asDefault, setAsDefault] = useState(existing?.is_default ?? false);
  const labels: Record<Key, string> = {
    label: text.label,
    recipient: text.recipient,
    line1: text.line1,
    line2: text.line2,
    postal_code: text.postalCode,
    city: text.city,
    country: text.country,
    phone: text.addressPhone,
  };
  const hints: Partial<Record<Key, string>> = { label: text.labelHint, country: text.countryHint };

  const entry = (): Entry => {
    const { label, ...address } = Object.fromEntries(KEYS.map((key) => [key, clean(draft[key])])) as Record<Key, string>;
    return { label, address: { ...address, country: address.country.toUpperCase() }, is_default: asDefault };
  };

  const form = useSaveForm({
    check: () =>
      Object.fromEntries(
        KEYS.map((key) => {
          const [bytes, required] = FIELDS[key];
          const value = clean(draft[key]);
          if (required && !value) return [`address-${key}`, text.required];
          if (key === 'country') return [`address-${key}`, /^[a-z]{2}$/i.test(value) ? undefined : text.countryInvalid];
          return [`address-${key}`, tooLong(value, bytes) ? text.tooLong : undefined];
        }),
      ),
    save: () => (existing ? updateAddress(existing.id, entry()) : addAddress(entry())),
    saved: onSaved,
    refused: onRefused,
  });

  return (
    <Modal
      open
      onClose={onClose}
      title={existing ? text.editTitle : text.newTitle}
      closeLabel={text.close}
      footer={
        <>
          <Button variant="ghost" onClick={onClose}>
            {text.cancel}
          </Button>
          <Button type="submit" form="address-form" loading={form.busy}>
            {text.save}
          </Button>
        </>
      }
    >
      <form id="address-form" noValidate onSubmit={(event) => void form.submit(event)} className="grid gap-4 sm:grid-cols-2">
        {form.status !== undefined && (
          <div ref={form.alert} tabIndex={-1} className="focus-ring rounded-skin sm:col-span-2">
            <Banner tone="danger" title={text.addressFailed}>
              {form.status === 409 ? text.full : refusalBody(text, form.status)}
            </Banner>
          </div>
        )}
        {KEYS.map((key) => (
          <Input
            key={key}
            id={`address-${key}`}
            data-autofocus={key === 'label' || undefined}
            className={key === 'label' || key === 'recipient' || key === 'line1' || key === 'line2' ? 'sm:col-span-2' : undefined}
            type={key === 'phone' ? 'tel' : 'text'}
            autoComplete={FIELDS[key][2]}
            required={FIELDS[key][1]}
            label={labels[key]}
            hint={hints[key]}
            value={draft[key]}
            error={form.errors[`address-${key}`]}
            onChange={(e) => setDraft((now) => ({ ...now, [key]: e.target.value }))}
          />
        ))}
        <div className="sm:col-span-2">
          {first ? (
            <p className="type-small text-muted">{text.firstIsDefault}</p>
          ) : existing?.is_default ? null : (
            <Checkbox label={text.useAsDefault} checked={asDefault} onChange={(e) => setAsDefault(e.target.checked)} />
          )}
        </div>
      </form>
    </Modal>
  );
}

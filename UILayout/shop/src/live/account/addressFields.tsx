/** The fields of one address and their checks, for the address book's dialog and the checkout. */
import { Input } from '@kovan/ds/components/Field';
import { useText } from '../../i18n/core';
import type { Address } from './addresses';
import type { Errors } from './Form';
import { pagesText, tooLong } from './pagesText';
import type { PagesText } from './pagesText';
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
export type FieldKey = keyof typeof FIELDS;
export type Fields = Record<FieldKey, string>;
/** A book entry: the address with its name. */
export const ENTRY_KEYS = Object.keys(FIELDS) as FieldKey[];
/** An order's address, which has no name of its own. */
export const ADDRESS_KEYS = ENTRY_KEYS.filter((key) => key !== 'label');

export function fieldsOf(address?: Partial<Address>, label = ''): Fields {
  const from: Partial<Address> = address ?? { country: 'PL' };
  return Object.fromEntries(ENTRY_KEYS.map((key) => [key, (key === 'label' ? label : from[key]) ?? ''])) as Fields;
}

/** What is sent: every field cleaned as the server accepts it. */
export function addressOf(fields: Fields): Address {
  const address = Object.fromEntries(ADDRESS_KEYS.map((key) => [key, clean(fields[key])])) as unknown as Address;
  return { ...address, country: address.country.toUpperCase() };
}

/** For a parcel locker: who collects it, and no place. */
export const contactOf = ({ recipient, phone }: Pick<Address, 'recipient' | 'phone'>): Address => ({ recipient: clean(recipient), line1: '', line2: '', postal_code: '', city: '', country: '', phone: clean(phone) });

/** The message of each wrong field by its input's id, in page order. */
export function fieldErrors(fields: Fields, keys: FieldKey[], text: PagesText): Errors {
  return Object.fromEntries(
    keys.map((key) => {
      const [bytes, required] = FIELDS[key];
      const value = clean(fields[key]);
      const id = `address-${key}`;
      if (required && !value) return [id, text.required];
      if (key === 'country') return [id, /^[a-z]{2}$/i.test(value) ? undefined : text.countryInvalid];
      return [id, tooLong(value, bytes) ? text.tooLong : undefined];
    }),
  );
}

const WIDE: FieldKey[] = ['label', 'recipient', 'line1', 'line2'];

/** The inputs of `keys`, for a two-column grid. `autoFocus` is the field a dialog opens on. */
export function AddressFields({ keys, fields, errors, onChange, autoFocus }: { keys: FieldKey[]; fields: Fields; errors: Errors; onChange: (key: FieldKey, value: string) => void; autoFocus?: FieldKey }) {
  const text = useText(pagesText);
  const labels: Fields = {
    label: text.label,
    recipient: text.recipient,
    line1: text.line1,
    line2: text.line2,
    postal_code: text.postalCode,
    city: text.city,
    country: text.country,
    phone: text.addressPhone,
  };
  const hints: Partial<Fields> = { label: text.labelHint, country: text.countryHint };
  return (
    <>
      {keys.map((key) => (
        <Input
          key={key}
          id={`address-${key}`}
          data-autofocus={key === autoFocus || undefined}
          className={WIDE.includes(key) ? 'sm:col-span-2' : undefined}
          type={key === 'phone' ? 'tel' : 'text'}
          autoComplete={FIELDS[key][2]}
          required={FIELDS[key][1]}
          label={labels[key]}
          hint={hints[key]}
          value={fields[key]}
          error={errors[`address-${key}`]}
          onChange={(e) => onChange(key, e.target.value)}
        />
      ))}
    </>
  );
}

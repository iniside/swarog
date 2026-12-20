import { Input } from '@kovan/ds/components/Field';
import type { Address } from '../../api/contract/orders';
import type { SavedAddress } from '../../api/contract/account';
import type { PlacesText } from './text/places';

export interface AddressDraft {
  label: string;
  name: string;
  line1: string;
  line2: string;
  postcode: string;
  city: string;
  phone: string;
}

export type DraftKey = keyof AddressDraft;
export type DraftErrors = Partial<Record<DraftKey, string>>;

export const FIELD_ORDER: DraftKey[] = ['label', 'name', 'line1', 'line2', 'postcode', 'city', 'phone'];

export const emptyDraft: AddressDraft = { label: '', name: '', line1: '', line2: '', postcode: '', city: '', phone: '' };

export function draftFrom(saved: SavedAddress): AddressDraft {
  const a = saved.address;
  return { label: saved.label, name: a.name, line1: a.line1, line2: a.line2 ?? '', postcode: a.postcode, city: a.city, phone: a.phone };
}

export function toAddress(draft: AddressDraft): Address {
  const line2 = draft.line2.trim();
  return {
    name: draft.name.trim(),
    line1: draft.line1.trim(),
    ...(line2 ? { line2 } : {}),
    postcode: draft.postcode.trim(),
    city: draft.city.trim(),
    country: 'PL',
    phone: draft.phone.trim(),
  };
}

export function formatPostcode(raw: string): string {
  const digits = raw.replace(/\D/g, '').slice(0, 5);
  return digits.length > 2 ? `${digits.slice(0, 2)}-${digits.slice(2)}` : digits;
}

function phoneDigits(raw: string): string {
  const compact = raw.replace(/[\s()-]/g, '');
  return compact.startsWith('+48') ? compact.slice(3) : compact.startsWith('0048') ? compact.slice(4) : compact;
}

export function validateField(key: DraftKey, draft: AddressDraft, text: PlacesText): string | undefined {
  const value = draft[key].trim();
  switch (key) {
    case 'name':
      return value === '' ? text.errName : undefined;
    case 'line1':
      if (value === '') return text.errLine1;
      return /\d/.test(value) ? undefined : text.errLine1Number;
    case 'postcode':
      if (value === '') return text.errPostcode;
      return /^\d{2}-\d{3}$/.test(value) ? undefined : text.errPostcodeFormat;
    case 'city':
      return value === '' ? text.errCity : undefined;
    case 'phone':
      if (value === '') return text.errPhone;
      return /^\d{9}$/.test(phoneDigits(value)) ? undefined : text.errPhoneFormat;
    default:
      return undefined;
  }
}

export function validateDraft(draft: AddressDraft, text: PlacesText): DraftErrors {
  const errors: DraftErrors = {};
  for (const key of FIELD_ORDER) {
    const error = validateField(key, draft, text);
    if (error) errors[key] = error;
  }
  return errors;
}

export function addressTitle(saved: SavedAddress, text: PlacesText): string {
  return saved.label.trim() || text.untitled(saved.address.city);
}

export function AddressLines({ address, text }: { address: Address; text: PlacesText }) {
  return (
    <address className="flex flex-col not-italic text-muted">
      <span className="text-text">{address.name}</span>
      {address.company ? <span>{address.company}</span> : null}
      <span>
        {address.line1}
        {address.line2 ? `, ${text.flatShort} ${address.line2}` : ''}
      </span>
      <span>
        {address.postcode} {address.city}, {text.country}
      </span>
      <span>
        <span className="sr-only">{text.phoneShort}: </span>
        {address.phone}
      </span>
    </address>
  );
}

export function AddressFields({
  draft,
  errors,
  text,
  onChange,
  onBlurField,
}: {
  draft: AddressDraft;
  errors: DraftErrors;
  text: PlacesText;
  onChange: (key: DraftKey, value: string) => void;
  onBlurField: (key: DraftKey) => void;
}) {
  const bind = (key: DraftKey) => ({
    name: key,
    value: draft[key],
    error: errors[key],
    onChange: (event: { target: { value: string } }) => onChange(key, key === 'postcode' ? formatPostcode(event.target.value) : event.target.value),
    onBlur: () => onBlurField(key),
  });
  return (
    <div className="grid gap-5 sm:grid-cols-6">
      <Input label={text.fieldLabel} hint={text.fieldLabelHint} autoComplete="off" className="sm:col-span-6" {...bind('label')} />
      <Input label={text.fieldName} autoComplete="name" required className="sm:col-span-6" {...bind('name')} />
      <Input label={text.fieldLine1} hint={text.fieldLine1Hint} autoComplete="address-line1" required className="sm:col-span-4" {...bind('line1')} />
      <Input label={text.fieldLine2} hint={text.fieldLine2Hint} autoComplete="address-line2" className="sm:col-span-2" {...bind('line2')} />
      <Input
        label={text.fieldPostcode}
        hint={text.fieldPostcodeHint}
        autoComplete="postal-code"
        inputMode="numeric"
        maxLength={6}
        required
        className="sm:col-span-2"
        {...bind('postcode')}
      />
      <Input label={text.fieldCity} autoComplete="address-level2" required className="sm:col-span-4" {...bind('city')} />
      <Input label={text.fieldPhone} hint={text.fieldPhoneHint} type="tel" autoComplete="tel" inputMode="tel" required className="sm:col-span-6" {...bind('phone')} />
      <p className="type-small text-muted sm:col-span-6">
        {text.country}. {text.countryNote}
      </p>
    </div>
  );
}

import type { AddressField, AddressValue } from '@kovan/ds/components/Checkout';
import type { Address } from '../../api/contract/orders';
import type { CheckoutText } from '../../i18n/checkout';

export type AddressProblem = 'required' | 'format';
export type AddressErrors = Partial<Record<AddressField, AddressProblem>>;

export const emptyAddress: AddressValue = { name: '', line1: '', line2: '', postcode: '', city: '', phone: '', company: '', vat_id: '' };

const NIP_WEIGHTS = [6, 5, 7, 2, 3, 4, 5, 6, 7];

export function digitsOnly(text: string): string {
  return text.replace(/\D/g, '');
}

export function isPostcode(text: string): boolean {
  return /^\d{2}-\d{3}$/.test(text.trim());
}

export function isPhone(text: string): boolean {
  return /^(\+48)?\d{9}$/.test(text.replace(/[\s-]/g, ''));
}

export function isNip(text: string): boolean {
  const compact = text.replace(/[\s-]/g, '');
  if (!/^\d{10}$/.test(compact)) return false;
  const digits = compact.split('').map(Number);
  const sum = NIP_WEIGHTS.reduce((s, w, i) => s + w * digits[i], 0);
  const check = sum % 11;
  return check !== 10 && check === digits[9];
}

export function hasHouseNumber(text: string): boolean {
  return /\d/.test(text);
}

export function isEmail(text: string): boolean {
  return /^[^\s@]+@[^\s@.]+(\.[^\s@.]+)+$/.test(text.trim());
}

export function validateAddress(value: AddressValue, business: boolean): AddressErrors {
  const errors: AddressErrors = {};
  const blank = (field: AddressField) => value[field].trim() === '';
  if (blank('name')) errors.name = 'required';
  if (blank('line1')) errors.line1 = 'required';
  else if (!hasHouseNumber(value.line1)) errors.line1 = 'format';
  if (blank('postcode')) errors.postcode = 'required';
  else if (!isPostcode(value.postcode)) errors.postcode = 'format';
  if (blank('city')) errors.city = 'required';
  if (blank('phone')) errors.phone = 'required';
  else if (!isPhone(value.phone)) errors.phone = 'format';
  if (business) {
    if (blank('company')) errors.company = 'required';
    if (blank('vat_id')) errors.vat_id = 'required';
    else if (!isNip(value.vat_id)) errors.vat_id = 'format';
  }
  return errors;
}

type ErrorWords = CheckoutText['address']['errors'];
type FieldWords = CheckoutText['address']['fields'];

const formatKey: Partial<Record<AddressField, keyof ErrorWords>> = { line1: 'line1Number', postcode: 'postcodeBad', phone: 'phoneBad', vat_id: 'vatBad' };

export function addressErrorText(problems: AddressErrors, words: ErrorWords): Partial<Record<AddressField, string>> {
  const out: Partial<Record<AddressField, string>> = {};
  for (const [field, problem] of Object.entries(problems) as [AddressField, AddressProblem][]) {
    const key = problem === 'format' ? (formatKey[field] ?? (field as keyof ErrorWords)) : (field as keyof ErrorWords);
    const text = words[key];
    if (typeof text === 'string') out[field] = text;
  }
  return out;
}

export function addressLabels(fields: FieldWords) {
  return {
    name: fields.name,
    line1: fields.line1,
    line2: fields.line2,
    postcode: fields.postcode,
    city: fields.city,
    phone: fields.phone,
    company: fields.company,
    vat_id: fields.vat_id,
    hints: { postcode: fields.postcodeHint, phone: fields.phoneHint, vat_id: fields.vatHint },
  };
}

export function toAddress(value: AddressValue): Address {
  const optional = (text: string) => (text.trim() === '' ? undefined : text.trim());
  return {
    name: value.name.trim(),
    line1: value.line1.trim(),
    line2: optional(value.line2),
    postcode: value.postcode.trim(),
    city: value.city.trim(),
    country: 'PL',
    phone: value.phone.replace(/\s+/g, ' ').trim(),
    company: optional(value.company),
    vat_id: optional(value.vat_id) ? digitsOnly(value.vat_id) : undefined,
  };
}

export function fromAddress(address?: Address): AddressValue {
  if (!address) return { ...emptyAddress };
  return {
    name: address.name,
    line1: address.line1,
    line2: address.line2 ?? '',
    postcode: address.postcode,
    city: address.city,
    phone: address.phone,
    company: address.company ?? '',
    vat_id: address.vat_id ?? '',
  };
}

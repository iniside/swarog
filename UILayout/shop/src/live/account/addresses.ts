import { send } from './api';

const PATH = '/shipping/addresses';
export const MAX_ADDRESSES = 10;

export interface Address {
  recipient: string;
  line1: string;
  line2: string;
  postal_code: string;
  city: string;
  country: string;
  phone: string;
}

/** A save replaces the whole entry: the server refuses one with a field left out. */
export interface Entry {
  label: string;
  address: Address;
  /** True takes the default over; false never takes it away. */
  is_default: boolean;
}

/** The lines an address is written in. */
export const addressLines = (a: Address) => [a.recipient, a.line1, a.line2, `${a.postal_code} ${a.city}`, a.country, a.phone].filter(Boolean);

export interface SavedAddress extends Entry {
  id: string;
}

/** The default first, then the oldest first. */
export const listAddresses = async (as?: string) => (await send('GET', PATH, undefined, as)) as SavedAddress[];
export const addAddress = (entry: Entry, as?: string) => send('POST', PATH, { entry }, as);
export const updateAddress = (id: string, entry: Entry) => send('PUT', `${PATH}/${encodeURIComponent(id)}`, { entry });
export const deleteAddress = (id: string) => send('DELETE', `${PATH}/${encodeURIComponent(id)}`);

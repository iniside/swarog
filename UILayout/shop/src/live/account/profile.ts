import { send } from './api';

const PATH = '/accounts/customer-profile';

/** What a save replaces, all of it at once: a field left out is cleared. */
export interface Details {
  contact_email: string;
  first_name: string;
  last_name: string;
  phone: string;
  language: string;
}

export interface Profile {
  details: Details;
  /** The contact email is the sign-in email. */
  emailReadOnly: boolean;
  /** The contact email was proven by a mailed link. */
  verified: boolean;
}

const EMPTY: Details = { contact_email: '', first_name: '', last_name: '', phone: '', language: '' };

function read(view: unknown): Profile {
  // Whatever else the server holds goes back with the next save.
  const { contact_email_read_only: readOnly, contact_email_verified_at: verifiedAt, ...details } = view as Record<string, unknown>;
  return { details: { ...EMPTY, ...(details as Partial<Details>) }, emailReadOnly: readOnly === true, verified: Boolean(verifiedAt) };
}

/** With `as` it is read for that user only. */
export const loadProfile = async (as?: string) => read(await send('GET', PATH, undefined, as));

export const saveProfile = async (details: Details) => read(await send('POST', PATH, { details }));

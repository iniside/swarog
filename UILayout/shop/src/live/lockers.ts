/** Parcel lockers (`api/shipping`: `Locker`): the search for them and why an order does not take one. */
import { ApiError } from '../api/error';
import { connect } from './client';
import { refusalWord } from './quote';

/** The fixed words a refusal about lockers starts with (`api/shipping`: `LOCKER_*`). */
const WORDS = ['no_locker_provider', 'no_locker_answer', 'locker_code_needed', 'locker_code_not_allowed', 'unknown_locker', 'locker_phone_needed', 'locker_fixed'] as const;
export type LockerWord = (typeof WORDS)[number];
export const lockerWord = (reason: string) => WORDS.find((word) => word === refusalWord(reason));

export const MIN_QUERY = 2;
export const MAX_QUERY = 60;
/** The most lockers one search answers. */
export const MAX_FOUND = 20;

export interface Locker {
  carrier: string;
  code: string;
  name: string;
  line1: string;
  /** Empty when the address has one line. */
  line2: string;
  postal_code: string;
  city: string;
  country: string;
  /** Where it stands, in the carrier's words. */
  note?: string;
}

const TEXTS = ['carrier', 'code', 'name', 'line1', 'line2', 'postal_code', 'city', 'country'] as const;

export function isLockerShape(value: unknown): value is Locker {
  if (typeof value !== 'object' || value === null) return false;
  const v = value as Record<string, unknown>;
  return TEXTS.every((key) => typeof v[key] === 'string') && v.code !== '' && (v.note === undefined || typeof v.note === 'string');
}

export const sameLocker = (a: Locker, b?: Locker) => a.carrier === b?.carrier && a.code === b.code;

/** `off`: this server has no search or the key may not use it. */
export type Search = { kind: 'found'; lockers: Locker[] } | { kind: 'noProvider' | 'noAnswer' | 'off' };

/** `query` is a town, a postal code or a locker's code. Never rejects. */
export async function searchLockers(query: string): Promise<Search> {
  try {
    const { post } = await connect();
    const found = await post('/shipping/lockers/search', { query }).catch((error: unknown) => {
      if (error instanceof ApiError && (error.status === 404 || error.status === 403)) return undefined;
      throw error;
    });
    if (found === undefined) return { kind: 'off' };
    return Array.isArray(found) && found.every(isLockerShape) ? { kind: 'found', lockers: found } : { kind: 'noAnswer' };
  } catch (error) {
    return { kind: error instanceof ApiError && lockerWord(error.reason) === 'no_locker_provider' ? 'noProvider' : 'noAnswer' };
  }
}

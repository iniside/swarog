/**
 * What the checkout holds before the order is made: kept in this tab only (session storage), since it
 * is personal data on a possibly shared computer, and cleared on sign-out and when the user changes.
 * The review page sends it (`placeOrder.ts`): the guest made there takes a visitor's draft over, and the
 * personal part goes once the order holds the address.
 */
import { create } from 'zustand';
import type { Address } from '../account/addresses';
import { ADDRESS_KEYS, ENTRY_KEYS } from '../account/addressFields';
import type { Fields } from '../account/addressFields';
import { session } from '../account/session';
import type { AccountState } from '../account/session';
import { isLockerShape } from '../lockers';
import type { Locker } from '../lockers';
import { isPresentDraft } from '../presents';
import type { PresentDraft } from '../presents';

export const DRAFT_KEY = 'kovan-live-checkout';

export interface Draft {
  /** The user it belongs to; empty for a visitor who is not signed in. */
  owner: string;
  /** The visitor chose to go on without an account. */
  guest?: boolean;
  /** The request whose checkout was last open here; absent for the checkout of the cart. */
  requestId?: string;
  email?: string;
  /** The typed address as typed. */
  typed?: Fields;
  /** The saved address picked instead of typing one. */
  savedId?: string;
  /** Put the typed address into the book when ordering. */
  save?: boolean;
  /**
   * The address the customer went on with; absent after any change until they go on again. For a parcel
   * locker it is only the name and the phone.
   */
  address?: Address;
  /** The delivery method's key; null when the shop has none in the cart's currency. */
  method?: string | null;
  /** That method goes to a parcel locker. */
  toLocker?: boolean;
  /** The locker picked, kept while a courier is looked at and sent only with a method that goes to one. */
  locker?: Locker;
  /** Absent while nothing was said here about the order being a present, which an order already made can be. */
  present?: PresentDraft;
}

const object = (value: unknown): value is Record<string, unknown> => typeof value === 'object' && value !== null;
const optional = (value: unknown, type: 'string' | 'boolean') => value === undefined || typeof value === type;
const strings = (value: unknown, keys: string[]) => object(value) && keys.every((key) => typeof value[key] === 'string');

/** A stored value that is broken or of another shape is no draft. */
export function parseDraft(stored: string | null): Draft {
  try {
    const value = JSON.parse(stored ?? 'null') as unknown;
    if (
      object(value) &&
      typeof value.owner === 'string' &&
      optional(value.guest, 'boolean') &&
      optional(value.requestId, 'string') &&
      optional(value.email, 'string') &&
      optional(value.savedId, 'string') &&
      optional(value.save, 'boolean') &&
      (value.typed === undefined || strings(value.typed, ENTRY_KEYS)) &&
      (value.address === undefined || strings(value.address, ADDRESS_KEYS)) &&
      (value.method === null || optional(value.method, 'string')) &&
      optional(value.toLocker, 'boolean') &&
      (value.locker === undefined || isLockerShape(value.locker)) &&
      (value.present === undefined || isPresentDraft(value.present))
    )
      return value as unknown as Draft;
  } catch {
    // Not JSON.
  }
  return { owner: '' };
}

function stored(): Draft {
  try {
    return parseDraft(sessionStorage.getItem(DRAFT_KEY));
  } catch {
    return { owner: '' };
  }
}

export const useDraft = create<Draft>()(() => stored());

// Storage can be refused; the draft then lives in memory.
function replace(draft: Draft) {
  useDraft.setState(draft, true);
  try {
    if (Object.keys(draft).length === 1 && draft.owner === '') sessionStorage.removeItem(DRAFT_KEY);
    else sessionStorage.setItem(DRAFT_KEY, JSON.stringify(draft));
  } catch {
    // Kept in memory only.
  }
}

export const setDraft = (part: Partial<Draft>) => replace({ ...useDraft.getState(), ...part });
export const clearDraft = (owner = '') => replace({ owner });
/** The address, the email, the locker and the present go; who orders and the delivery method stay. */
export function clearPersonal() {
  const { owner, guest, requestId, method, toLocker } = useDraft.getState();
  replace({ owner, guest, ...(requestId !== undefined && { requestId }), method, ...(toLocker && { toLocker }) });
}

/** An address given for a courier is none for a locker, and the other way round. */
export function pickMethod(method: string | null | undefined, toLocker: boolean) {
  const { toLocker: before = false } = useDraft.getState();
  setDraft({ method, toLocker: toLocker || undefined, ...(before !== toLocker && { address: undefined }) });
}

export const pickLocker = (locker: Locker) => setDraft({ locker, address: undefined });

/** What was typed for a courier before the customer turned to a locker. */
export function dropStreet() {
  const { toLocker, typed } = useDraft.getState();
  if (toLocker && typed) setDraft({ typed: { ...typed, label: '', line1: '', line2: '', postal_code: '', city: '' } });
}

/** What a visitor typed goes with them into their account; what a user typed stays with that user. */
function follow({ status, userId }: AccountState) {
  const { owner } = useDraft.getState();
  if (status === 'signedIn' && owner !== userId) {
    if (owner === '') setDraft({ owner: userId });
    else clearDraft(userId);
  } else if ((status === 'signedOut' || status === 'off') && owner !== '') clearDraft();
}

session.state.subscribe(follow);
follow(session.state.getState());

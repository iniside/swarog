/**
 * "Order and pay": the guest, the checkout, the address and the payment, in this order. Every part can
 * be repeated, and what was reached is stored before the next send, so a second press goes on where the
 * first one stopped. One tab at a time runs it.
 */
import { addAddress, listAddresses } from '../account/addresses';
import type { Address } from '../account/addresses';
import { ADDRESS_KEYS } from '../account/addressFields';
import { Refused, statusOf } from '../account/api';
import { browserLock } from '../account/lock';
import { loadMe } from '../account/me';
import { clean, isOrderEmail } from '../account/rules';
import { session } from '../account/session';
import { useSettings } from '../../state/settings';
import { beginPayment, cancelOrder, getOrder, listPaymentProviders, setOrderAddress, startCheckout } from '../orders';
import type { LiveOrder, OrderLine } from '../orders';
import { refusalWord } from '../quote';
import type { CodedPrice } from '../quote';
import { forgetAttempt, readAttempt, sameOrder, writeAttempt } from './attempt';
import type { Attempt } from './attempt';
import { clearPersonal, setDraft, useDraft } from './draft';

/** What the review page showed when the button was pressed. */
export interface Shown {
  lines: OrderLine[];
  method: string | null;
  /** Minor units of `currency`. */
  total: number;
  currency: string;
  provider: string;
  /** The promo code `total` is counted with, and the rest of what was shown with it. */
  coded?: CodedPrice;
}

type Refusal = { kind: 'refused'; word?: string };

export type Outcome =
  /** To the provider's page. */
  | { kind: 'leave'; url: string }
  /** The order is paid or over: its own page says which. */
  | { kind: 'order'; id: string }
  /** The shop refused the order as shown; none was made. `word` is its fixed word for the reason, where it has one. */
  | Refusal
  /** The chosen provider takes no payments now; nothing was sent. */
  | { kind: 'providers' }
  /** The visitor could not be made a guest; nothing was ordered. */
  | { kind: 'notStarted' }
  | { kind: 'addressChanged' | 'addressGone' | 'addressRefused' }
  /** An order has to be made anew and its address is no longer here. */
  | { kind: 'addressNeeded' }
  | { kind: 'otherUser' }
  /** The order waits, but its payment page did not open. */
  | { kind: 'payFailed' }
  /** The payment is open at the provider asked before. */
  | { kind: 'payElsewhere' }
  /** No answer: the order may have been made. */
  | { kind: 'lost' };

interface Recipient {
  address: Address;
  email: string;
  savedId?: string;
  /** The name it gets in the address book; absent when it is not to be saved there. */
  bookLabel?: string;
}

/** The longest the way to the payment waits for the address book. */
const BOOK_MS = 2_000;

/** As text and not `crypto.randomUUID`, which an insecure origin lacks. */
const newKey = () => [...crypto.getRandomValues(new Uint8Array(16))].map((byte) => byte.toString(16).padStart(2, '0')).join('');

/** The order's page in this app, where the provider sends the customer back. */
export const orderUrl = (id: string) => `${window.location.origin}${window.location.pathname}#/orders/${encodeURIComponent(id)}`;

export const placeOrder = (shown: Shown): Promise<Outcome> => browserLock(() => run(shown), 'kovan-order');

/** Pays an order that waits, from its own page: the payment of step "order and pay", without making anything. */
export const payOrder = (id: string, userId: string, provider: string): Promise<Outcome> =>
  browserLock(async () => {
    try {
      if (!(await listPaymentProviders()).includes(provider)) return { kind: 'providers' };
      const stored = readAttempt();
      return await pay(stored?.orderId === id && stored.userId === userId ? stored : undefined, userId, id, provider);
    } catch {
      return { kind: session.state.getState().userId === userId ? 'lost' : 'otherUser' };
    }
  }, 'kovan-order');

export type Abandoned =
  | { kind: 'cancelled' }
  /** It was paid after all. */
  | { kind: 'order'; id: string }
  | { kind: 'cancelFailed' };

/** Cancels the order of an attempt that cannot be paid where its payment was opened. */
export const abandonOrder = (id: string, userId: string): Promise<Abandoned> =>
  browserLock(async () => {
    try {
      if (!(await cancelled(id, userId))) return { kind: 'order', id };
    } catch {
      return { kind: 'cancelFailed' };
    }
    if (readAttempt()?.orderId === id) forgetAttempt();
    return { kind: 'cancelled' };
  }, 'kovan-order');

async function run(shown: Shown): Promise<Outcome> {
  let userId: string | undefined;
  try {
    if (!(await listPaymentProviders()).includes(shown.provider)) return { kind: 'providers' };
    userId = await customer();
    return userId === undefined ? { kind: 'notStarted' } : await order(userId, shown);
  } catch {
    const now = session.state.getState().userId;
    return { kind: userId !== undefined && now !== userId ? 'otherUser' : 'lost' };
  }
}

/** Who orders; undefined when that could not be settled. */
async function customer(): Promise<string | undefined> {
  if (session.state.getState().status !== 'signedIn') {
    // Another tab, or an earlier press whose answer was lost, may have made the guest already.
    let status = await session.retry();
    if (status === 401) status = await session.signIn('guest', {});
    if (status !== 200) return undefined;
  }
  return session.state.getState().userId;
}

function recipient(): Recipient | undefined {
  const { address, email, savedId, save, typed } = useDraft.getState();
  if (!address || !email || !isOrderEmail(email)) return undefined;
  return { address, email, savedId, ...(save && !savedId && { bookLabel: clean(typed?.label ?? '') }) };
}

async function order(userId: string, shown: Shown): Promise<Outcome> {
  const to = recipient();
  if (to?.savedId) {
    const entry = (await listAddresses(userId)).find(({ id }) => id === to.savedId);
    // The draft is another customer's by now.
    if (session.state.getState().userId !== userId) return { kind: 'otherUser' };
    if (!entry) return { kind: 'addressGone' };
    if (ADDRESS_KEYS.some((key) => entry.address[key as keyof Address] !== to.address[key as keyof Address])) {
      setDraft({ address: entry.address });
      return { kind: 'addressChanged' };
    }
  }
  const placed = await place(userId, shown, to !== undefined);
  if ('kind' in placed) return placed;

  let { attempt } = placed;
  const { id } = placed.order;
  let booked: Promise<unknown> = Promise.resolve();
  if (to) {
    try {
      await setOrderAddress(id, to.address, to.email, useSettings.getState().lang, userId);
    } catch (error) {
      if (statusOf(error) === 400) return { kind: 'addressRefused' };
      // The order is not this user's to send any more, or it is past sending.
      if (statusOf(error) === 404 || statusOf(error) === 409) return { kind: 'order', id };
      throw error;
    }
    attempt = writeAttempt({ ...attempt, addressed: true });
    if (session.state.getState().userId === userId) clearPersonal();
    if (to.bookLabel !== undefined) booked = book(to.bookLabel, to.address, userId);
  } else if (!attempt.addressed) return { kind: 'addressNeeded' };

  const outcome = await pay(attempt, userId, id, shown.provider);
  await Promise.race([booked, new Promise((done) => setTimeout(done, BOOK_MS))]);
  return outcome;
}

/** The one order of this attempt, still to be paid and costing what was shown; or why there is none. */
async function place(userId: string, shown: Shown, addressed: boolean): Promise<Outcome | { attempt: Attempt; order: LiveOrder }> {
  const stored = readAttempt();
  const mine = stored?.userId === userId ? stored : undefined;
  const same = mine !== undefined && sameOrder(mine, shown.lines, shown.method, shown.coded?.code);
  if (mine && (mine.orderId || same)) {
    const found = mine.orderId ? await getOrder(mine.orderId, userId) : await checkout(mine, shown.total);
    if (found && 'kind' in found) return found;
    if (found) {
      const { id, state, payable } = found;
      if (state !== 'pending' && state !== 'cancelled') return { kind: 'order', id };
      if (same && payable && found.total === shown.total && found.currency === shown.currency) return { attempt: readAttempt() ?? mine, order: found };
      if (!addressed) return payable ? { kind: 'addressNeeded' } : { kind: 'order', id };
      // Its stock is freed for the order that replaces it.
      if (state === 'pending' && !(await cancelled(id, userId))) return { kind: 'order', id };
    }
  }
  if (!addressed) return { kind: 'addressNeeded' };
  const attempt: Attempt = { key: newKey(), userId, lines: shown.lines, method: shown.method, ...(shown.coded && { code: shown.coded.code, price: shown.coded }), at: Date.now() };
  const made = await checkout(attempt, shown.total);
  if ('kind' in made) return made;
  return { attempt: readAttempt() ?? attempt, order: made };
}

/** Sends the attempt's checkout; stored before it is sent and with the order once that is known. */
async function checkout(attempt: Attempt, total: number): Promise<LiveOrder | Refusal> {
  const sent = writeAttempt({ ...attempt, at: Date.now() });
  try {
    const made = await startCheckout(sent, total, sent.userId);
    writeAttempt({ ...sent, orderId: made.id });
    return made;
  } catch (error) {
    // The store looks for the key's order before it judges the request, so its refusal says there is none, or
    // that the key is of no more use here.
    if (!(error instanceof Refused) || ![400, 404, 409].includes(error.status)) throw error;
    forgetAttempt();
    return { kind: 'refused', word: refusalWord(error.reason) };
  }
}

/** False when the order cannot be cancelled: it was paid. */
async function cancelled(id: string, userId: string): Promise<boolean> {
  try {
    await cancelOrder(id, userId);
    return true;
  } catch (error) {
    if (statusOf(error) === 409) return false;
    if (statusOf(error) === 404) return true;
    throw error;
  }
}

/** `attempt` is this browser's record of the order, where it has one: what was asked is remembered there. */
async function pay(attempt: Attempt | undefined, userId: string, id: string, provider: string): Promise<Outcome> {
  const before = attempt?.provider;
  const sent = attempt && writeAttempt({ ...attempt, provider, opened: attempt.opened && before === provider, at: Date.now() });
  try {
    const url = await beginPayment(id, provider, orderUrl(id), userId);
    if (sent) writeAttempt({ ...sent, opened: true });
    return { kind: 'leave', url };
  } catch (error) {
    if (session.state.getState().userId !== userId) throw error;
    if (error instanceof Refused && error.status === 409) {
      const now = await getOrder(id, userId);
      if (!now?.payable) return { kind: 'order', id };
      if (sent && before !== undefined && before !== provider) {
        writeAttempt({ ...sent, provider: before, opened: true });
        return { kind: 'payElsewhere' };
      }
    }
    return { kind: 'payFailed' };
  }
}

/** Puts a typed address into the customer's book. Nothing about the order depends on it. */
async function book(label: string, address: Address, userId: string): Promise<void> {
  try {
    if (!(await loadMe(userId)).guest) await addAddress({ label, address, is_default: false }, userId);
  } catch {
    // A full book or no answer: the order has its own copy.
  }
}

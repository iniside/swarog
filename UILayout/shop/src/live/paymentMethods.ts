/**
 * The customer's saved payment methods (`api/payments`) and whether a new one can be saved here. Kept in memory
 * only, for the account that is signed in.
 */
import { create } from 'zustand';
import { send, statusOf } from './account/api';
import { session, useAccount } from './account/session';
import type { AccountState } from './account/session';
import { connect } from './client';
import { payPage } from './orders';
import { fields, malformed } from './quote';

export const PAYMENT_METHODS_PAGE = '/account/payment-methods';

export interface PaymentMethod {
  id: string;
  brand: string;
  lastFour: string;
  month: number;
  year: number;
  expired: boolean;
  /** How many repeated payments use it; absent from a server that does not count them. */
  schedules?: number;
}

interface State {
  /** The user it is about; empty while nobody is signed in. */
  owner: string;
  /** Whether a provider is armed; undefined until the server has told. */
  armed?: boolean;
  /** The newest first; undefined until the server has told. */
  methods?: PaymentMethod[];
  loading: boolean;
  /** This server or its key does not have the calls. */
  absent: boolean;
}

const NOBODY: State = { owner: '', armed: undefined, methods: undefined, loading: false, absent: false };
const useStored = create<State>()(() => NOBODY);

function readMethod(value: unknown): PaymentMethod {
  const item = fields(value);
  if (typeof item.id !== 'string' || item.id === '' || typeof item.brand !== 'string' || typeof item.last_four !== 'string') throw malformed();
  const { schedules } = item;
  return {
    id: item.id,
    brand: item.brand,
    lastFour: item.last_four,
    month: Number(item.expiry_month),
    year: Number(item.expiry_year),
    expired: item.state === 'expired',
    ...(typeof schedules === 'number' && Number.isSafeInteger(schedules) && schedules >= 0 && { schedules }),
  };
}

async function readArmed(): Promise<boolean> {
  const { armed } = fields(await (await connect()).get('/payments/provider'));
  if (typeof armed !== 'boolean') throw malformed();
  return armed;
}

async function readMethods(as: string): Promise<PaymentMethod[]> {
  const { methods } = fields(await send('GET', '/payments/methods', undefined, as));
  if (!Array.isArray(methods)) throw malformed();
  return methods.map(readMethod);
}

const isAbsent = (error: unknown) => statusOf(error) === 404 || statusOf(error) === 403;

let turn = 0;

/** Reads both again; what is known stays where there is no answer. Answers the methods when this read told them. */
export async function loadPaymentMethods(): Promise<PaymentMethod[] | undefined> {
  const { owner } = useStored.getState();
  if (owner === '') return undefined;
  const mine = ++turn;
  useStored.setState({ loading: true });
  const [armed, methods] = await Promise.allSettled([readArmed(), readMethods(owner)]);
  if (mine !== turn || useStored.getState().owner !== owner) return undefined;
  useStored.setState({
    loading: false,
    absent: methods.status === 'rejected' && isAbsent(methods.reason),
    ...(armed.status === 'fulfilled' && { armed: armed.value }),
    ...(methods.status === 'fulfilled' && { methods: methods.value }),
  });
  return methods.status === 'fulfilled' ? methods.value : undefined;
}

/** For the menu, which only needs to know whether there is anything to show. */
export function wantPaymentMethods() {
  const { armed, methods, loading, absent } = useStored.getState();
  if (!loading && !absent && (armed === undefined || methods === undefined)) void loadPaymentMethods();
}

/** Answers whether it is out of use. A lost answer is settled by the list; removing again is no error. */
export async function removePaymentMethod(id: string, as: string): Promise<boolean> {
  let removed = true;
  try {
    await send('DELETE', `/payments/methods/${encodeURIComponent(id)}`, undefined, as);
  } catch (error) {
    // Not found here is somebody else's or none: the list tells.
    removed = false;
    if (statusOf(error) === 401) return false;
  }
  if (removed) useStored.setState(({ methods }) => ({ methods: methods?.filter((method) => method.id !== id) }));
  const now = await loadPaymentMethods();
  return removed || (now !== undefined && !now.some((method) => method.id === id));
}

export interface SavingConsent {
  version: string;
  text: string;
}

export async function readConsent(language: 'pl' | 'en'): Promise<SavingConsent> {
  const { version, language: said, text } = fields(await (await connect()).get(`/payments/consents/${language}`));
  if (typeof version !== 'string' || version === '' || typeof text !== 'string' || text === '' || said !== language) throw malformed();
  return { version, text };
}

/** Records the consent and answers the provider's page. It comes back to this shop with the saving in the query. */
export async function startSaving(consent: SavingConsent, language: 'pl' | 'en', as: string): Promise<string> {
  const back = `${window.location.origin}${window.location.pathname}#${PAYMENT_METHODS_PAGE}`;
  const { url } = fields(await send('POST', '/payments/savings', { consent_version: consent.version, language, return_url: back }, as));
  const page = payPage(url);
  if (!page) throw malformed();
  return page;
}

export interface Saving {
  /** A state this page has no name for is still open. */
  state: 'open' | 'saved' | 'declined' | 'ended';
  method?: PaymentMethod;
}

export async function readSaving(id: string, as: string): Promise<Saving> {
  const { state, method } = fields(await send('GET', `/payments/savings/${encodeURIComponent(id)}`, undefined, as));
  if (typeof state !== 'string') throw malformed();
  return {
    state: state === 'saved' || state === 'declined' || state === 'ended' ? state : 'open',
    ...(method !== undefined && method !== null && { method: readMethod(method) }),
  };
}

function follow({ status, userId }: AccountState) {
  const { owner } = useStored.getState();
  if (status === 'signedIn' && owner !== userId) useStored.setState({ ...NOBODY, owner: userId }, true);
  else if ((status === 'signedOut' || status === 'off') && owner !== '') useStored.setState(NOBODY, true);
}

session.state.subscribe(follow);
follow(session.state.getState());

export function usePaymentMethods(): State {
  const { status, userId } = useAccount();
  const stored = useStored();
  return status === 'signedIn' && stored.owner === userId ? stored : { ...NOBODY, loading: true };
}

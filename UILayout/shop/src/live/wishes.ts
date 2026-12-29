/**
 * The list of wishes (`api/wishes`). A visitor's and a guest's list is product ids kept in this
 * browser; in a session with a real account the server keeps it, and the browser's copy is handed
 * over and cleared of what the server confirmed. What stays behind then is that account's: the copy
 * marks it with the user id, and nobody else is shown it or gets it. Calls run one after another
 * within a tab, and each acts only for the user who asked.
 */
import { useEffect } from 'react';
import { create } from 'zustand';
import { Refused, send, statusOf } from './account/api';
import { loadMe } from './account/me';
import { session, useAccount } from './account/session';
import { familyCards, MAX_CARD_PRODUCTS } from './catalog';
import type { AskedFamily } from './catalog';

/** The server's caps (`api/wishes`): a list, and one import. */
export const MAX_WISHES = 100;
export const WISH_KEY = 'kovan-live-wishes';

/** A family as a heart knows it: `productId` is the one adding it puts on the list. */
export interface WishTarget {
  familyId: string;
  productId: string;
  productIds: string[];
}

/** The browser's copy, each part newest first. */
export interface Copy {
  /** A visitor's, which whoever signs in takes over. */
  ids: string[];
  /** By user id: what a hand-over to that account left here. */
  kept: Record<string, string[]>;
}

interface State {
  copy: Copy;
  /** Who is signed in; empty is nobody. */
  user: string;
  /** The account's list; absent unless a real account is signed in on a server with wishes. */
  account?: string[];
  /** `failed`: it could not be told whose list this is, or the account's could not be read. */
  mode: 'unknown' | 'browser' | 'account' | 'failed';
  /** Why the account is signed in and the browser still holds some. */
  left?: 'noRoom' | 'failed';
  /** By product id, as far as this page has been told. */
  families: Record<string, string>;
  /** Ids the shop answered nothing about: they name no product. */
  unknown: Record<string, true>;
  /** By family id: what its heart shows while a call runs. */
  pending: Record<string, boolean>;
}

const idsOf = (value: unknown) => (Array.isArray(value) ? [...new Set(value.filter((id): id is string => typeof id === 'string' && id !== ''))] : []);

/** A stored value that is broken or of another shape is an empty list. */
function parse(stored: string | null): Copy {
  try {
    const { version, ids, kept } = (JSON.parse(stored ?? 'null') ?? {}) as { version?: unknown; ids?: unknown; kept?: unknown };
    if (version !== 1) return { ids: [], kept: {} };
    const marked = typeof kept === 'object' && kept !== null ? Object.entries(kept) : [];
    return { ids: idsOf(ids), kept: Object.fromEntries(marked.map(([user, held]) => [user, idsOf(held)])) };
  } catch {
    return { ids: [], kept: {} };
  }
}

// Storage can be refused (private mode, a full quota); the list then lives in memory.
let memory: Copy = { ids: [], kept: {} };
let refused = false;

function readCopy(): Copy {
  if (refused) return memory;
  try {
    return parse(localStorage.getItem(WISH_KEY));
  } catch {
    return memory;
  }
}

/** What of the copy is `user`'s to see and to hand over: the visitor's, and their own. */
export const visible = ({ ids, kept }: Copy, user: string) => [...new Set([...ids, ...((user && kept[user]) || [])])];

export const useWishes = create<State>()(() => ({ copy: readCopy(), user: session.state.getState().userId, mode: 'unknown', families: {}, unknown: {}, pending: {} }));
const set = useWishes.setState;
const get = useWishes.getState;

function writeCopy({ ids, kept }: Copy) {
  const copy = { ids, kept: Object.fromEntries(Object.entries(kept).filter(([, held]) => held.length > 0)) };
  memory = copy;
  try {
    localStorage.setItem(WISH_KEY, JSON.stringify({ version: 1, ...copy }));
    refused = false;
  } catch {
    refused = true;
  }
  set({ copy });
}

/** Changes what the copy keeps for one account. */
function writeKept(user: string, change: (held: string[]) => string[]) {
  const { ids, kept } = readCopy();
  writeCopy({ ids, kept: { ...kept, [user]: change(kept[user] ?? []) } });
}

/** Marks what `user` was to take over as theirs, before anything can go wrong with it. */
function claim(user: string) {
  const copy = readCopy();
  const held = visible(copy, user);
  if (held.length > 0) writeCopy({ ids: [], kept: { ...copy.kept, [user]: held } });
}

window.addEventListener('storage', (event) => {
  if (event.key === WISH_KEY || event.key === null) set({ copy: parse(event.newValue) });
});
window.addEventListener('pageshow', (event) => {
  if (event.persisted) set({ copy: readCopy() });
});

// One account's list is never shown to whoever comes next.
session.state.subscribe((now, before) => {
  if (now.userId === before.userId) {
    // A guest may have become an account: whose list this is gets told again, and what is shown stays until then.
    if (now.renewed !== before.renewed) toldFor = undefined;
    return;
  }
  set({ user: now.userId, account: undefined, left: undefined, mode: 'unknown', ...(before.userId && { pending: {} }) });
});

const signedIn = (user: string) => session.state.getState().userId === user;

/** Everything on the list as this page sees it: the account's first, then what only the browser holds. */
export const wishedIds = ({ account, copy, user }: Pick<State, 'account' | 'copy' | 'user'>) => [...new Set([...(account ?? []), ...visible(copy, user)])];

const ofFamily = (state: State, target: WishTarget) => wishedIds(state).filter((id) => target.productIds.includes(id) || state.families[id] === target.familyId);

export const isWished = (state: State, target: WishTarget) => state.pending[target.familyId] ?? ofFamily(state, target).length > 0;

/** How many wishes there are: two products of one family are one. */
export const wishCount = (state: State) => new Set(wishedIds(state).flatMap((id) => (state.unknown[id] ? [] : [state.families[id] ?? id]))).size;

/** The cards of the families of these products, read in parts; what it tells about families is kept. */
export async function cardsOf(productIds: string[]): Promise<AskedFamily[]> {
  const cards: AskedFamily[] = [];
  for (let at = 0; at < productIds.length; at += MAX_CARD_PRODUCTS) {
    const asked = productIds.slice(at, at + MAX_CARD_PRODUCTS);
    const answer = await familyCards(asked);
    cards.push(...answer);
    const families: Record<string, string> = {};
    const unknown: Record<string, true> = {};
    for (const id of asked) {
      const found = answer.find((family) => family.productIds.some((other) => other.toLowerCase() === id.toLowerCase()));
      if (found) families[id] = found.card.id;
      else unknown[id] = true;
    }
    set((state) => ({ families: { ...state.families, ...families }, unknown: { ...state.unknown, ...unknown } }));
  }
  return cards;
}

const strings = (value: unknown): string[] => {
  if (!Array.isArray(value) || !value.every((item) => typeof item === 'string')) throw new Refused(0);
  return value;
};

/** Undefined: this server, or this key, has no list of wishes. */
async function readList(as: string): Promise<string[] | undefined> {
  let answer: unknown;
  try {
    answer = await send('GET', '/wishes/mine', undefined, as);
  } catch (error) {
    if (statusOf(error) === 404 || statusOf(error) === 403) return undefined;
    throw error;
  }
  const { items } = (answer ?? {}) as { items?: unknown };
  if (!Array.isArray(items)) throw new Refused(0);
  return strings(items.map((item: { product_id?: unknown } | null) => item?.product_id));
}

/**
 * Adds what the copy keeps for the account to its list, and takes out only what the server confirmed.
 * It claims nothing: what a visitor hearted since `tell` did stays the visitor's.
 */
async function handOver(as: string): Promise<void> {
  const copy = readCopy().kept[as] ?? [];
  set({ left: undefined });
  if (copy.length === 0) return;
  let left: State['left'];
  try {
    for (let at = 0; at < copy.length && !left; at += MAX_WISHES) {
      const sent = copy.slice(at, at + MAX_WISHES);
      const answer = (await send('POST', '/wishes/mine/import', { product_ids: sent }, as)) as { did_not_fit?: unknown; unknown?: unknown };
      // The server writes these ids its own way; what it calls unknown names no product and goes too.
      const full = new Set(strings(answer.did_not_fit).map((id) => id.toLowerCase()));
      strings(answer.unknown);
      const gone = new Set(sent.filter((id) => !full.has(id.toLowerCase())));
      writeKept(as, (held) => held.filter((id) => !gone.has(id)));
      if (full.size > 0) left = 'noRoom';
    }
  } catch {
    left = 'failed';
  }
  if (!signedIn(as)) return;
  set({ left });
  const list = await readList(as);
  if (list && signedIn(as)) set({ account: list });
}

let tail: Promise<unknown> = Promise.resolve();
function inTurn<T>(task: () => Promise<T>): Promise<T> {
  const next = tail.then(task);
  tail = next.catch(() => undefined);
  return next;
}

/** Resolves once the session knows who the visitor is, or that it cannot tell. */
const known = () =>
  new Promise<void>((resolve) => {
    if (session.state.getState().status !== 'checking') return resolve();
    const stop = session.state.subscribe(({ status }) => {
      if (status === 'checking') return;
      stop();
      resolve();
    });
  });

/** Whose list `mode` was told for; empty is nobody's account. */
let toldFor: string | undefined;

/** The real account `mode` was told for, whose hearts the browser keeps marked; empty for a guest or a visitor. */
let holder = '';

/** Finds out where this visitor's list lives and, for a real account, hands the browser's copy over. */
async function tell(): Promise<void> {
  await known();
  set({ copy: readCopy() });
  const { status, userId, renewed } = session.state.getState();
  const who = status === 'signedIn' ? userId : '';
  if (who === toldFor && get().mode !== 'failed' && get().mode !== 'unknown') return;
  const still = () => signedIn(userId) && session.state.getState().renewed === renewed;
  const browser = (account = '') => {
    toldFor = who;
    holder = account;
    set({ account: undefined, left: undefined, mode: 'browser' });
  };
  if (who === '') return browser();
  try {
    // A guest counts as a visitor.
    const { guest } = await loadMe(userId);
    if (!still()) return;
    if (guest) return browser();
    // Before the list is asked for: whatever becomes of that, what is here now was this account's to take.
    claim(userId);
    const list = await readList(userId);
    if (!still()) return;
    if (!list) return browser(userId);
    toldFor = who;
    set({ account: list, mode: 'account' });
    await handOver(userId);
  } catch {
    if (still()) set({ mode: 'failed' });
  }
}

/** Reads again, and tries again what could not be handed over. */
export const refreshWishes = () =>
  inTurn(() => {
    toldFor = undefined;
    return tell();
  });

export type WishOutcome = 'done' | 'full' | 'failed';

/** `orKeep`: a full account list sends the product to the browser's copy instead. */
async function add({ familyId, productId }: WishTarget, orKeep: boolean): Promise<WishOutcome> {
  if (get().mode === 'account') {
    const { userId } = session.state.getState();
    let answer: { product_id?: unknown };
    try {
      answer = (await send('PUT', `/wishes/mine/${encodeURIComponent(productId)}`, undefined, userId)) as { product_id?: unknown };
    } catch (error) {
      if (statusOf(error) !== 409 || !signedIn(userId)) return 'failed';
      if (!orKeep) return 'full';
      writeKept(userId, (held) => [productId, ...held.filter((id) => id !== productId)]);
      set((state) => ({ left: 'noRoom', families: { ...state.families, [productId]: familyId } }));
      return 'done';
    }
    // Another id than the one sent: the family was there already.
    const [held] = strings([answer.product_id]);
    if (signedIn(userId)) set((state) => ({ account: [held!, ...(state.account ?? []).filter((id) => id !== held)], families: { ...state.families, [held!]: familyId } }));
    return 'done';
  }
  const copy = readCopy();
  const ids = copy.ids.filter((id) => id !== productId);
  const { userId } = session.state.getState();
  if (visible({ ...copy, ids }, userId).length >= MAX_WISHES) return 'full';
  if (holder && holder === userId) writeKept(holder, (held) => [productId, ...held.filter((id) => id !== productId)]);
  else writeCopy({ ...copy, ids: [productId, ...ids] });
  set((state) => ({ families: { ...state.families, [productId]: familyId } }));
  return 'done';
}

/** Takes every product of the family off, here and in the account, so none comes back with a later hand-over. */
async function remove(target: WishTarget): Promise<WishOutcome> {
  const gone = ofFamily(get(), target);
  const { userId } = session.state.getState();
  for (const id of gone.filter((id) => get().account?.includes(id))) {
    await send('DELETE', `/wishes/mine/${encodeURIComponent(id)}`, undefined, userId);
    if (!signedIn(userId)) return 'failed';
    set((state) => ({ account: state.account?.filter((other) => other !== id) }));
  }
  const stays = (id: string) => !gone.includes(id);
  const { ids, kept } = readCopy();
  writeCopy({ ids: ids.filter(stays), kept: userId ? { ...kept, [userId]: (kept[userId] ?? []).filter(stays) } : kept });
  // There is room now for what did not fit.
  if (get().mode === 'account' && get().left === 'noRoom') {
    await handOver(userId).catch(() => {
      if (signedIn(userId)) set({ mode: 'failed' });
    });
  }
  return 'done';
}

/**
 * Puts a family on the list or takes it off. The heart turns at once and turns back when it failed.
 * `by` is who asked, empty for a visitor: a user's press does nothing once that user has left, while
 * a visitor's may still go to the account they sign in to. `orKeep` is for putting back what was
 * just taken off.
 */
export async function setWish(target: WishTarget, on: boolean, { by = session.state.getState().userId, orKeep = false } = {}): Promise<WishOutcome | undefined> {
  if (target.familyId in get().pending) return undefined;
  set((state) => ({
    pending: { ...state.pending, [target.familyId]: on },
    families: { ...state.families, ...Object.fromEntries(target.productIds.map((id) => [id, target.familyId])) },
  }));
  try {
    return await inTurn(async () => {
      await tell();
      if (by && !signedIn(by)) return 'failed';
      if (get().mode !== 'browser' && get().mode !== 'account') return 'failed';
      return on ? add(target, orKeep) : remove(target);
    });
  } catch {
    return 'failed';
  } finally {
    set(({ pending: { [target.familyId]: _, ...pending } }) => ({ pending }));
  }
}

/** Keeps the list in step with who is signed in, and learns the families of what is on it. */
export function useWishSync() {
  const { status, userId, renewed } = useAccount();
  useEffect(() => {
    session.start();
    void inTurn(tell);
  }, [status, userId, renewed]);
  const unresolved = useWishes((state) =>
    wishedIds(state)
      .filter((id) => !state.families[id] && !state.unknown[id])
      .join('\n'),
  );
  useEffect(() => {
    // Without an answer the hearts go by the product ids alone.
    if (unresolved) void cardsOf(unresolved.split('\n')).catch(() => undefined);
  }, [unresolved]);
}

/**
 * The points of the signed-in customer (`api/loyalty`), a guest too. An error is never "switched off" or "no points".
 * Kept in memory only.
 */
import { create } from 'zustand';
import { MOVEMENT_KINDS } from '../api/contract/account';
import type { Movement, OrderPoints, PointsLevel, Standing, WaitingPoints } from '../api/contract/account';
import { isAbsent, Refused, send } from './account/api';
import { session, useAccount } from './account/session';
import type { AccountState } from './account/session';
import { fields, present } from './quote';
import type { Page } from './useOrderPages';

export const POINTS_PAGE = '/account/loyalty';
const PAGE_ROWS = 20;

interface State {
  /** The user it is about; empty while nobody is signed in. */
  owner: string;
  /** `null` while the shop has points switched off; undefined until the server has told. */
  standing?: Standing | null;
  loading: boolean;
  /** The last read got no answer; `standing` is then what was known before. */
  failed: boolean;
  /** This server or its key does not have the calls. */
  absent: boolean;
}

const NOBODY: State = { owner: '', standing: undefined, loading: false, failed: false, absent: false };
const useStored = create<State>()(() => NOBODY);

const unreadable = () => new Refused(0);

function whole(value: unknown): number {
  if (!Number.isSafeInteger(value)) throw unreadable();
  return value as number;
}

function day(value: unknown): string {
  if (typeof value !== 'string' || !/^\d{4}-\d{2}-\d{2}/.test(value) || Number.isNaN(Date.parse(value.slice(0, 10)))) throw unreadable();
  return value;
}

function rows(value: unknown): Record<string, unknown>[] {
  if (!Array.isArray(value)) throw unreadable();
  return value.map(fields);
}

function readLevel(item: Record<string, unknown>): PointsLevel {
  const { pl, en } = fields(item.name);
  if (typeof pl !== 'string' || typeof en !== 'string') throw unreadable();
  return { name: { pl, en }, from_points: whole(item.from_points), points_per_100_zl: whole(item.points_per_100_zl) };
}

const readWaiting = (item: Record<string, unknown>): WaitingPoints => ({ points: whole(item.points), ...(present(item.usable_from) && { usable_from: day(item.usable_from) }) });

async function readStanding(as: string): Promise<Standing | null> {
  const { standing } = fields(await send('GET', '/loyalty/mine', undefined, as));
  if (standing === null) return null;
  const said = fields(standing);
  const levels = rows(said.levels).map(readLevel);
  const level = whole(said.level);
  if (!levels[level]) throw unreadable();
  return {
    balance: whole(said.balance),
    waiting: rows(said.waiting).map(readWaiting),
    days_after_delivery: whole(said.days_after_delivery),
    levels,
    level,
    year_points: whole(said.year_points),
    ...(present(said.to_next_level) && { to_next_level: whole(said.to_next_level) }),
  };
}

function readMovement(item: Record<string, unknown>): Movement {
  const { id, order_id: order } = item;
  if (typeof id !== 'string' || id === '') throw unreadable();
  return {
    id,
    at: day(item.at),
    kind: MOVEMENT_KINDS.find((kind) => kind === item.kind) ?? 'other',
    points: whole(item.points),
    ...(typeof order === 'string' && order !== '' && { order_id: order }),
  };
}

export async function readPointsHistory(cursor: string, as: string): Promise<Page<Movement>> {
  const { items, next_cursor: next } = fields(await send('POST', '/loyalty/mine/history', { cursor, limit: PAGE_ROWS }, as));
  if (typeof next !== 'string') throw unreadable();
  return { orders: rows(items).map(readMovement), next };
}

/** `null` tells nothing of why: switched off, not heard of yet, nothing earned, or not this person's order. */
export async function readOrderPoints(orderId: string, as: string): Promise<OrderPoints | null> {
  const { points } = fields(await send('GET', `/loyalty/orders/${encodeURIComponent(orderId)}`, undefined, as));
  if (points === null) return null;
  const said = fields(points);
  if (typeof said.usable !== 'boolean') throw unreadable();
  return {
    points: whole(said.points),
    taken_back: whole(said.taken_back),
    usable: said.usable,
    ...(present(said.usable_from) && { usable_from: day(said.usable_from) }),
    days_after_delivery: whole(said.days_after_delivery),
  };
}

let turn = 0;

export async function loadPoints(): Promise<void> {
  const { owner } = useStored.getState();
  if (owner === '') return;
  const mine = ++turn;
  useStored.setState({ loading: true });
  let told: Partial<State>;
  try {
    told = { standing: await readStanding(owner), failed: false, absent: false };
  } catch (error) {
    told = isAbsent(error) ? { standing: undefined, failed: false, absent: true } : { failed: true };
  }
  if (mine === turn && useStored.getState().owner === owner) useStored.setState({ ...told, loading: false });
}

/** For the menu, which only needs to know whether there is anything to show. */
export function wantPoints() {
  const { standing, loading, absent } = useStored.getState();
  if (!loading && !absent && standing === undefined) void loadPoints();
}

function follow({ status, userId, renewed }: AccountState, before?: AccountState) {
  const { owner, standing, loading } = useStored.getState();
  if (owner !== '' && owner === userId && before?.renewed !== renewed && (loading || standing !== undefined)) void loadPoints();
  else if (status === 'signedIn' && owner !== userId) useStored.setState({ ...NOBODY, owner: userId }, true);
  else if ((status === 'signedOut' || status === 'off') && owner !== '') useStored.setState(NOBODY, true);
}

session.state.subscribe(follow);
follow(session.state.getState());

export function usePoints(): State {
  const { status, userId } = useAccount();
  const stored = useStored();
  return status === 'signedIn' && stored.owner === userId ? stored : NOBODY;
}

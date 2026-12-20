import { create } from 'zustand';
import type { Text } from '../api/contract/catalog';
import { clock } from './clock';

export type SystemId = 'shop' | 'swarog' | 'odoo' | 'stripe';

export interface PlatformEvent {
  id: string;
  at: number;
  name: string;
  plain: Text;
  source: SystemId;
  destination: SystemId;
  path: SystemId[];
  payload?: unknown;
  proposed: boolean;
  ambient?: boolean;
}

export const HOOD_CAP = 80;

interface HoodState {
  events: PlatformEvent[];
  active?: string;
  total: number;
  seenCount: number;
  paused: boolean;
  emit: (event: Omit<PlatformEvent, 'id' | 'at'>) => void;
  select: (id?: string) => void;
  clear: () => void;
  markSeen: () => void;
  setPaused: (paused: boolean) => void;
}

let seq = 0;

export const useHood = create<HoodState>((set, get) => ({
  events: [],
  total: 0,
  seenCount: 0,
  paused: false,
  emit: (event) => {
    const id = `e${++seq}`;
    const { events, active, total } = get();
    const following = active === undefined || active === events[0]?.id;
    const next = [{ ...event, id, at: clock.now() }, ...events].slice(0, HOOD_CAP);
    set({ events: next, total: total + 1, active: !event.ambient || following ? id : active });
  },
  select: (active) => set({ active }),
  clear: () => set((s) => ({ events: [], active: undefined, seenCount: s.total })),
  markSeen: () => set((s) => (s.seenCount === s.total ? s : { seenCount: s.total })),
  setPaused: (paused) => set({ paused }),
}));

export function unseenCount(s: Pick<HoodState, 'total' | 'seenCount' | 'events'>) {
  return Math.min(s.total - s.seenCount, s.events.length);
}

export function emit(event: Omit<PlatformEvent, 'id' | 'at'>) {
  useHood.getState().emit(event);
}

import { create } from 'zustand';
import { persist } from 'zustand/middleware';

interface ListsState {
  wishlist: string[];
  recent: string[];
  compare: string[];
  stockAlerts: string[];
  priceAlerts: string[];
  waitlist: string[];
  toggleWish: (family_id: string) => void;
  seen: (family_id: string) => void;
  toggleCompare: (family_id: string) => { ok: boolean };
  clearCompare: () => void;
  toggleStockAlert: (product_id: string) => void;
  togglePriceAlert: (family_id: string) => void;
  toggleWaitlist: (family_id: string) => void;
  view: 'grid' | 'list';
  searches: string[];
  setView: (view: 'grid' | 'list') => void;
  rememberSearch: (query: string) => void;
  clearSearches: () => void;
  wishAt: (family_id: string, index: number) => void;
}

const toggle = (list: string[], id: string) => (list.includes(id) ? list.filter((x) => x !== id) : [...list, id]);

export const COMPARE_LIMIT = 3;

export const useLists = create<ListsState>()(
  persist(
    (set, get) => ({
      wishlist: ['santoku-165', 'candle-holder'],
      recent: [],
      compare: [],
      stockAlerts: [],
      priceAlerts: ['axe-splitting'],
      waitlist: [],
      toggleWish: (id) => set({ wishlist: toggle(get().wishlist, id) }),
      seen: (id) => set({ recent: [id, ...get().recent.filter((x) => x !== id)].slice(0, 8) }),
      toggleCompare: (id) => {
        const list = get().compare;
        if (!list.includes(id) && list.length >= COMPARE_LIMIT) return { ok: false };
        set({ compare: toggle(list, id) });
        return { ok: true };
      },
      clearCompare: () => set({ compare: [] }),
      toggleStockAlert: (id) => set({ stockAlerts: toggle(get().stockAlerts, id) }),
      togglePriceAlert: (id) => set({ priceAlerts: toggle(get().priceAlerts, id) }),
      toggleWaitlist: (id) => set({ waitlist: toggle(get().waitlist, id) }),
      view: 'grid',
      searches: [],
      setView: (view) => set({ view }),
      rememberSearch: (query) => {
        const q = query.trim();
        if (!q) return;
        set({ searches: [q, ...get().searches.filter((x) => x.toLowerCase() !== q.toLowerCase())].slice(0, 6) });
      },
      clearSearches: () => set({ searches: [] }),
      wishAt: (id, index) => {
        const list = get().wishlist.filter((x) => x !== id);
        set({ wishlist: [...list.slice(0, index), id, ...list.slice(index)] });
      },
    }),
    { name: 'kovan-lists' },
  ),
);

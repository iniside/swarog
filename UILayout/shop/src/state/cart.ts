import { create } from 'zustand';
import { persist } from 'zustand/middleware';
import { findVariantSync } from '../api/catalog';
import { services } from '../api/mock/seed/catalog';

export interface CartItem {
  product_id: string;
  quantity: number;
  engraving?: string;
  gift_wrap?: boolean;
  bundle?: { id: string; percent: number };
}

interface CartState {
  items: CartItem[];
  saved: CartItem[];
  promo?: string;
  gift: boolean;
  giftMessage?: string;
  giftDate?: string;
  giftCard?: string;
  add: (product_id: string, quantity?: number, extra?: Pick<CartItem, 'engraving' | 'gift_wrap'>) => { ok: boolean; reason?: 'stock' | 'source' };
  setQuantity: (product_id: string, quantity: number) => void;
  remove: (product_id: string) => void;
  saveForLater: (product_id: string) => void;
  restore: (product_id: string) => void;
  setPromo: (code?: string) => void;
  setGift: (gift: boolean) => void;
  setGiftDetails: (details: { giftMessage?: string; giftDate?: string }) => void;
  setGiftCard: (code?: string) => void;
  replace: (items: CartItem[]) => void;
  clear: () => void;
  insertAt: (item: CartItem, index: number) => void;
  setLineWrap: (product_id: string, gift_wrap: boolean) => void;
  wrapAll: (gift_wrap: boolean) => void;
  saveItem: (item: CartItem) => void;
  setBundle: (product_id: string, bundle?: CartItem['bundle']) => void;
}

export const promoCodes: Record<string, number> = { KUZNIA10: 10, FIRE15: 15 };
export const giftCardBalances: Record<string, number> = { 'KOVAN-GIFT-200': 20000, 'KOVAN-GIFT-50': 5000 };
export const FREE_SHIPPING_FROM = 40000;

export const useCart = create<CartState>()(
  persist(
    (set, get) => ({
      items: [],
      saved: [],
      gift: false,
      add: (product_id, quantity = 1, extra) => {
        const found = findVariantSync(product_id);
        if (!found) return { ok: false };
        const items = get().items;
        const first = items[0] ? findVariantSync(items[0].product_id) : undefined;
        if (first && first.family.source !== found.family.source) return { ok: false, reason: 'source' };
        const current = items.find((i) => i.product_id === product_id);
        const wanted = (current?.quantity ?? 0) + quantity;
        if (wanted > found.variant.stock) return { ok: false, reason: 'stock' };
        set({
          items: current
            ? items.map((i) => (i.product_id === product_id ? { ...i, ...extra, quantity: wanted } : i))
            : [...items, { product_id, quantity, ...extra }],
        });
        return { ok: true };
      },
      setQuantity: (product_id, quantity) =>
        set({ items: get().items.map((i) => (i.product_id === product_id ? { ...i, quantity: Math.max(1, quantity) } : i)) }),
      remove: (product_id) => set({ items: get().items.filter((i) => i.product_id !== product_id) }),
      saveForLater: (product_id) => {
        const item = get().items.find((i) => i.product_id === product_id);
        if (!item) return;
        set({ items: get().items.filter((i) => i.product_id !== product_id), saved: [...get().saved, item] });
      },
      restore: (product_id) => {
        const item = get().saved.find((i) => i.product_id === product_id);
        if (!item) return;
        set({ saved: get().saved.filter((i) => i.product_id !== product_id), items: [...get().items, item] });
      },
      setPromo: (promo) => set({ promo }),
      setGift: (gift) => set({ gift }),
      setGiftDetails: (details) => set(details),
      setGiftCard: (giftCard) => set({ giftCard }),
      replace: (items) => set({ items }),
      clear: () => set({ items: [], promo: undefined, gift: false, giftMessage: undefined, giftDate: undefined, giftCard: undefined }),
      insertAt: (item, index) => {
        const items = get().items.filter((i) => i.product_id !== item.product_id);
        set({ items: [...items.slice(0, index), item, ...items.slice(index)] });
      },
      setLineWrap: (product_id, gift_wrap) => set({ items: get().items.map((i) => (i.product_id === product_id ? { ...i, gift_wrap } : i)) }),
      wrapAll: (gift_wrap) => set({ items: get().items.map((i) => ({ ...i, gift_wrap })) }),
      saveItem: (item) => set({ saved: [...get().saved.filter((i) => i.product_id !== item.product_id), item] }),
      setBundle: (product_id, bundle) => set({ items: get().items.map((i) => (i.product_id === product_id ? { ...i, bundle } : i)) }),
    }),
    { name: 'kovan-cart' },
  ),
);

export interface Quote {
  lines_total: number;
  adjustments: { code: string; amount: number }[];
  delivery: number;
  amount_due: number;
  count: number;
}

export function quote(items: CartItem[], promo: string | undefined, delivery = 0, b2b = false, giftCard?: string): Quote {
  let lines_total = 0;
  let extras = 0;
  let count = 0;
  let bundled = 0;
  for (const item of items) {
    const found = findVariantSync(item.product_id);
    if (!found) continue;
    const unit = b2b ? Math.round(found.variant.price * 0.88) : found.variant.price;
    lines_total += unit * item.quantity;
    count += item.quantity;
    if (item.engraving) extras += services.engraving.price;
    if (item.gift_wrap) extras += services.gift_wrap.price;
    if (item.bundle) bundled += Math.round((unit * item.quantity * item.bundle.percent) / 100);
  }
  const adjustments: Quote['adjustments'] = [];
  if (extras > 0) adjustments.push({ code: 'services', amount: extras });
  if (bundled > 0) adjustments.push({ code: 'bundle', amount: -bundled });
  const percent = promo ? promoCodes[promo.toUpperCase()] : undefined;
  if (percent) adjustments.push({ code: 'promo', amount: -Math.round((lines_total * percent) / 100) });
  const before = lines_total + delivery + adjustments.reduce((s, a) => s + a.amount, 0);
  const balance = giftCard ? giftCardBalances[giftCard.toUpperCase()] : undefined;
  if (balance) adjustments.push({ code: 'gift_card', amount: -Math.min(balance, before) });
  const amount_due = lines_total + delivery + adjustments.reduce((s, a) => s + a.amount, 0);
  return { lines_total, adjustments, delivery, amount_due, count };
}

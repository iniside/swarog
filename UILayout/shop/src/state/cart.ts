import { create } from 'zustand';
import { persist } from 'zustand/middleware';
import { bundleAdjustment, findVariantSync } from '../api/catalog';
import { pieceGross } from '../features/b2b/pricing';
import { services } from '../api/mock/seed/catalog';

export interface CartItem {
  product_id: string;
  quantity: number;
  engraving?: string;
  gift_wrap?: boolean;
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
    }),
    { name: 'kovan-cart' },
  ),
);

export interface Quote {
  lines_total: number;
  adjustments: { code: string; amount: number }[];
  delivery: number;
  /** What the order costs, gift card or not. */
  amount_due: number;
  /** What the gift card pays of `amount_due`: a means of payment, not a discount. */
  gift_card: number;
  count: number;
}

export function quote(items: CartItem[], promo: string | undefined, delivery = 0, b2b = false, giftCard?: string): Quote {
  let lines_total = 0;
  let extras = 0;
  let count = 0;
  const unitOf = (price: number, quantity: number) => (b2b ? pieceGross(price, quantity) : price);
  for (const item of items) {
    const found = findVariantSync(item.product_id);
    if (!found) continue;
    lines_total += unitOf(found.variant.price, item.quantity) * item.quantity;
    count += item.quantity;
    if (item.engraving) extras += services.engraving.price * item.quantity;
    if (item.gift_wrap) extras += services.gift_wrap.price * item.quantity;
  }
  const adjustments: Quote['adjustments'] = [];
  if (extras > 0) adjustments.push({ code: 'services', amount: extras });
  const bundled = bundleAdjustment(items, (id) => unitOf(findVariantSync(id)?.variant.price ?? 0, items.find((item) => item.product_id === id)?.quantity ?? 1)).reduce((sum, one) => sum + one.amount, 0);
  if (bundled < 0) adjustments.push({ code: 'bundle', amount: bundled });
  const percent = promo ? promoCodes[promo.toUpperCase()] : undefined;
  if (percent) adjustments.push({ code: 'promo', amount: -Math.round((lines_total * percent) / 100) });
  const amount_due = lines_total + delivery + adjustments.reduce((s, a) => s + a.amount, 0);
  const balance = giftCard ? (giftCardBalances[giftCard.toUpperCase()] ?? 0) : 0;
  return { lines_total, adjustments, delivery, amount_due, gift_card: Math.min(balance, amount_due), count };
}

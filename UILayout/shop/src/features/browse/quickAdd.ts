import { create } from 'zustand';
import { useToast } from '@kovan/ds/components/Overlay';
import { findVariantSync } from '../../api/catalog';
import { useT, useText } from '../../i18n';
import { browseText } from '../../i18n/browse';
import { useCart } from '../../state/cart';
import { emit } from '../../state/hood';

interface RefusalState {
  product_id?: string;
  refuse: (product_id?: string) => void;
}

export const useSourceRefusal = create<RefusalState>((set) => ({
  refuse: (product_id) => set({ product_id }),
}));

export function useQuickAdd() {
  const { t, pick } = useT();
  const text = useText(browseText);
  const toast = useToast();
  return (product_id: string, quantity = 1, onAdded?: () => void) => {
    const found = findVariantSync(product_id);
    if (!found) return false;
    const cart = useCart.getState();
    const before = cart.items.find((i) => i.product_id === product_id)?.quantity ?? 0;
    const result = cart.add(product_id, quantity);
    const name = pick(found.family.name);
    if (!result.ok && result.reason === 'source') {
      useSourceRefusal.getState().refuse(product_id);
      emit({ name: 'cart.source_refused', plain: { en: 'The cart kept one supplier source per order', pl: 'Koszyk pilnuje jednego źródła dostawy na zamówienie' }, source: 'shop', destination: 'shop', path: ['shop'], payload: { product_id, source: found.family.source }, proposed: false });
      toast({
        tone: 'info',
        title: text.quick.sourceTitle,
        body: text.quick.sourceBodyShort,
        actionLabel: text.quick.saveForLater,
        onAction: () => {
          useCart.getState().saveItem({ product_id, quantity });
          useSourceRefusal.getState().refuse(undefined);
          toast({ tone: 'success', title: text.quick.savedForLater });
        },
      });
      return false;
    }
    if (!result.ok) {
      toast({ tone: 'warning', title: t.product.refusal(found.variant.stock) });
      return false;
    }
    emit({ name: 'cart.line_added', plain: { en: 'The shop checked live stock and added the piece', pl: 'Sklep sprawdził stan na żywo i dodał przedmiot' }, source: 'shop', destination: 'odoo', path: ['shop', 'swarog', 'odoo'], payload: { product_id, quantity, stock: found.variant.stock }, proposed: false });
    toast({
      tone: 'success',
      title: text.quick.added,
      body: `${name} × ${quantity}`,
      actionLabel: text.quick.undo,
      onAction: () => (before > 0 ? useCart.getState().setQuantity(product_id, before) : useCart.getState().remove(product_id)),
    });
    onAdded?.();
    return true;
  };
}

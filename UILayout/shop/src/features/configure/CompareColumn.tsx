import type { ReactNode } from 'react';
import { Link } from 'react-router';
import { Button } from '@kovan/ds/components/Button';
import type { CompareRow } from '@kovan/ds/components/Configure';
import { Rating } from '@kovan/ds/components/Feedback';
import { useToast } from '@kovan/ds/components/Overlay';
import { HoodMarker } from '@kovan/ds/components/Platform';
import { ImageSlot, Price, StockIndicator } from '@kovan/ds/components/Product';
import { minPrice, totalStock } from '../../lib/family';
import type { Family } from '../../api/contract/catalog';
import { usePrice } from '../price';
import { useStock } from '../stock';
import { useT, useText } from '../../i18n';
import { compareText } from '../../i18n/configure';
import { useCart } from '../../state/cart';
import { emit } from '../../state/hood';
import { useLists } from '../../state/lists';
import { useSettings } from '../../state/settings';

export function CompareHeader({ family }: { family: Family }) {
  const { t, pick } = useT();
  const k = useText(compareText);
  const hood = useSettings((s) => s.hood);
  const toast = useToast();
  const cart = useCart();
  const toggleCompare = useLists((s) => s.toggleCompare);
  const priceOf = usePrice();
  const stockOf = useStock();
  const variant = family.variants.find((v) => v.stock > 0) ?? family.variants[0]!;
  const price = priceOf(minPrice(family));
  const stock = stockOf(totalStock(family));
  const name = pick(family.name);

  const add = () => {
    const inCart = cart.items.find((i) => i.product_id === variant.product_id)?.quantity ?? 0;
    const result = cart.add(variant.product_id, 1);
    if (!result.ok) {
      toast({ tone: 'warning', title: result.reason === 'source' ? t.product.sourceConflict : t.product.refusal(variant.stock) });
      return;
    }
    emit({ name: 'store.get_product', plain: { en: 'The shop checked stock and price', pl: 'Sklep sprawdził stan i cenę' }, source: 'shop', destination: 'swarog', path: ['shop', 'swarog', 'odoo'], payload: { product_id: variant.product_id, stock: variant.stock }, proposed: false });
    toast({
      tone: 'success',
      title: t.product.added,
      body: `${name} × 1`,
      actionLabel: t.product.undo,
      onAction: () => (inCart > 0 ? cart.setQuantity(variant.product_id, inCart) : cart.remove(variant.product_id)),
    });
  };

  return (
    <div className="flex min-w-40 flex-col gap-3">
      <Link to={`/product/${family.id}`} className="focus-ring flex flex-col gap-2 rounded-skin" aria-label={`${k.view}: ${name}`}>
        <ImageSlot shape={family.shape} alt="" ratio="square" className="w-full max-w-48" />
        <span className="type-title">{name}</span>
      </Link>
      <Price {...price} />
      <HoodMarker on={hood} label="erp.stock">
        <StockIndicator tone={stock.tone} label={stock.label} />
      </HoodMarker>
      <Rating value={family.rating} count={family.review_count} label={t.product.reviewsOf(family.rating, family.review_count)} />
      <div className="flex flex-wrap gap-2">
        <Button size="sm" onClick={add} disabled={variant.stock === 0}>
          {variant.stock === 0 ? t.product.out : t.product.add}
        </Button>
        <Button size="sm" variant="ghost" aria-label={k.remove(name)} onClick={() => toggleCompare(family.id)}>
          {k.removeShort}
        </Button>
      </div>
    </div>
  );
}

export function useCompareRows(families: Family[]): CompareRow[] {
  const { t, pick, money, unit, net, b2b } = useT();
  const k = useText(compareText);
  const stockOf = useStock();
  const row = (key: string, label: string, values: string[], cells?: ReactNode[]): CompareRow => ({
    key,
    label,
    cells: cells ?? values,
    differs: new Set(values).size > 1,
  });
  const priceText = (f: Family) => {
    const gross = unit(minPrice(f));
    const value = b2b ? t.product.net(money(net(gross, f.vat_rate))) : money(gross);
    return f.variants.length > 1 ? `${t.product.from} ${value}` : value;
  };
  const labels: { key: string; label: string }[] = [];
  for (const f of families) {
    for (const s of f.specs) if (!labels.some((l) => l.key === s.label.en)) labels.push({ key: s.label.en, label: pick(s.label) });
  }
  return [
    row('price', k.rowPrice, families.map(priceText)),
    row('stock', k.rowStock, families.map((f) => stockOf(totalStock(f)).label)),
    row('rating', k.rowRating, families.map((f) => `${f.rating.toFixed(1)} / 5 (${f.review_count})`)),
    row('source', k.rowSource, families.map((f) => (f.source === 'partner' ? k.partner : k.own))),
    row('options', k.rowOptions, families.map((f) => k.optionsCount(f.variants.length))),
    row('engraving', k.rowEngraving, families.map((f) => (f.engravable ? k.yes : k.no))),
    ...labels.map(({ key, label }) =>
      row(
        `spec-${key}`,
        label,
        families.map((f) => {
          const spec = f.specs.find((s) => s.label.en === key);
          return spec ? pick(spec.value) : k.none;
        }),
      ),
    ),
  ];
}

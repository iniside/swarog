import type { PriceLine } from '@kovan/ds/components/Configure';
import type { Family, Variant } from '../../api/contract/catalog';
import { services } from '../../api/mock/seed/catalog';
import { configureText } from '../../i18n/configure';
import { useT, useText } from '../../i18n';

export const ENGRAVING_MAX = 18;

export function optionOf(family: Family, variant: Variant, axisId: string) {
  return family.axes.find((a) => a.id === axisId)?.options.find((o) => o.value === variant.options[axisId]);
}

export function useConfiguredPrice(family: Family, variant: Variant, engraving: string, quantity: number) {
  const { t, pick, money, unit, net, b2b } = useT();
  const c = useText(configureText);
  const shown = (gross: number) => (b2b ? net(unit(gross), family.vat_rate) : unit(gross));
  const signed = (gross: number) => {
    if (gross === 0) return c.included;
    const value = shown(Math.abs(gross));
    return `${gross > 0 ? '+' : '−'}${money(value)}`;
  };
  const deltas = family.axes.map((axis) => ({ axis, option: optionOf(family, variant, axis.id) }));
  const deltaSum = deltas.reduce((sum, d) => sum + (d.option?.price_delta ?? 0), 0);
  const base = variant.price - deltaSum;
  const engravingPrice = engraving ? services.engraving.price : 0;
  const unitGross = variant.price + engravingPrice;
  const lines: PriceLine[] = [
    { key: 'base', label: c.base, detail: c.baseDetail, amount: money(shown(base)) },
    ...deltas.map(({ axis, option }) => ({
      key: axis.id,
      label: pick(axis.label),
      detail: option ? pick(option.label) : undefined,
      amount: signed(option?.price_delta ?? 0),
    })),
  ];
  if (family.engravable) {
    lines.push({
      key: 'engraving',
      label: c.engravingLine,
      detail: engraving ? c.engravingDetail(engraving) : undefined,
      amount: engraving ? `+${money(shown(engravingPrice))}` : money(0),
    });
  }
  const totalGross = unitGross * quantity;
  return {
    lines,
    totalLabel: c.totalFor(quantity),
    total: b2b ? t.product.net(money(shown(totalGross))) : money(shown(totalGross)),
    secondary: b2b ? t.product.gross(money(unit(totalGross))) : undefined,
    footnote: b2b ? `${c.netNote} ${c.b2bNote}` : undefined,
    unitGross,
  };
}

import { useT } from '../i18n';

export function useStock() {
  const { t } = useT();
  return (stock: number) =>
    stock === 0
      ? { tone: 'danger' as const, label: t.product.out }
      : stock <= 3
        ? { tone: 'warning' as const, label: t.product.low(stock) }
        : { tone: 'success' as const, label: t.product.inStock };
}

export function usePrice() {
  const { t, money, unit, net, b2b } = useT();
  return (gross: number, was?: number, lowest?: number) => {
    const price = unit(gross);
    return {
      amount: b2b ? t.product.net(money(net(price))) : money(price),
      secondary: b2b ? t.product.gross(money(price)) : undefined,
      was: was ? money(unit(was)) : undefined,
      lowest30: lowest ? t.product.lowest(money(unit(lowest))) : undefined,
    };
  };
}

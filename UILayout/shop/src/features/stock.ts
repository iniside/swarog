import { useI18n } from '../i18n/core';

export function useStock() {
  const { t } = useI18n();
  return (stock: number) =>
    stock === 0
      ? { tone: 'danger' as const, label: t.product.out }
      : stock <= 3
        ? { tone: 'warning' as const, label: t.product.low(stock) }
        : { tone: 'success' as const, label: t.product.inStock };
}

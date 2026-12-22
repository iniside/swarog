import { useT } from '../i18n';
import { percentOff } from '../lib/reduction';

export function usePrice() {
  const { t, money, unit, net, b2b } = useT();
  const shown = (price: number) => (b2b ? t.product.net(money(net(price))) : money(price));
  return (gross: number, lowest?: number) => {
    const price = unit(gross);
    return {
      amount: shown(price),
      secondary: b2b ? t.product.gross(money(price)) : undefined,
      reduction: percentOff(gross, lowest) === undefined ? undefined : { lowest: shown(unit(lowest!)), label: t.product.lowestBefore, current: t.product.priceNow },
    };
  };
}

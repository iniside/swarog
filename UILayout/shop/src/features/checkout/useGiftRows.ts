import type { SummaryRow } from '@kovan/ds/components/Commerce';
import { useT, useText } from '../../i18n';
import { cartMoreText } from '../../i18n/cartMore';

/** How a total is paid with a gift card, for the rows under it: the card changes neither the price nor the VAT. */
export function useGiftRows() {
  const { money } = useT();
  const more = useText(cartMoreText);
  return (total: number, card = 0): SummaryRow[] | undefined =>
    card > 0
      ? [
          { label: more.fromGiftCard, value: money(-card) },
          { label: more.leftToPay, value: money(total - card) },
        ]
      : undefined;
}

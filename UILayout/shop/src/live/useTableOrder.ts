/** The quantities typed into the price table, those of rows it does not show now too, and what became of the last adding. */
import { useState } from 'react';
import type { CompanyPrice } from './companyPrices';
import { addRows } from './priceTable';
import type { Chosen, PriceRow, RefusedRow } from './priceTable';
import { usePictures } from './usePictures';

/** By product id. */
type Quantities = ReadonlyMap<string, Chosen>;

export function useTableOrder() {
  const [chosen, setChosen] = useState<Quantities>(new Map());
  const [outcome, setOutcome] = useState<{ added: number; refused: RefusedRow[] }>();
  const pictures = usePictures();
  return {
    chosen,
    outcome,
    type(row: PriceRow, typed: string) {
      // What was found by its code comes without one.
      if (row.item.image === undefined) void pictures.read([row.productId]);
      setChosen((now) => {
        const next = new Map(now);
        if (typed.trim() === '') next.delete(row.productId);
        else next.set(row.productId, { row, typed });
        return next;
      });
    },
    clear() {
      setChosen(new Map());
      setOutcome(undefined);
    },
    /** `rows` are those shown now: they know more than what was typed over earlier. */
    add(rows: PriceRow[], prices: ReadonlyMap<string, CompanyPrice | undefined>) {
      const shown = new Map(rows.map((row) => [row.productId, row]));
      const { added, refused } = addRows(
        [...chosen.values()].map(({ row, typed }) => ({ row: shown.get(row.productId) ?? row, typed })),
        prices,
        pictures.of,
      );
      setChosen(new Map(refused.map(({ row, typed }) => [row.productId, { row, typed }])));
      setOutcome({ added: added.length, refused });
    },
    /** Why the quantity as it stands was refused; nothing once it is changed. */
    whyOf(productId: string) {
      const refusal = outcome?.refused.find(({ row }) => row.productId === productId);
      return refusal && chosen.get(productId)?.typed === refusal.typed ? refusal.why : undefined;
    },
  };
}

export type TableOrder = ReturnType<typeof useTableOrder>;

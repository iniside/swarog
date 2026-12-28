/** The prices of a company for the products a page shows, asked in parts. */
import { useEffect, useRef, useState } from 'react';
import { companyPrices, MAX_PRICED_PRODUCTS, problemOf } from './companyPrices';
import type { CompanyPrice, CompanyProblem } from './companyPrices';

/**
 * Asks for what is not known yet, one part after another, until all is known or a part fails. After a failure only
 * products that were not wanted then are asked for, until `again`. The page gives the component another key for
 * another company or user, so an answer never meets the prices of someone else.
 */
export function useCompanyPrices(companyId: string, as: string, productIds: string[]) {
  /** Without a price: the shop answered none for the product. */
  const [known, setKnown] = useState<ReadonlyMap<string, CompanyPrice | undefined>>(new Map());
  /** The products left without an answer, and why. */
  const [failed, setFailed] = useState<ReadonlyMap<string, CompanyProblem>>(new Map());
  const asking = useRef(false);
  const turn = useRef(0);
  const wanted = [...new Set(productIds)].filter((id) => !known.has(id) && !failed.has(id));
  const missing = wanted.slice(0, MAX_PRICED_PRODUCTS);
  const next = missing.join();
  const problem = productIds.map((id) => failed.get(id)).find(Boolean);

  useEffect(
    () => () => {
      turn.current += 1;
      asking.current = false;
    },
    [],
  );
  useEffect(() => {
    if (next === '' || asking.current) return;
    const mine = turn.current;
    asking.current = true;
    companyPrices(companyId, missing, as).then(
      (prices) => {
        if (turn.current !== mine) return;
        asking.current = false;
        setKnown((now) => new Map([...now, ...missing.map((id) => [id, prices.get(id)] as const)]));
      },
      (error: unknown) => {
        if (turn.current !== mine) return;
        asking.current = false;
        const why = problemOf(error);
        setFailed((now) => new Map([...now, ...wanted.map((id) => [id, why] as const)]));
      },
    );
  }, [known, next, failed]);

  return {
    known,
    problem,
    loading: next !== '',
    /** Whether its price is still to come. */
    awaits: (id: string) => !known.has(id) && !failed.has(id),
    again: () => setFailed(new Map()),
  };
}

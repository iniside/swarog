/** The prices of a company for the products a page shows, asked in parts. */
import { useEffect, useRef, useState } from 'react';
import { companyPrices, MAX_PRICED_PRODUCTS, problemOf } from './companyPrices';
import type { CompanyPrice, CompanyProblem } from './companyPrices';

/**
 * Asks for what is not known yet, one part after another, until all is known or a part fails. The page gives the
 * component another key for another company or user, so an answer never meets the prices of someone else.
 */
export function useCompanyPrices(companyId: string, as: string, productIds: string[]) {
  /** Without a price: the shop answered none for the product. */
  const [known, setKnown] = useState<ReadonlyMap<string, CompanyPrice | undefined>>(new Map());
  const [problem, setProblem] = useState<CompanyProblem>();
  const asking = useRef(false);
  const turn = useRef(0);
  const missing = [...new Set(productIds)].filter((id) => !known.has(id)).slice(0, MAX_PRICED_PRODUCTS);
  const next = missing.join();

  useEffect(
    () => () => {
      turn.current += 1;
      asking.current = false;
    },
    [],
  );
  useEffect(() => {
    if (next === '' || problem || asking.current) return;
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
        setProblem(problemOf(error));
      },
    );
  }, [known, next, problem]);

  return { known, problem, loading: next !== '' && !problem, again: () => setProblem(undefined) };
}

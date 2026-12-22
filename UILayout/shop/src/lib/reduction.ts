/**
 * The whole percentage of a price reduction, or undefined when there is no reduction to announce.
 * `lowest` is the lowest price of the 30 days before it, in the minor units of `price`; the
 * percentage counts from it and is rounded down, so it can be 0 (Directive 98/6/EC art. 6a).
 */
export function percentOff(price: number, lowest: number | undefined): number | undefined {
  if (lowest === undefined || lowest <= price) return undefined;
  return Math.floor(((lowest - price) * 100) / lowest);
}

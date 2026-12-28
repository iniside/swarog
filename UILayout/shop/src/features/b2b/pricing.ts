import { COMPANY_DISCOUNT, COMPANY_VAT, companyNet } from '../../api/b2b';

export const QUANTITY_BREAKS = [
  { min: 10, percent: 5 },
  { min: 25, percent: 8 },
];

export const listNet = (gross: number) => Math.round(gross / (1 + COMPANY_VAT / 100));
export const yourNet = (gross: number) => companyNet(gross);
export const yourGross = (gross: number) => Math.round((gross * (100 - COMPANY_DISCOUNT)) / 100);
const withBreak = (amount: number, percent: number) => Math.round((amount * (100 - percent)) / 100);
/** The break that this many pieces of one variant reach. */
export const breakFor = (quantity: number) => [...QUANTITY_BREAKS].reverse().find((b) => quantity >= b.min);
const reached = (amount: number, quantity: number) => withBreak(amount, breakFor(quantity)?.percent ?? 0);
/** What a company pays for one of `quantity` pieces: the catalogue, the cart and the order count the same. */
export const pieceNet = (gross: number, quantity: number) => reached(yourNet(gross), quantity);
export const pieceGross = (gross: number, quantity: number) => reached(yourGross(gross), quantity);
export const vatOf = (net: number) => Math.round((net * COMPANY_VAT) / 100);

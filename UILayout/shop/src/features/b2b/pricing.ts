import { COMPANY_DISCOUNT, COMPANY_VAT, companyNet } from '../../api/b2b';

export const QUANTITY_BREAKS = [
  { min: 10, percent: 5 },
  { min: 25, percent: 8 },
];

export const listNet = (gross: number) => Math.round(gross / (1 + COMPANY_VAT / 100));
export const yourNet = (gross: number) => companyNet(gross);
export const yourGross = (gross: number) => Math.round((gross * (100 - COMPANY_DISCOUNT)) / 100);
export const withBreak = (amount: number, percent: number) => Math.round((amount * (100 - percent)) / 100);
export const vatOf = (net: number) => Math.round((net * COMPANY_VAT) / 100);

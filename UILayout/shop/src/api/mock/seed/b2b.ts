import type { Approval, Company, CompanyUser, Invoice, InvoiceLine } from '../../contract/b2b';
import type { Text } from '../../contract/catalog';
import { families } from './catalog';

const t = (en: string, pl: string): Text => ({ en, pl });
const DAY = 24 * 60 * 60 * 1000;
const base = Date.now();
const ago = (days: number) => base - days * DAY;

export const COMPANY_DISCOUNT = 12;
export const COMPANY_VAT = 23;

export function companyNet(gross: number): number {
  return Math.round((gross * (100 - COMPANY_DISCOUNT)) / 100 / (1 + COMPANY_VAT / 100));
}

function find(product_id: string) {
  for (const family of families) {
    const variant = family.variants.find((v) => v.product_id === product_id);
    if (variant) return { family, variant };
  }
  throw new Error(`Seed refers to unknown product ${product_id}`);
}

function line(product_id: string, quantity: number): InvoiceLine {
  const { family, variant } = find(product_id);
  return { product_id, name: family.name, quantity, unit_net: companyNet(variant.price), vat_rate: family.vat_rate };
}

export const company: Company = {
  id: 'co-bistro',
  name: 'Bistro Ogień',
  legal_form: 'sp. z o.o.',
  nip: '525-284-19-07',
  regon: '384712096',
  addresses: [
    { label: t('Registered office', 'Siedziba'), lines: ['ul. Mostowa 14', '61-854 Poznań'] },
    { label: t('Delivery: kitchen', 'Dostawa: kuchnia'), lines: ['ul. Garbary 48, wejście od podwórza', '61-758 Poznań'] },
    { label: t('Invoices by email', 'Faktury e-mailem'), lines: ['faktury@bistro-ogien.example'] },
  ],
  payment_terms_days: 14,
  credit_limit: 2000000,
  discount_percent: COMPANY_DISCOUNT,
  price_list: t('Gastronomy 2026, 12% off list price', 'Gastronomia 2026, 12% od ceny katalogowej'),
  account_manager: { name: 'Jadwiga Kmieć', role: t('Business accounts, KOVAN forge', 'Klienci biznesowi, kuźnia KOVAN'), phone: '+48 61 220 41 18', email: 'firmy@kovan.example' },
  recent_orders: [
    { id: 'o-2002', number: 'KV-2002', placed_at: ago(4), placed_by: 'Marek Nowak', total_net: 418600, state: t('Paid, being packed', 'Opłacone, w pakowaniu') },
    { id: 'o-2001', number: 'KV-2001', placed_at: ago(40), placed_by: 'Katarzyna Lis', total_net: 286400, state: t('Delivered', 'Dostarczone') },
  ],
};

export const users: CompanyUser[] = [
  { id: 'c-marek', name: 'Marek Nowak', email: 'marek.nowak@bistro-ogien.example', role: 'manager', status: 'active', last_active: ago(0) },
  { id: 'c-kasia', name: 'Katarzyna Lis', email: 'katarzyna.lis@bistro-ogien.example', role: 'buyer', status: 'active', spending_limit: 300000, last_active: ago(1) },
  { id: 'c-tomasz', name: 'Tomasz Wrona', email: 'tomasz.wrona@bistro-ogien.example', role: 'buyer', status: 'active', spending_limit: 150000, last_active: ago(3) },
  { id: 'c-agnieszka', name: 'Agnieszka Duda', email: 'ksiegowosc@bistro-ogien.example', role: 'accountant', status: 'active', last_active: ago(6) },
  { id: 'c-pawel', name: 'Paweł Zieliński', email: 'pawel.zielinski@bistro-ogien.example', role: 'buyer', status: 'invited', spending_limit: 200000 },
];

export const invoices: Invoice[] = [
  { id: 'inv-0412', number: 'FV/2026/12/0412', issued_at: ago(3), sold_at: ago(4), due_at: ago(3) + 14 * DAY, order_id: 'o-2002', order_number: 'KV-2002', lines: [line('chef-210-oak-satin', 4), line('santoku-165-oak', 2), line('care-oil-100', 6)] },
  { id: 'inv-0388', number: 'FV/2026/12/0388', issued_at: ago(10), sold_at: ago(10), due_at: ago(10) + 14 * DAY, order_number: 'KV-1987', lines: [line('pan-carbon-28', 6), line('pan-crepe', 2)] },
  { id: 'inv-0351', number: 'FV/2026/11/0351', issued_at: ago(24), sold_at: ago(25), due_at: ago(24) + 14 * DAY, order_number: 'KV-1962', lines: [line('cleaver-180-walnut', 2), line('hook-rail-60', 3)] },
  { id: 'inv-0322', number: 'FV/2026/11/0322', issued_at: ago(30), sold_at: ago(30), due_at: ago(30) + 14 * DAY, order_number: 'KV-1948', lines: [line('sharpening', 12)] },
  { id: 'inv-0297', number: 'FV/2026/11/0297', issued_at: ago(38), sold_at: ago(40), due_at: ago(38) + 14 * DAY, paid_at: ago(27), order_id: 'o-2001', order_number: 'KV-2001', lines: [line('chef-210-walnut-satin', 3), line('paring-90-ash', 4)] },
  { id: 'inv-0254', number: 'FV/2026/10/0254', issued_at: ago(55), sold_at: ago(55), due_at: ago(55) + 14 * DAY, paid_at: ago(44), order_number: 'KV-1890', lines: [line('pan-carbon-32', 4), line('pan-fire', 1)] },
  { id: 'inv-0219', number: 'FV/2026/10/0219', issued_at: ago(68), sold_at: ago(69), due_at: ago(68) + 14 * DAY, paid_at: ago(60), order_number: 'KV-1855', lines: [line('bread-240-oak', 2), line('care-oil-50', 10)] },
  { id: 'inv-0177', number: 'FV/2026/09/0177', issued_at: ago(90), sold_at: ago(91), due_at: ago(90) + 14 * DAY, paid_at: ago(78), order_number: 'KV-1801', lines: [line('chef-210-oak-forge', 6), line('candle-holder', 8)] },
];

function request(product_id: string, quantity: number) {
  return { product_id, quantity, unit_net: companyNet(find(product_id).variant.price) };
}

export const approvals: Approval[] = [
  { id: 'ap-301', buyer_id: 'c-kasia', created_at: ago(0) - 2 * 60 * 60 * 1000, lines: [request('chef-210-walnut-satin', 6)], note: t('Knives for the second line, we open the grill station in January.', 'Noże na drugą linię, w styczniu otwieramy stanowisko grillowe.'), status: 'pending' },
  { id: 'ap-302', buyer_id: 'c-tomasz', created_at: ago(1), lines: [request('pan-carbon-32', 4), request('pan-fire', 2)], note: t('The old pans warped. Two fire skillets are for the summer garden.', 'Stare patelnie się wypaczyły. Dwie ogniskowe na letni ogródek.'), status: 'pending' },
  { id: 'ap-303', buyer_id: 'c-kasia', created_at: ago(2), lines: [request('cleaver-180-walnut', 6), request('care-oil-100', 10)], status: 'pending' },
  { id: 'ap-290', buyer_id: 'c-tomasz', created_at: ago(7), lines: [request('santoku-165-walnut', 4), request('paring-90-oak', 4)], status: 'changes_requested', decision: { by: 'Marek Nowak', at: ago(6), comment: t('Walnut is not worth it in a wet kitchen. Take oak and resend.', 'Orzech nie ma sensu w mokrej kuchni. Weź dąb i wyślij jeszcze raz.') } },
  { id: 'ap-284', buyer_id: 'c-kasia', created_at: ago(13), lines: [request('chef-210-oak-satin', 5)], status: 'approved', decision: { by: 'Marek Nowak', at: ago(12), comment: t('Fits the December budget.', 'Mieści się w grudniowym budżecie.') } },
  { id: 'ap-271', buyer_id: 'c-tomasz', created_at: ago(21), lines: [request('axe-splitting-walnut', 3)], status: 'rejected', decision: { by: 'Marek Nowak', at: ago(20), comment: t('We get firewood delivered split. No axes on the kitchen budget.', 'Drewno przychodzi już porąbane. Siekier nie kupujemy z budżetu kuchni.') } },
];

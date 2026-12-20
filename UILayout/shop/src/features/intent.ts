import type { CategoryId, Text } from '../api/contract/catalog';

export interface Intent {
  category?: CategoryId;
  max_price?: number;
  rest: string;
  understood: Text[];
}

const categoryWords: [CategoryId, RegExp, Text][] = [
  ['knives', /\b(kni(fe|ves)|n[oó]ż\w*|noz\w*|cook|chef|kucharz\w*|kuchar\w*)\b/i, { en: 'Category: knives', pl: 'Kategoria: noże' }],
  ['pans', /\b(pans?|skillet|pateln\w*)\b/i, { en: 'Category: pans', pl: 'Kategoria: patelnie' }],
  ['fire', /\b(axe|hatchet|fire|siekier\w*|topor\w*|ogni\w*|kominek\w*)\b/i, { en: 'Category: axes and fire tools', pl: 'Kategoria: siekiery i ogień' }],
  ['home', /\b(home|hook|candle|oil|dom\w*|hak\w*|świec\w*|olej\w*)\b/i, { en: 'Category: home and care', pl: 'Kategoria: dom i pielęgnacja' }],
];

export function parseIntent(input: string): Intent {
  let rest = input;
  const understood: Text[] = [];
  let max_price: number | undefined;
  let category: CategoryId | undefined;
  const budget = rest.match(/(?:under|below|up to|do|poniżej|ponizej|max)\s*(\d{2,5})\s*(?:zł|zl|pln)?/i);
  if (budget?.[1]) {
    max_price = Number(budget[1]) * 100;
    rest = rest.replace(budget[0], ' ');
    understood.push({ en: `Budget: up to ${budget[1]} zł`, pl: `Budżet: do ${budget[1]} zł` });
  }
  for (const [id, pattern, label] of categoryWords) {
    if (pattern.test(rest)) {
      category = id;
      understood.push(label);
      break;
    }
  }
  if (/\b(gift|present|prezent\w*)\b/i.test(rest)) {
    understood.push({ en: 'Occasion: a gift', pl: 'Okazja: prezent' });
  }
  if (understood.length > 0) rest = '';
  return { category, max_price, rest: rest.trim(), understood };
}

/** Product sets on the live cart, checkout and order: their words, their rows of a summary and the pieces of a line in them. */
import type { Lang } from '../api/contract/catalog';
import { localized } from './family';
import type { LoweredPieces, SetPieces, SetSaving } from './quote';

export const setText = {
  en: {
    row: (name: string) => `Set discount: ${name}`,
    tag: (percent: number) => `set −${percent}%`,
    inSet: (count: number, tag: string, price: string) => `${count} × ${tag}: ${price} a piece`,
    lowered: (count: number, price: string) => `${count} × lowered by the code: ${price} a piece`,
    sumWith: 'Sum with discounts',
    taken: (amount: string) => `Set discount: −${amount}`,
    failed: 'The price could not be worked out',
    failedBody: 'Nothing can be ordered until it is.',
  },
  pl: {
    row: (name: string) => `Rabat za zestaw: ${name}`,
    tag: (percent: number) => `zestaw −${percent}%`,
    inSet: (count: number, tag: string, price: string) => `${count} × ${tag}: ${price} za sztukę`,
    lowered: (count: number, price: string) => `${count} × obniżone kodem: ${price} za sztukę`,
    sumWith: 'Suma z rabatami',
    taken: (amount: string) => `Rabat za zestaw: −${amount}`,
    failed: 'Nie udało się policzyć ceny',
    failedBody: 'Do tego czasu nie można zamówić.',
  },
};

type Words = (typeof setText)['en'];

/** A row for each set that takes something off; sets that read alike share one. */
export function setRows(sets: SetSaving[] | undefined, x: Words, lang: Lang, money: (minor: number) => string) {
  const taken = new Map<string, number>();
  for (const set of sets ?? []) {
    if (set.takenOff === 0) continue;
    const label = x.row(localized(set.names, lang, set.id));
    taken.set(label, (taken.get(label) ?? 0) + set.takenOff);
  }
  return [...taken].map(([label, off]) => ({ label, value: `−${money(off)}`, tone: 'discount' as const }));
}

export const loweredNotes = (pieces: LoweredPieces[] | undefined, x: Words, money: (minor: number) => string) => (pieces ?? []).map((one) => x.lowered(one.quantity, money(one.price)));

export const inSetNotes = (pieces: SetPieces[] | undefined, x: Words, money: (minor: number) => string) => (pieces ?? []).map((one) => x.inSet(one.quantity, x.tag(one.percent), money(one.price)));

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
    offers: 'Complete the set',
    offersLead: 'Pieces that cost less bought together.',
    apart: 'Bought separately',
    together: 'Set price',
    saving: (amount: string, percent: number) => `You save ${amount} (${percent}%)`,
    choose: (n: number) => `Choose piece ${n}`,
    viewing: 'Viewing now',
    left: (n: number) => `Only ${n} left`,
    notViewed: 'The version you are viewing cannot be bought in this set.',
    addSet: (n: number) => `Add all ${n} to cart`,
    addsOne: (names: string) => `Adds one of each to your cart, also of what is already there: ${names}.`,
    setAdded: (names: string) => `Added one of each: ${names}.`,
    nothingAdded: 'Nothing was added.',
    noMore: (name: string, n: number) => (n === 0 ? `${name}: none can be bought now.` : `${name}: your cart already holds ${n}, the most you can have.`),
    noLine: (name: string, most: number) => `${name}: your cart holds ${most} different products at most.`,
    noCurrency: (name: string, held: string) => `${name}: your cart is in ${held}, and one order takes one currency.`,
    noSource: (name: string) => `${name}: it comes from another supplier than what is in your cart.`,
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
    offers: 'Skompletuj zestaw',
    offersLead: 'Rzeczy, które kupione razem kosztują mniej.',
    apart: 'Kupowane osobno',
    together: 'Cena zestawu',
    saving: (amount: string, percent: number) => `Oszczędzasz ${amount} (${percent}%)`,
    choose: (n: number) => `Wybierz element ${n}`,
    viewing: 'Oglądasz teraz',
    left: (n: number) => `Zostało ${n} szt.`,
    notViewed: 'Wersji, którą oglądasz, nie można kupić w tym zestawie.',
    addSet: (n: number) => `Dodaj cały zestaw (${n}) do koszyka`,
    addsOne: (names: string) => `Dodaje do koszyka po jednej sztuce, także tego, co już w nim jest: ${names}.`,
    setAdded: (names: string) => `Dodano po jednej sztuce: ${names}.`,
    nothingAdded: 'Nic nie zostało dodane.',
    noMore: (name: string, n: number) => (n === 0 ? `${name}: teraz nie można kupić.` : `${name}: w koszyku jest już ${n}, więcej nie można.`),
    noLine: (name: string, most: number) => `${name}: koszyk mieści najwyżej ${most} różnych produktów.`,
    noCurrency: (name: string, held: string) => `${name}: koszyk jest w walucie ${held}, a zamówienie ma jedną walutę.`,
    noSource: (name: string) => `${name}: pochodzi od innego dostawcy niż to, co masz w koszyku.`,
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

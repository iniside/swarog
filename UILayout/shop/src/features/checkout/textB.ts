const hmEn = (ms: number) => {
  const total = Math.max(1, Math.ceil(ms / 60000));
  const h = Math.floor(total / 60);
  const m = total % 60;
  return h > 0 ? `${h} h ${m} min` : `${m} min`;
};

const hmPl = (ms: number) => {
  const total = Math.max(1, Math.ceil(ms / 60000));
  const h = Math.floor(total / 60);
  const m = total % 60;
  return h > 0 ? `${h} godz. ${m} min` : `${m} min`;
};

const en = {
  delivery: {
    lead: 'Every piece leaves the forge packed by hand. Pick how it reaches you.',
    back: 'Back to the address',
    hm: hmEn,
    shipToday: (time: string) => `Order within ${time} and it leaves the forge today.`,
    freeOver: (amount: string) => `Free: the order is over ${amount}`,
    freePickup: 'Always free at the forge',
    choose: 'Choose a delivery method to continue.',
    pickupTitle: 'KOVAN forge',
    pickupAddress: 'ul. Kowalska 3, 34-400 Nowy Targ',
    pickupHours: [
      { day: 'Monday to Friday', hours: '10:00 to 18:00' },
      { day: 'Saturday', hours: '10:00 to 14:00' },
      { day: 'Sunday', hours: 'Closed' },
    ],
    pickupNote: 'We text you when the parcel is ready. Bring the order number.',
    giftTo: (name: string, date: string) => `This is a gift: the parcel goes straight to ${name} and arrives on ${date}.`,
    giftNoDate: (name: string) => `This is a gift: the parcel goes straight to ${name}.`,
    lockersLoading: 'Loading parcel lockers',
  },
  lockers: {
    filter: 'Filter lockers',
    filterHint: 'Street or locker code',
    noMatch: (q: string) => `No locker matches “${q}”. Try a street name or a code such as KRA01M.`,
    clear: 'Show all lockers',
    pin: (name: string, street: string) => `Locker ${name}, ${street}`,
    count: (n: number) => `${n} ${n === 1 ? 'locker' : 'lockers'} shown`,
    loadError: 'The locker map did not load.',
    retry: 'Try again',
  },
  payment: {
    lead: 'One last look before the payment provider takes over.',
    nextCard: 'You will be taken to the payment provider page to enter the card.',
    nextBlik: 'You will be taken to the payment provider page to type the BLIK code.',
    lines: 'Products',
    qty: (n: number) => `Quantity ${n}`,
    engraving: (text: string) => `Engraving: “${text}”`,
    wrap: 'Gift wrapped',
    estimate: (date: string) => `Expected ${date}`,
    locker: (id: string) => `Locker ${id}`,
    totals: 'Totals',
    bundle: 'Bundle saving',
    netTotal: 'Total net',
    vat: 'VAT 23%',
    gross: 'Total gross',
    payTitle: 'Payment',
    demoNote: 'This is a demo shop: no money moves and nothing is shipped.',
    missingAddress: 'The delivery address is missing.',
    missingDelivery: 'The delivery method is missing.',
  },
};

export type CheckoutTextB = typeof en;

const pl: CheckoutTextB = {
  delivery: {
    lead: 'Każdy przedmiot pakujemy w kuźni ręcznie. Wybierz, jak ma do ciebie dotrzeć.',
    back: 'Wróć do adresu',
    hm: hmPl,
    shipToday: (time: string) => `Zamów w ciągu ${time}, a paczka wyjedzie z kuźni jeszcze dziś.`,
    freeOver: (amount: string) => `Gratis: zamówienie przekracza ${amount}`,
    freePickup: 'Odbiór w kuźni jest zawsze bezpłatny',
    choose: 'Wybierz sposób dostawy, żeby przejść dalej.',
    pickupTitle: 'Kuźnia KOVAN',
    pickupAddress: 'ul. Kowalska 3, 34-400 Nowy Targ',
    pickupHours: [
      { day: 'Poniedziałek–piątek', hours: '10:00–18:00' },
      { day: 'Sobota', hours: '10:00–14:00' },
      { day: 'Niedziela', hours: 'Nieczynne' },
    ],
    pickupNote: 'Damy znać SMS-em, gdy paczka będzie gotowa. Wystarczy numer zamówienia.',
    giftTo: (name: string, date: string) => `To prezent: paczka trafi prosto do osoby ${name} i dotrze ${date}.`,
    giftNoDate: (name: string) => `To prezent: paczka trafi prosto do osoby ${name}.`,
    lockersLoading: 'Wczytujemy paczkomaty',
  },
  lockers: {
    filter: 'Szukaj paczkomatu',
    filterHint: 'Ulica albo kod paczkomatu',
    noMatch: (q: string) => `Żaden paczkomat nie pasuje do „${q}”. Wpisz ulicę albo kod, np. KRA01M.`,
    clear: 'Pokaż wszystkie paczkomaty',
    pin: (name: string, street: string) => `Paczkomat ${name}, ${street}`,
    count: (n: number) => (n === 1 ? '1 paczkomat na liście' : `Paczkomaty na liście: ${n}`),
    loadError: 'Nie udało się wczytać mapy paczkomatów.',
    retry: 'Spróbuj ponownie',
  },
  payment: {
    lead: 'Ostatni rzut oka, zanim przejmie operator płatności.',
    nextCard: 'Przeniesiemy cię na stronę operatora płatności, gdzie podasz dane karty.',
    nextBlik: 'Przeniesiemy cię na stronę operatora płatności, gdzie wpiszesz kod BLIK.',
    lines: 'Produkty',
    qty: (n: number) => `Ilość: ${n}`,
    engraving: (text: string) => `Grawer: „${text}”`,
    wrap: 'Zapakowane na prezent',
    estimate: (date: string) => `Przewidywana dostawa: ${date}`,
    locker: (id: string) => `Paczkomat ${id}`,
    totals: 'Podsumowanie kwot',
    bundle: 'Rabat za zestaw',
    netTotal: 'Razem netto',
    vat: 'VAT 23%',
    gross: 'Razem brutto',
    payTitle: 'Płatność',
    demoNote: 'To sklep pokazowy: żadne pieniądze nie zmieniają właściciela i nic nie zostanie wysłane.',
    missingAddress: 'Brakuje adresu dostawy.',
    missingDelivery: 'Brakuje sposobu dostawy.',
  },
};

export const checkoutTextB = { en, pl };

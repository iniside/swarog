/** The words of the page of points, of the live shop and of the mockup. */
import type { MovementKind } from '../api/contract/account';
import { pts } from '../lib/points';
import { polish } from '../lib/polish';

const en = {
  title: 'Points and levels',
  lead: 'You collect points for what you buy. Here you see how many you have, which ones still wait, and your level.',
  loading: 'Loading your points…',
  notRefreshed: 'We could not check your points again. This is what we knew last.',
  retry: 'Try again',

  balance: 'Points to use',
  belowZero: 'More points were taken off than you had to use, for example after money was returned to you. Your next points fill that gap first.',
  yearPoints: (n: string) => `Earned in the last 12 months, the waiting ones included: ${n}`,
  toNext: (n: string, level: string) => `Missing to the level ${level}: ${n}`,
  topReached: 'You are at the highest level.',
  progress: 'Progress to the next level',
  progressTop: 'Progress at the highest level',

  waitingTitle: 'Waiting points',
  waitingNone: 'No points wait now.',
  waitingLead: (days: number) =>
    days === 0
      ? 'Points of an order can be used once it is delivered.'
      : `Points of an order can be used once ${days === 1 ? 'one day has' : `${days} days have`} passed after the day of its delivery.`,
  /** The count, and how it is written. */
  points: pts,
  from: (day: string) => `from ${day}`,
  afterDelivery: 'after the delivery',

  levelsTitle: 'Levels',
  levelsLead: 'Your level follows the points earned in the last 12 months. An order brings points for every whole zł paid for the products, at the rate of your level; the delivery does not count. Orders for a company and orders in another currency bring none.',
  threshold: (count: number, shown: string) => `From ${shown} ${count === 1 ? 'point' : 'points'} in 12 months`,
  thresholdFirst: 'From the first order',
  rate: (count: number, shown: string) => `${pts(count, shown)} for every 1 zł`,
  here: 'You are here',
  next: 'Next',

  historyTitle: 'History of points',
  historyLabel: 'What came and went, the newest first',
  historyFailed: 'The history of your points did not load',
  moreFailed: 'The older entries did not load',
  emptyTitle: 'No points yet',
  emptyBody: 'Your first paid order brings them.',
  shop: 'See the products',
  kinds: {
    earned: 'For an order',
    taken_back: 'Taken back after money was returned to you',
    given_back: 'Given back, because the refund was not made',
    correction: 'Corrected by the shop',
    spent: 'Used',
    spending_returned: 'Returned, because what they were used for was not made',
    other: 'A change of your points',
  } as Record<MovementKind, string>,
  order: 'See the order',
  orderLabel: (what: string, day: string) => `See the order: ${what}, ${day}`,

  brings: (points: string) => `This order brings ${points}.`,
  bringsNone: 'This order no longer brings points.',
  taken: (points: string) => `Taken back after money was returned to you: ${points}.`,
  usable: 'You can use them now.',
  usableFrom: (day: string) => `You can use them from ${day}.`,
  guest: 'You have no account, so these points are yours only while your visit lasts.',
  guestKeep: 'Create an account and they stay yours.',
};

const pl: typeof en = {
  title: 'Punkty i poziomy',
  lead: 'Za zakupy zbierasz punkty. Tu widzisz, ile ich masz, które jeszcze czekają i jaki masz poziom.',
  loading: 'Wczytywanie punktów…',
  notRefreshed: 'Nie udało się ponownie sprawdzić punktów. Pokazujemy ostatni znany stan.',
  retry: 'Spróbuj ponownie',

  balance: 'Punkty do użycia',
  belowZero: 'Odjęliśmy więcej punktów, niż było do użycia, na przykład po zwrocie pieniędzy. Następne punkty najpierw wyrównają ten brak.',
  yearPoints: (n) => `Zebrane w ostatnich 12 miesiącach, razem z czekającymi: ${n}`,
  toNext: (n, level) => `Do poziomu ${level} brakuje: ${n}`,
  topReached: 'To najwyższy poziom.',
  progress: 'Postęp do następnego poziomu',
  progressTop: 'Postęp na najwyższym poziomie',

  waitingTitle: 'Punkty, które czekają',
  waitingNone: 'Teraz żadne punkty nie czekają.',
  waitingLead: (days) =>
    days === 0
      ? 'Punktów za zamówienie można użyć, gdy zostanie dostarczone.'
      : `Punktów za zamówienie można użyć, gdy po dniu dostawy ${polish(days, 'minie', 'miną', 'minie')} ${days} ${polish(days, 'dzień', 'dni', 'dni')}.`,
  points: (_, shown) => `${shown} pkt`,
  from: (day) => `od ${day}`,
  afterDelivery: 'po dostawie',

  levelsTitle: 'Poziomy',
  levelsLead: 'Poziom zależy od punktów zebranych w ostatnich 12 miesiącach. Zamówienie daje punkty za każdą pełną złotówkę zapłaconą za produkty, według stawki twojego poziomu; dostawa się nie liczy. Zamówienia na firmę i w innej walucie nie dają punktów.',
  threshold: (_, shown) => `Od ${shown} pkt w 12 miesięcy`,
  thresholdFirst: 'Od pierwszego zamówienia',
  rate: (_, shown) => `${shown} pkt za każdy 1 zł`,
  here: 'Tu jesteś',
  next: 'Następny',

  historyTitle: 'Historia punktów',
  historyLabel: 'Co przybyło i co ubyło, od najnowszych',
  historyFailed: 'Nie wczytała się historia punktów',
  moreFailed: 'Nie wczytały się starsze wpisy',
  emptyTitle: 'Nie ma jeszcze punktów',
  emptyBody: 'Przyniesie je pierwsze opłacone zamówienie.',
  shop: 'Zobacz produkty',
  kinds: {
    earned: 'Za zamówienie',
    taken_back: 'Odjęte po zwrocie pieniędzy',
    given_back: 'Oddane, bo zwrot pieniędzy nie doszedł do skutku',
    correction: 'Korekta sklepu',
    spent: 'Użyte',
    spending_returned: 'Zwrócone, bo nie powstało to, na co zostały użyte',
    other: 'Zmiana liczby punktów',
  },
  order: 'Zobacz zamówienie',
  orderLabel: (what, day) => `Zobacz zamówienie: ${what}, ${day}`,

  brings: (points) => `To zamówienie daje ${points}.`,
  bringsNone: 'To zamówienie nie daje już punktów.',
  taken: (points) => `Odjęte po zwrocie pieniędzy: ${points}.`,
  usable: 'Możesz ich już użyć.',
  usableFrom: (day) => `Możesz ich użyć od ${day}.`,
  guest: 'Nie masz konta, więc te punkty są twoje tylko do końca tej wizyty.',
  guestKeep: 'Załóż konto, a zostaną z tobą.',
};

export const loyaltyText = { en, pl };

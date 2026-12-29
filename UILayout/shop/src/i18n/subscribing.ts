/** The words of subscribing to a product, of the live shop and of the mockup. What is the same for a running one is in `subscriptions.ts`. */
import type { SubscriptionText } from './subscriptions';

const en = {
  how: 'How do you want to buy it?',
  once: 'One time',
  again: 'Subscribe',
  againHint: (percent: number) => (percent > 0 ? `${percent}% off each delivery. It comes by itself, and you can stop at any time.` : 'It comes by itself, and you can stop at any time.'),
  rhythm: 'How often',
  quantity: 'Quantity in each delivery',
  goOn: 'Go on with the subscription',
  soldOut: 'It is sold out now. The first delivery waits for it for a week. Then it is passed over and nothing is charged.',

  title: 'Subscribe',
  loading: 'Loading the offer…',
  notOffered: 'This product has no subscription now',
  notOfferedBody: 'You can still buy it one time, when it is on sale.',
  toProduct: 'Go to the product',
  offerFailed: 'The offer did not load',
  downBody: 'The service did not answer. Try again.',
  retry: 'Try again',
  signInTitle: 'Sign in to subscribe',
  signInBody: 'A subscription is kept in your account. You come back here, and what you chose stays.',
  guestBody: 'You are visiting without an account. Create one or sign in. You come back here, and what you chose stays.',
  signIn: 'Sign in',
  register: 'Create an account',
  already: 'You have a subscription of this product already',
  alreadyBody: 'This would be another one, beside it.',
  toMine: 'Your subscriptions',

  delivery: 'Delivery method',
  noDelivery: 'The shop has no delivery to an address now, so nothing can be subscribed to.',
  address: 'Deliver to',
  noAddress: 'Your address book is empty. Add the address to deliver to.',
  addAddress: 'Add an address',
  card: 'Charge this card',
  noCard: 'You have no saved card that can be charged. Save one at the payment provider: you come back here, and what you chose stays.',
  addCard: 'Save a card',
  pick: { delivery: 'Choose a delivery method.', address: 'Choose an address.', card: 'Choose a card.' },

  price: 'What it costs',
  piece: 'One piece',
  pieceOff: (percent: number) => `One piece, ${percent}% off`,
  instead: (price: string, full: string) => `${price} instead of ${full}`,
  products: (quantity: number) => `Products × ${quantity}`,
  deliveryRow: 'Delivery',
  free: 'Free',
  total: 'Each delivery',
  firstNow: 'The first delivery is charged and sent at once. Before each later one we mail you its day and amount.',
  counting: 'Counting the total…',
  priceNeeds: 'Choose a delivery method to see the total.',
  priceFailed: 'The total could not be counted. Without it you cannot subscribe.',

  start: 'Subscribe and pay',
  startTotal: (total: string) => `Subscribe and pay ${total}`,
  failed: 'The subscription did not start',
  refused: {
    not_open: 'The shop does not take subscriptions now.',
    no_payment_provider: 'Cards cannot be charged here now. Try again later.',
    consent_changed: 'The text you agreed to has changed. Read the new one and agree again.',
    price_changed: 'A delivery costs more now. Look at the new total before you go on.',
    key_used: 'Check what you chose and press again.',
    start_failed: 'It could not be set up, and nothing was charged. You can press again.',
  } as Record<string, string>,
  other: 'The shop did not take this. Check what you chose and try again.',
  limited: 'Too many attempts. Wait a moment and try again.',
  unsure: 'We could not confirm the start',
  unsureBody: 'The service did not answer, so the subscription may have started. Press again to find out: it does not start twice. Until then what you chose stays as it was sent.',
  started: 'The subscription has started',
  startedBody: 'The first delivery is being ordered and charged now. You can change, skip or end the later ones here.',

  ofOrder: 'A delivery of your subscription',
  ofOrderOff: (percent: number) => `A delivery of your subscription, ${percent}% off`,
  orderUnpaid: 'This delivery was not paid for and is not sent. Your subscriptions show what comes next.',
};

export type SubscribingText = typeof en;

const pl: SubscribingText = {
  how: 'Jak chcesz kupić?',
  once: 'Jednorazowo',
  again: 'W subskrypcji',
  againHint: (percent) => (percent > 0 ? `Każda dostawa ${percent}% taniej. Przychodzi sama, a skończyć możesz w każdej chwili.` : 'Przychodzi sama, a skończyć możesz w każdej chwili.'),
  rhythm: 'Jak często',
  quantity: 'Ilość w każdej dostawie',
  goOn: 'Przejdź do subskrypcji',
  soldOut: 'Teraz jest wyprzedany. Pierwsza dostawa poczeka na niego tydzień. Potem ją pominiemy i nic nie pobierzemy.',

  title: 'Subskrypcja',
  loading: 'Wczytywanie oferty…',
  notOffered: 'Tego produktu nie ma teraz w subskrypcji',
  notOfferedBody: 'Nadal można go kupić jednorazowo, jeśli jest w sprzedaży.',
  toProduct: 'Przejdź do produktu',
  offerFailed: 'Oferta się nie wczytała',
  downBody: 'Usługa nie odpowiedziała. Spróbuj ponownie.',
  retry: 'Spróbuj ponownie',
  signInTitle: 'Zaloguj się, żeby zacząć subskrypcję',
  signInBody: 'Subskrypcja jest zapisana na koncie. Potem wrócisz tutaj, a Twój wybór zostanie.',
  guestBody: 'To wizyta bez konta. Załóż je albo zaloguj się. Potem wrócisz tutaj, a Twój wybór zostanie.',
  signIn: 'Zaloguj się',
  register: 'Załóż konto',
  already: 'Masz już subskrypcję tego produktu',
  alreadyBody: 'Ta byłaby kolejna, obok tamtej.',
  toMine: 'Twoje subskrypcje',

  delivery: 'Sposób dostawy',
  noDelivery: 'Sklep nie dostarcza teraz pod adres, więc nie można zacząć subskrypcji.',
  address: 'Dostarczaj pod adres',
  noAddress: 'Twoja książka adresowa jest pusta. Dodaj adres dostawy.',
  addAddress: 'Dodaj adres',
  card: 'Obciążaj tę kartę',
  noCard: 'Nie masz zapisanej karty, którą można obciążyć. Zapisz ją u operatora płatności: potem wrócisz tutaj, a Twój wybór zostanie.',
  addCard: 'Zapisz kartę',
  pick: { delivery: 'Wybierz sposób dostawy.', address: 'Wybierz adres.', card: 'Wybierz kartę.' },

  price: 'Ile to kosztuje',
  piece: 'Jedna sztuka',
  pieceOff: (percent) => `Jedna sztuka, ${percent}% taniej`,
  instead: (price, full) => `${price} zamiast ${full}`,
  products: (quantity) => `Produkty × ${quantity}`,
  deliveryRow: 'Dostawa',
  free: 'Za darmo',
  total: 'Każda dostawa',
  firstNow: 'Za pierwszą dostawę płacisz od razu i od razu ją wysyłamy. Przed każdą następną napiszemy e-mailem, kiedy będzie i ile kosztuje.',
  counting: 'Liczymy kwotę…',
  priceNeeds: 'Wybierz sposób dostawy, żeby zobaczyć kwotę.',
  priceFailed: 'Nie udało się policzyć kwoty. Bez niej nie można zacząć subskrypcji.',

  start: 'Subskrybuj i zapłać',
  startTotal: (total) => `Subskrybuj i zapłać ${total}`,
  failed: 'Subskrypcja nie ruszyła',
  refused: {
    not_open: 'Sklep nie przyjmuje teraz subskrypcji.',
    no_payment_provider: 'Nie można tu teraz obciążać kart. Spróbuj później.',
    consent_changed: 'Treść zgody się zmieniła. Przeczytaj nową i zaznacz zgodę ponownie.',
    price_changed: 'Dostawa kosztuje teraz więcej. Zanim przejdziesz dalej, sprawdź nową kwotę.',
    key_used: 'Sprawdź swój wybór i naciśnij ponownie.',
    start_failed: 'Nie udało się jej uruchomić i nic nie pobraliśmy. Możesz nacisnąć ponownie.',
  },
  other: 'Sklep tego nie przyjął. Sprawdź swój wybór i spróbuj ponownie.',
  limited: 'Za dużo prób. Poczekaj chwilę i spróbuj ponownie.',
  unsure: 'Nie mamy potwierdzenia, czy subskrypcja ruszyła',
  unsureBody: 'Usługa nie odpowiedziała, więc subskrypcja mogła już ruszyć. Naciśnij ponownie, żeby to sprawdzić: nie ruszy dwa razy. Do tego czasu Twój wybór zostaje taki, jak został wysłany.',
  started: 'Subskrypcja ruszyła',
  startedBody: 'Pierwszą dostawę właśnie zamawiamy i pobieramy za nią opłatę. Następne możesz tu zmieniać, pomijać i zakończyć.',

  ofOrder: 'Dostawa z Twojej subskrypcji',
  ofOrderOff: (percent) => `Dostawa z Twojej subskrypcji, ${percent}% taniej`,
  orderUnpaid: 'Ta dostawa nie została opłacona i jej nie wysyłamy. Co dalej, pokazują Twoje subskrypcje.',
};

export const subscribingText = { en, pl };

/** What an order of a subscription is called. */
export const ofSubscription = (x: SubscribingText, percent: number) => (percent > 0 ? x.ofOrderOff(percent) : x.ofOrder);

/** Why a start or its price was refused; undefined for an answer that says nothing for certain. */
export function refusedText(x: SubscribingText, running: SubscriptionText, status: number, reason: string): string | undefined {
  const word = reason.split(':')[0]!;
  if (Object.hasOwn(x.refused, word)) return x.refused[word];
  if (Object.hasOwn(running.refused, word)) return running.refused[word];
  if (status === 429) return x.limited;
  return [400, 401, 403, 404, 409, 413].includes(status) ? x.other : undefined;
}

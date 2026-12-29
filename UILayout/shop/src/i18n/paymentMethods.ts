/** The words of the page of payment methods, of the live shop and of the mockup. */
const polish = (count: number, one: string, few: string, many: string) => {
  const kind = new Intl.PluralRules('pl-PL').select(count);
  return kind === 'one' ? one : kind === 'few' ? few : many;
};

const en = {
  title: 'Payment methods',
  lead: 'Cards saved at the payment provider, for what you order as repeated. We never see a card number.',
  loading: 'Loading your payment methods…',
  listLabel: 'Saved cards',
  add: 'Add a card',
  emptyTitle: 'No saved cards yet',
  emptyBody: 'Add one on the payment provider’s page. It is charged only for what you order as repeated.',
  notNow: 'New cards cannot be saved at the moment.',
  notNowEmpty: 'Cards cannot be saved here now',
  notNowEmptyBody: 'The shop has no payment provider for saved cards at the moment.',
  unsure: 'We could not check whether a new card can be saved now.',
  retry: 'Try again',

  anyCard: 'Card',
  pretended: 'Pretended card',
  named: (brand: string, lastFour: string) => `${brand} ending in ${lastFour}`,
  expires: (date: string) => `Valid until ${date}`,
  expiredOn: (date: string) => `Ran out ${date}`,
  expired: 'Expired',
  remove: 'Remove',
  removeLabel: (name: string) => `Remove ${name}`,

  addTitle: 'Add a card',
  addLead: 'You type the card on the payment provider’s page and then come back here. Nothing is charged now.',
  consentLoading: 'Loading the consent…',
  consentLabel: 'What you agree to',
  consentFailed: 'The text of the consent could not be read.',
  agree: 'I have read this and I agree',
  agreeFirst: 'Tick the box to go on.',
  goOn: 'Go to the provider',
  cancel: 'Cancel',
  close: 'Close',

  addFailed: 'The card cannot be added',
  refused: {
    consent_changed: 'The text has changed since you opened it. Read the new one and agree again.',
    guest_account: 'A guest cannot save a card. Create an account first.',
    email_not_verified: 'Verify your email address in your profile first.',
    too_many_methods: 'You can have 10 cards. Remove one first. A provider’s page you left without finishing counts for a day.',
    too_many_savings: 'You started to add a card too many times within an hour. Try again later.',
    no_payment_provider: 'The shop cannot save new cards at the moment.',
  } as Record<string, string>,
  notHere: 'The shop does not take this now. Try again later.',
  limited: 'Too many attempts. Wait a moment and try again.',
  unavailable: 'The service did not answer. Nothing was saved. Try again.',
  toProfile: 'Go to your profile',

  asking: 'Checking with the payment provider whether your card is saved…',
  saved: 'Your card is saved',
  savedBody: (name: string) => `${name} is on the list below.`,
  savedGone: 'It has been removed since then.',
  declined: 'The card was not saved',
  declinedBody: 'The provider or your bank refused it. Try another card.',
  ended: 'No card was added',
  endedBody: 'The provider’s page was closed before the card was saved.',
  waiting: 'The provider has not finished yet',
  waitingBody: 'If you left its page before the end, nothing was saved. Otherwise the card shows up here once the provider confirms it.',
  unanswered: 'We could not check your card',
  unansweredBody: 'It may be saved already. Check again in a moment.',
  gone: 'We do not find that card in your account',
  goneBody: 'It may have been added from another account.',
  checkAgain: 'Check again',

  removeTitle: 'Remove this card?',
  removeBody: (name: string) => `${name} stops working at once, and nothing more is charged to it. This cannot be undone.`,
  usedBy: (count: number) => (count === 1 ? 'One repeated payment uses it and will be left without a card.' : `${count} repeated payments use it and will be left without a card.`),
  unused: 'No repeated payment uses it.',
  maybeUsed: 'A repeated payment that uses it will be left without a card.',
  removed: 'The card is removed.',
  removeFailed: 'We could not confirm that the card was removed. Try again.',
};

const pl: typeof en = {
  title: 'Metody płatności',
  lead: 'Karty zapisane u operatora płatności, do zamówień powtarzanych. Numeru karty nigdy nie widzimy.',
  loading: 'Wczytywanie metod płatności…',
  listLabel: 'Zapisane karty',
  add: 'Dodaj kartę',
  emptyTitle: 'Nie masz jeszcze zapisanych kart',
  emptyBody: 'Kartę dodasz na stronie operatora płatności. Opłaty pobieramy z niej tylko za to, co zamówisz jako powtarzane.',
  notNow: 'Nowych kart nie da się teraz zapisać.',
  notNowEmpty: 'Teraz nie da się tu zapisać karty',
  notNowEmptyBody: 'Sklep nie ma w tej chwili operatora płatności dla zapisanych kart.',
  unsure: 'Nie udało się sprawdzić, czy można teraz zapisać nową kartę.',
  retry: 'Spróbuj ponownie',

  anyCard: 'Karta',
  pretended: 'Udawana karta',
  named: (brand: string, lastFour: string) => `${brand}, końcówka ${lastFour}`,
  expires: (date: string) => `Ważna do ${date}`,
  expiredOn: (date: string) => `Straciła ważność ${date}`,
  expired: 'Po terminie',
  remove: 'Usuń',
  removeLabel: (name: string) => `Usuń: ${name}`,

  addTitle: 'Dodaj kartę',
  addLead: 'Dane karty wpiszesz na stronie operatora płatności, a potem wrócisz tutaj. Teraz nic nie zostanie pobrane.',
  consentLoading: 'Wczytywanie treści zgody…',
  consentLabel: 'Treść zgody',
  consentFailed: 'Nie udało się wczytać treści zgody.',
  agree: 'Znam tę treść i wyrażam zgodę',
  agreeFirst: 'Zaznacz pole, żeby przejść dalej.',
  goOn: 'Przejdź do operatora',
  cancel: 'Anuluj',
  close: 'Zamknij',

  addFailed: 'Nie można dodać karty',
  refused: {
    consent_changed: 'Treść zgody zmieniła się od chwili jej otwarcia. Przeczytaj nową i zaznacz zgodę ponownie.',
    guest_account: 'Gość nie może zapisać karty. Najpierw załóż konto.',
    email_not_verified: 'Najpierw potwierdź adres e-mail w swoim profilu.',
    too_many_methods: 'Możesz mieć 10 kart. Najpierw usuń jedną z nich. Niedokończona strona operatora liczy się przez dobę.',
    too_many_savings: 'Zbyt wiele prób dodania karty w ciągu godziny. Spróbuj później.',
    no_payment_provider: 'Sklep nie może teraz zapisywać nowych kart.',
  } as Record<string, string>,
  notHere: 'Sklep teraz tego nie przyjmuje. Spróbuj później.',
  limited: 'Za dużo prób. Poczekaj chwilę i spróbuj ponownie.',
  unavailable: 'Usługa nie odpowiedziała. Nic nie zostało zapisane. Spróbuj ponownie.',
  toProfile: 'Przejdź do profilu',

  asking: 'Sprawdzamy u operatora płatności, czy karta jest zapisana…',
  saved: 'Karta jest zapisana',
  savedBody: (name: string) => `Na liście poniżej: ${name}.`,
  savedGone: 'Od tego czasu została usunięta.',
  declined: 'Karta nie została zapisana',
  declinedBody: 'Operator lub bank odmówił. Spróbuj z inną kartą.',
  ended: 'Nie dodano karty',
  endedBody: 'Strona operatora została zamknięta przed zapisaniem karty.',
  waiting: 'Operator jeszcze nie skończył',
  waitingBody: 'Jeśli jego strona została opuszczona przed końcem, nic nie zapisano. W innym razie karta pojawi się tutaj, gdy operator ją potwierdzi.',
  unanswered: 'Nie udało się sprawdzić karty',
  unansweredBody: 'Może być już zapisana. Sprawdź ponownie za chwilę.',
  gone: 'Nie znajdujemy tej karty na twoim koncie',
  goneBody: 'Mogła zostać dodana z innego konta.',
  checkAgain: 'Sprawdź ponownie',

  removeTitle: 'Usunąć tę kartę?',
  removeBody: (name: string) => `${name}: przestanie działać od razu i nic więcej nie zostanie z niej pobrane. Tego nie da się cofnąć.`,
  usedBy: (count: number) => `${count} ${polish(count, 'powtarzana płatność korzysta z tej karty i zostanie', 'powtarzane płatności korzystają z tej karty i zostaną', 'powtarzanych płatności korzysta z tej karty i zostanie')} bez karty.`,
  unused: 'Nie korzysta z niej żadna powtarzana płatność.',
  maybeUsed: 'Powtarzana płatność, która z niej korzysta, zostanie bez karty.',
  removed: 'Karta została usunięta.',
  removeFailed: 'Nie mamy potwierdzenia, że karta została usunięta. Spróbuj ponownie.',
};

export const paymentMethodsText = { en, pl };
export type PaymentMethodsText = typeof en;

interface Named {
  /** The provider's word for the brand, as `visa`. */
  brand: string;
  lastFour: string;
}

const BRANDS: Record<string, string> = { visa: 'Visa', mastercard: 'Mastercard', amex: 'American Express', discover: 'Discover', diners: 'Diners Club', jcb: 'JCB', unionpay: 'UnionPay' };

/** A card as it is called on the page. */
export function cardName(x: PaymentMethodsText, { brand, lastFour }: Named): string {
  const word = brand.toLowerCase();
  return x.named(word === 'pretended' ? x.pretended : ((Object.hasOwn(BRANDS, word) ? BRANDS[word] : undefined) ?? x.anyCard), lastFour);
}

export const expiryOf = ({ month, year }: { month: number; year: number }) => `${String(month).padStart(2, '0')}/${year}`;

/** What becomes of the repeated payments when the card goes; an older server does not count them. */
export const usedByText = (x: PaymentMethodsText, schedules: number | undefined) => (schedules === undefined ? x.maybeUsed : schedules === 0 ? x.unused : x.usedBy(schedules));

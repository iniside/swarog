import type { Lang, Text } from '../api/contract/catalog';
import type { OrderState } from '../api/contract/orders';

export const agentChatText = {
  en: {
    ask: 'Ask',
    you: 'You',
    agent: 'KOVAN assistant',
    conversation: 'Conversation with the assistant',
    thinking: 'Working on it',
    promptsLabel: 'Try one of these',
    undo: 'Undo',
    undone: 'Undone',
    showAll: (n: number) => `Show all ${n}`,
    showLess: 'Show the latest only',
    orderCard: (n: string) => `Order ${n}`,
    placed: (d: string) => `Placed ${d}`,
    lines: (n: number) => (n === 1 ? '1 item' : `${n} items`),
    returnCard: 'Return form',
    returnBody: 'Pick a reason and send it yourself. Nothing is sent until you do.',
    openReturn: 'Open the return form',
    openLink: 'Open',
    kept: 'Stays in the cart',
    total: 'Total',
    within: 'Within budget',
    over: 'Over budget',
    proposed: 'Waiting for you',
    sameCart: 'This is already your cart.',
  },
  pl: {
    ask: 'Zapytaj',
    you: 'Ty',
    agent: 'Asystent KOVAN',
    conversation: 'Rozmowa z asystentem',
    thinking: 'Pracuję nad tym',
    promptsLabel: 'Możesz zacząć od tego',
    undo: 'Cofnij',
    undone: 'Cofnięte',
    showAll: (n: number) => `Pokaż wszystkie (${n})`,
    showLess: 'Pokaż tylko ostatnie',
    orderCard: (n: string) => `Zamówienie ${n}`,
    placed: (d: string) => `Złożone ${d}`,
    lines: (n: number) => (n === 1 ? '1 pozycja' : n % 10 >= 2 && n % 10 <= 4 && (n % 100 < 12 || n % 100 > 14) ? `${n} pozycje` : `${n} pozycji`),
    returnCard: 'Formularz zwrotu',
    returnBody: 'Wybierz powód i wyślij formularz samodzielnie. Bez tego nic nie zostanie wysłane.',
    openReturn: 'Otwórz formularz zwrotu',
    openLink: 'Otwórz',
    kept: 'Zostaje w koszyku',
    total: 'Razem',
    within: 'Mieści się w budżecie',
    over: 'Ponad budżet',
    proposed: 'Czeka na twoją decyzję',
    sameCart: 'To już jest twój koszyk.',
  },
};

export const orderStateText: Record<OrderState, Text> = {
  pending: { en: 'Waiting for payment', pl: 'Czeka na płatność' },
  paid: { en: 'Paid', pl: 'Opłacone' },
  fulfilled: { en: 'Completed', pl: 'Zrealizowane' },
  refunded: { en: 'Refunded', pl: 'Pieniądze zwrócone' },
  chargeback: { en: 'Payment disputed', pl: 'Płatność zakwestionowana' },
  cancelled: { en: 'Cancelled', pl: 'Anulowane' },
};

const locales: Record<Lang, string> = { en: 'en-GB', pl: 'pl-PL' };

export function moneyText(minor: number): Text {
  const f = (lang: Lang) => new Intl.NumberFormat(locales[lang], { style: 'currency', currency: 'PLN' }).format(minor / 100);
  return { en: f('en'), pl: f('pl') };
}

const join = (parts: Text[], lang: Lang) => parts.map((p) => p[lang].toLowerCase()).join(', ');

export const chatReplies = {
  browse: (parts: Text[]): Text => ({
    en: `Done: the catalogue now shows ${join(parts, 'en')}. Undo in the list below puts the page back as it was.`,
    pl: `Gotowe: katalog pokazuje teraz ${join(parts, 'pl')}. Przycisk Cofnij na liście poniżej przywróci poprzedni widok.`,
  }),
  browseLog: (parts: Text[]): Text => ({ en: `Filtered the catalogue: ${join(parts, 'en')}`, pl: `Przefiltrowano katalog: ${join(parts, 'pl')}` }),
  inStock: { en: 'In stock only', pl: 'Tylko dostępne' } as Text,
  compare: (a: Text, b: Text): Text => ({
    en: `Here they are side by side: ${a.en} and ${b.en}. Your earlier comparison list is one undo away.`,
    pl: `Oto porównanie: ${a.pl} i ${b.pl}. Poprzednią listę porównania przywrócisz przyciskiem Cofnij.`,
  }),
  compareLog: (a: Text, b: Text): Text => ({ en: `Compared ${a.en} with ${b.en}`, pl: `Porównano: ${a.pl} i ${b.pl}` }),
  compareNeedTwo: {
    en: 'Name two or three products and I will put them side by side, for example "compare the chef knife and the santoku".',
    pl: 'Podaj dwa albo trzy produkty, a zestawię je obok siebie, na przykład „porównaj nóż szefa i santoku”.',
  } as Text,
  kit: (budget: Text): Text => ({
    en: `Here is a starter set within a budget of ${budget.en}. Your cart does not change until you accept it, and you can undo it afterwards.`,
    pl: `Oto zestaw na start w budżecie ${budget.pl}. Koszyk zmieni się dopiero po akceptacji, a potem i tak można to cofnąć.`,
  }),
  kitNone: (budget: Text): Text => ({
    en: `With ${budget.en} I cannot put together a sensible set from what is in stock today. Try a little more, for example 600 zł.`,
    pl: `Za ${budget.pl} nie złożę sensownego zestawu z tego, co jest dziś na stanie. Spróbuj z nieco wyższą kwotą, na przykład 600 zł.`,
  }),
  kitNoteStock: { en: 'Only items in stock right now, all made in our own forge.', pl: 'Tylko rzeczy dostępne od ręki, wszystkie z naszej kuźni.' } as Text,
  kitNoteCheaper: (name: Text): Text => ({ en: `${name.en}: a lighter variant, so the set stays within budget.`, pl: `${name.pl}: tańszy wariant, żeby zestaw zmieścił się w budżecie.` }),
  kitNotePartner: { en: 'Partner-made items leave the cart: one cart ships from one workshop.', pl: 'Rzeczy z kuźni partnerskiej wypadają z koszyka: jeden koszyk wysyła jedna pracownia.' } as Text,
  kitNoteKept: { en: 'Where you had already picked a variant, I kept yours.', pl: 'Tam, gdzie wariant był już wybrany, zostawiłem twój wybór.' } as Text,
  kitAcceptedLog: (total: Text): Text => ({ en: `Replaced the cart with the starter set (${total.en})`, pl: `Zamieniono koszyk na zestaw na start (${total.pl})` }),
  orderFound: (n: string, state: Text): Text => ({
    en: `Your latest order is ${n}, status: ${state.en.toLowerCase()}. It is open on the page now.`,
    pl: `Twoje ostatnie zamówienie to ${n}, status: ${state.pl.toLowerCase()}. Jest już otwarte na stronie.`,
  }),
  orderLog: (n: string): Text => ({ en: `Opened order ${n}`, pl: `Otwarto zamówienie ${n}` }),
  orderNone: { en: 'This account has no orders yet. When there is one, I can find it in a second.', pl: 'Na tym koncie nie ma jeszcze zamówień. Gdy się pojawi, znajdę je od razu.' } as Text,
  signInFirst: { en: 'Sign in and I can look that up. Without an account I cannot see any orders.', pl: 'Zaloguj się, a sprawdzę to od razu. Bez logowania nie widzę żadnych zamówień.' } as Text,
  signInLink: { en: 'Sign in', pl: 'Zaloguj się' } as Text,
  ordersDown: { en: 'I could not reach the order system just now. Nothing has changed; try again in a moment.', pl: 'Nie udało się teraz połączyć z systemem zamówień. Nic się nie zmieniło; spróbuj za chwilę.' } as Text,
  returnStart: (n: string): Text => ({
    en: `The return form for the carbon-steel pan from order ${n} is open. Choose a reason and send it yourself.`,
    pl: `Formularz zwrotu patelni ze stali węglowej z zamówienia ${n} jest otwarty. Wybierz powód i wyślij go samodzielnie.`,
  }),
  returnLog: (n: string): Text => ({ en: `Opened the return form for ${n}`, pl: `Otwarto formularz zwrotu dla ${n}` }),
  pay: {
    en: 'I do not pay on your behalf: payment is always your step. Checkout is open, so you can check the details and pay yourself.',
    pl: 'Nie płacę w twoim imieniu: płatność zawsze należy do ciebie. Kasa jest otwarta, możesz sprawdzić szczegóły i zapłacić samodzielnie.',
  } as Text,
  payEmpty: {
    en: 'I do not pay on your behalf, and there is nothing in the cart yet. I opened the cart; add something and the payment step is yours.',
    pl: 'Nie płacę w twoim imieniu, a koszyk jest jeszcze pusty. Otworzyłem koszyk; dodaj coś, a płatność będzie już po twojej stronie.',
  } as Text,
  payLog: { en: 'Opened checkout (payment left to you)', pl: 'Otwarto kasę (płatność po twojej stronie)' } as Text,
  cartLog: { en: 'Opened the cart', pl: 'Otwarto koszyk' } as Text,
  product: (name: Text): Text => ({
    en: `Here is the ${name.en} page, with its specs, stock and reviews. Ask me more, or add it to the cart yourself.`,
    pl: `Oto strona produktu ${name.pl}: parametry, dostępność i opinie. Zapytaj o więcej albo dodaj go do koszyka samodzielnie.`,
  }),
  productLog: (name: Text): Text => ({ en: `Opened ${name.en}`, pl: `Otwarto: ${name.pl}` }),
  search: (q: string): Text => ({
    en: `I have no rule for that, so I searched the shop for "${q}". The results are on the page.`,
    pl: `Nie mam na to gotowej reguły, więc szukam w sklepie: „${q}”. Wyniki są na stronie.`,
  }),
  searchLog: (q: string): Text => ({ en: `Searched for "${q}"`, pl: `Wyszukano: „${q}”` }),
};

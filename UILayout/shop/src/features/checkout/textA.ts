const en = {
  openTitle: 'Your checkout is still open',
  openBody: 'The items are still held for you. Pick up where you left off.',
  openGo: 'Continue your checkout',
  passwordSignIn: 'Sign in with a password',
  register: 'Create an account',
  signedIn: 'Signed in',
  guestBody: 'No account needed. We only use the email for this order.',
  retry: 'Try again',
  continueRest: 'Continue with the rest',
  noneReserved: 'None of the items could be reserved. Your cart is unchanged; adjust it and try again.',
  backToCart: 'Back to cart',
  editCart: 'Edit the cart',
  cartTitle: 'In your cart',
  savedLoading: 'Loading saved addresses',
  deliverOnEarly: 'Pick tomorrow or a later day.',
  deliverOnEmpty: 'Pick the day the parcel should arrive.',
  messageEmpty: 'No card message.',
  messageEdit: 'Change the message in the cart',
  slipNote: 'The parcel slip carries no prices.',
  fixField: 'Go to the field',
};

type TextA = typeof en;

const pl: TextA = {
  openTitle: 'Zamówienie wciąż czeka',
  openBody: 'Produkty są nadal zarezerwowane. Możesz wrócić tam, gdzie skończyło się ostatnio.',
  openGo: 'Wróć do zamówienia',
  passwordSignIn: 'Zaloguj się hasłem',
  register: 'Załóż konto',
  signedIn: 'Zalogowano',
  guestBody: 'Konto nie jest potrzebne. E-mail posłuży tylko do tego zamówienia.',
  retry: 'Spróbuj ponownie',
  continueRest: 'Kontynuuj z pozostałymi',
  noneReserved: 'Żadnego produktu nie udało się zarezerwować. Koszyk się nie zmienił; popraw go i spróbuj jeszcze raz.',
  backToCart: 'Wróć do koszyka',
  editCart: 'Zmień koszyk',
  cartTitle: 'W koszyku',
  savedLoading: 'Wczytywanie zapisanych adresów',
  deliverOnEarly: 'Wybierz jutro albo późniejszy dzień.',
  deliverOnEmpty: 'Wybierz dzień, w którym paczka ma dotrzeć.',
  messageEmpty: 'Bez liściku.',
  messageEdit: 'Zmień treść liściku w koszyku',
  slipNote: 'Na liście przewozowym nie ma cen.',
  fixField: 'Przejdź do pola',
};

export const checkoutTextA = { en, pl };

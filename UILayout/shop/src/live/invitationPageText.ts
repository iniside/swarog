import type { AcceptRefusal } from './invitations';

const refusals = (words: Record<AcceptRefusal, string>) => words;

const en = {
  page: 'Invitation',
  title: 'You are invited to a company',
  lead: 'Accept and you are in the company in this shop.',
  loading: 'Loading…',
  role: 'Your role',
  expires: 'Works until',
  failed: 'The invitation did not load',
  failedBody: 'The shop did not answer. Try again.',
  notNowBody: 'The shop cannot do this now. Try again later.',
  retry: 'Try again',

  account: 'To accept, sign in with an account whose email is the address this invitation came to. Without one, create it with that address.',
  signIn: 'Sign in',
  register: 'Create account',

  accept: 'Accept the invitation',
  another: 'Sign out and use another account',
  verify: {
    unverified: 'Verify your email address before you accept.',
    unverifiedLater: 'Open the link from the verification mail, then come back to this page.',
    unchecked: 'We cannot check now whether your email address is verified. You can try to accept.',
  },
  notAccepted: 'The invitation was not accepted',
  refused: refusals({
    notVerified: 'Your account has no verified email address yet. Verify it, then accept again.',
    otherEmail: 'The invitation is for another email address than the one of this account. Sign out and use the account with that address.',
    tooManyCompanies: 'Your account is in as many companies as it may be. Leave one first: a manager there can remove you.',
    companyFull: 'The company has as many people as it may have. Ask whoever invited you, then accept again.',
  }),
  limited: 'Too many attempts. Wait a moment and try again.',
  unsure: 'We do not know whether the invitation was accepted',
  unsureBody: 'The shop did not answer. Press the button again: doing it twice does no harm.',

  joined: (company: string) => `You are in ${company} now`,
  joinedBody: (role: string) => `Your role: ${role}.`,
  already: (company: string) => `You are in ${company} already`,
  alreadyBody: (role: string) => `Your role stays: ${role}.`,

  over: 'This invitation does not work',
  overBody: 'It may be used already, withdrawn, replaced by a newer one or older than 7 days, or the company does not take people through it any more. If you accepted it before, you find the company in your account. Otherwise ask whoever invited you for a new one.',
  reopen: 'Open the link again',
  reopenBody: 'To see the invitation, open the link from the mail again.',
  toCompany: 'Go to my company',
  toShop: 'Back to the shop',
};

const pl: typeof en = {
  page: 'Zaproszenie',
  title: 'Masz zaproszenie do firmy',
  lead: 'Przyjmij je, a będziesz w tej firmie w naszym sklepie.',
  loading: 'Wczytywanie…',
  role: 'Twoja rola',
  expires: 'Działa do',
  failed: 'Nie wczytaliśmy zaproszenia',
  failedBody: 'Sklep nie odpowiedział. Spróbuj ponownie.',
  notNowBody: 'Sklep nie może tego teraz zrobić. Spróbuj ponownie później.',
  retry: 'Spróbuj ponownie',

  account: 'Żeby przyjąć zaproszenie, zaloguj się na konto z adresem e-mail, na który ono przyszło. Jeśli nie masz konta, załóż je z tym adresem.',
  signIn: 'Zaloguj się',
  register: 'Załóż konto',

  accept: 'Przyjmij zaproszenie',
  another: 'Wyloguj się i użyj innego konta',
  verify: {
    unverified: 'Zanim przyjmiesz zaproszenie, potwierdź swój adres e-mail.',
    unverifiedLater: 'Otwórz link z maila potwierdzającego, a potem wróć na tę stronę.',
    unchecked: 'Nie możemy teraz sprawdzić, czy twój adres e-mail jest potwierdzony. Możesz spróbować przyjąć zaproszenie.',
  },
  notAccepted: 'Zaproszenie nie zostało przyjęte',
  refused: refusals({
    notVerified: 'Twoje konto nie ma jeszcze potwierdzonego adresu e-mail. Potwierdź go i przyjmij zaproszenie ponownie.',
    otherEmail: 'Zaproszenie jest na inny adres e-mail niż ten na tym koncie. Wyloguj się i użyj konta z tamtym adresem.',
    tooManyCompanies: 'Twoje konto należy już do tylu firm, do ilu może. Najpierw opuść jedną z nich: może cię usunąć jej kierownik.',
    companyFull: 'Firma ma już tyle osób, ile może mieć. Napisz do osoby, która cię zaprosiła, a potem przyjmij zaproszenie ponownie.',
  }),
  limited: 'Za dużo prób. Poczekaj chwilę i spróbuj ponownie.',
  unsure: 'Nie wiemy, czy zaproszenie zostało przyjęte',
  unsureBody: 'Sklep nie odpowiedział. Naciśnij przycisk ponownie: powtórzenie niczego nie zepsuje.',

  joined: (company: string) => `Należysz teraz do firmy ${company}`,
  joinedBody: (role: string) => `Twoja rola: ${role}.`,
  already: (company: string) => `Należysz już do firmy ${company}`,
  alreadyBody: (role: string) => `Twoja rola się nie zmienia: ${role}.`,

  over: 'To zaproszenie nie działa',
  overBody: 'Mogło zostać już użyte, wycofane lub zastąpione nowszym, mogło minąć jego 7 dni albo firma nie przyjmuje już przez nie nowych osób. Jeśli zostało już przez ciebie przyjęte, znajdziesz firmę na swoim koncie. W przeciwnym razie poproś o nowe osobę, która cię zaprosiła.',
  reopen: 'Otwórz link jeszcze raz',
  reopenBody: 'Żeby zobaczyć zaproszenie, otwórz ponownie link z maila.',
  toCompany: 'Przejdź do mojej firmy',
  toShop: 'Wróć do sklepu',
};

export const invitationPageText = { en, pl };

/** Why the invitation was not read or accepted when the shop gave no word this page knows. */
export const refusalBody = (x: typeof en, status = 0) => (status === 429 ? x.limited : status === 0 || status >= 500 ? x.failedBody : x.notNowBody);

import type { InviteLater } from './invitations';

const later = (words: Record<InviteLater, string>) => words;

const en = {
  title: 'Open invitations',
  lead: 'Somebody you invite gets a mail with a link that works for 7 days and once. Only managers see this list.',
  invite: 'Invite a person',
  failed: 'The invitations did not load',
  stale: 'The invitations may be out of date',
  off: 'This shop sends no invitations now',
  offBody: 'Ask the shop to add the person to your company.',
  none: 'Nobody is invited now.',
  invitedBy: 'Invited by',
  former: 'a former person',
  expires: 'Works until',
  dead: 'Does not work',
  deadBody: 'Whoever sent it is no longer a manager. Invite the person again or withdraw it.',
  withdraw: 'Withdraw',
  withdrawOf: (email: string) => `Withdraw the invitation: ${email}`,
  withdrawBody: (email: string, company: string) => `The link sent to ${email} stops working and lets nobody into ${company}.`,

  name: 'Name in the company',
  nameHint: 'Managers and accountants of the company see it. It is not in the mail.',
  nameRequired: 'Write a name.',
  email: 'Email',
  emailHint: 'The invitation can be accepted only from an account with this address, once it is verified. A new invitation to the same address replaces the older one.',
  emailInvalid: 'Write one email address, for example ann@example.com.',
  emailRefused: 'The shop did not take this address. Check it.',
  language: 'Language of the mail',
  languages: { en: 'English', pl: 'Polski' },

  done: (email: string) => `The invitation for ${email} is made.`,
  doneBody: 'If no mail comes, check the address and the spam folder, or invite again the next day.',
  withdrawn: (email: string) => `The invitation for ${email} is withdrawn.`,
  notInvited: 'Nobody was invited',
  unsure: 'We do not know whether the invitation was made',
  unsureBody: 'The shop did not answer. Look at the list of invitations. You can press the button again: a newer mail makes the older link stop working.',
  later: later({
    full: 'The company has as many people and open invitations as it may have. Remove somebody or withdraw an invitation first.',
    tooMany: 'The company has made as many invitations today as it may. Try again tomorrow.',
    mailsSpent: 'The shop sends no more invitations in this hour. Try again later.',
  }),
  gone: (email: string) => `The invitation for ${email} is not open any more: it was used, withdrawn or ran out. The list is read again.`,
};

const pl: typeof en = {
  title: 'Otwarte zaproszenia',
  lead: 'Zaproszona osoba dostaje e-mail z linkiem, który działa 7 dni i tylko raz. Tę listę widzą tylko kierownicy.',
  invite: 'Zaproś osobę',
  failed: 'Nie wczytaliśmy zaproszeń',
  stale: 'Zaproszenia mogą być nieaktualne',
  off: 'Ten sklep nie wysyła teraz zaproszeń',
  offBody: 'Poproś sklep o dodanie osoby do firmy.',
  none: 'Nikt nie jest teraz zaproszony.',
  invitedBy: 'Zaprasza',
  former: 'była osoba',
  expires: 'Działa do',
  dead: 'Nie działa',
  deadBody: 'Kto je wysłał, nie jest już kierownikiem. Zaproś tę osobę ponownie albo wycofaj zaproszenie.',
  withdraw: 'Wycofaj',
  withdrawOf: (email: string) => `Wycofaj zaproszenie: ${email}`,
  withdrawBody: (email: string, company: string) => `Link wysłany na ${email} przestanie działać i nikogo nie wpuści do firmy ${company}.`,

  name: 'Nazwa w firmie',
  nameHint: 'Widzą ją kierownicy i księgowość firmy. Nie ma jej w e-mailu.',
  nameRequired: 'Wpisz nazwę.',
  email: 'E-mail',
  emailHint: 'Zaproszenie można przyjąć tylko z konta z tym adresem, gdy jest on potwierdzony. Nowe zaproszenie na ten sam adres zastępuje starsze.',
  emailInvalid: 'Wpisz jeden adres e-mail, na przykład anna@example.com.',
  emailRefused: 'Sklep nie przyjął tego adresu. Sprawdź go.',
  language: 'Język e-maila',
  languages: { en: 'English', pl: 'Polski' },

  done: (email: string) => `Zaproszenie dla ${email} jest gotowe.`,
  doneBody: 'Jeśli e-mail nie dotrze, sprawdź adres i folder ze spamem albo zaproś ponownie następnego dnia.',
  withdrawn: (email: string) => `Zaproszenie dla ${email} jest wycofane.`,
  notInvited: 'Nikt nie został zaproszony',
  unsure: 'Nie wiemy, czy zaproszenie powstało',
  unsureBody: 'Sklep nie odpowiedział. Zajrzyj na listę zaproszeń. Możesz nacisnąć przycisk ponownie: po nowszym e-mailu starszy link przestaje działać.',
  later: later({
    full: 'Firma ma już tyle osób i otwartych zaproszeń, ile może mieć. Najpierw usuń kogoś albo wycofaj zaproszenie.',
    tooMany: 'Firma wysłała już dziś tyle zaproszeń, ile może. Spróbuj ponownie jutro.',
    mailsSpent: 'Sklep nie wyśle więcej zaproszeń w tej godzinie. Spróbuj ponownie później.',
  }),
  gone: (email: string) => `Zaproszenie dla ${email} nie jest już otwarte: zostało użyte, wycofane albo wygasło. Wczytujemy listę ponownie.`,
};

export const invitationsText = { en, pl };

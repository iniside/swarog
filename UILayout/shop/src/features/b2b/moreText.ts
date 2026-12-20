const en = {
  layout: {
    signedInAs: (name: string) => `Signed in as ${name}`,
    region: 'Business account sections',
  },
  company: {
    addresses: 'Addresses',
    discount: 'Company discount',
    discountValue: (n: number) => `${n}% off the list price, shown net`,
    outstanding: 'Outstanding invoices',
    outstandingNone: 'Every invoice is paid. Thank you.',
    outstandingSummary: (n: number, total: string) => `${n} unpaid ${n === 1 ? 'invoice' : 'invoices'}, ${total} with VAT`,
    overdue: (n: number) => `${n} past the due date`,
    recentEmpty: 'No orders yet. The first one shows here as soon as it is placed.',
    orderTotal: (a: string) => `${a} net`,
    callManager: (name: string) => `Call ${name}`,
    writeManager: (name: string) => `Write to ${name}`,
  },
  users: {
    summary: (n: number, invited: number) => `${n} ${n === 1 ? 'person' : 'people'}${invited > 0 ? `, ${invited} still invited` : ''}`,
    deactivateFor: (name: string) => `Deactivate ${name}`,
    reactivateFor: (name: string) => `Reactivate ${name}`,
    editLimitAria: (name: string) => `Change the spending limit of ${name}`,
    limitNone: 'No limit set',
    inviteRole: 'Role in the company',
    inviteLimitNote: 'Only buyers have a limit. Managers and accountants do not.',
  },
};

const pl: typeof en = {
  layout: {
    signedInAs: (name) => `Zalogowano jako ${name}`,
    region: 'Sekcje konta firmowego',
  },
  company: {
    addresses: 'Adresy',
    discount: 'Rabat firmowy',
    discountValue: (n) => `${n}% od ceny katalogowej, ceny netto`,
    outstanding: 'Faktury do zapłaty',
    outstandingNone: 'Wszystkie faktury są zapłacone. Dziękujemy.',
    outstandingSummary: (n, total) => `${n} ${n === 1 ? 'niezapłacona faktura' : n % 10 >= 2 && n % 10 <= 4 && (n % 100 < 12 || n % 100 > 14) ? 'niezapłacone faktury' : 'niezapłaconych faktur'}, ${total} z VAT`,
    overdue: (n) => `${n} po terminie płatności`,
    recentEmpty: 'Nie ma jeszcze zamówień. Pierwsze pojawi się tutaj zaraz po złożeniu.',
    orderTotal: (a) => `${a} netto`,
    callManager: (name) => `Zadzwoń: ${name}`,
    writeManager: (name) => `Napisz: ${name}`,
  },
  users: {
    summary: (n, invited) => `${n} ${n === 1 ? 'osoba' : n % 10 >= 2 && n % 10 <= 4 && (n % 100 < 12 || n % 100 > 14) ? 'osoby' : 'osób'}${invited > 0 ? `, zaproszone jeszcze: ${invited}` : ''}`,
    deactivateFor: (name) => `Dezaktywuj: ${name}`,
    reactivateFor: (name) => `Przywróć: ${name}`,
    editLimitAria: (name) => `Zmień limit wydatków: ${name}`,
    limitNone: 'Bez ustalonego limitu',
    inviteRole: 'Rola w firmie',
    inviteLimitNote: 'Limit mają tylko osoby kupujące. Kierownik i księgowość go nie mają.',
  },
};

export const moreText = { en, pl };

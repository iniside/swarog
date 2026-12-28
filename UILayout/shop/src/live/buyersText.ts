const en = {
  loading: 'Loading…',
  none: 'This page is for people who order for a company',
  noneBody: 'When a company adds you as a buyer or a manager, you can use it. For yourself you buy in the shop.',
  accountantBody: 'Your role in the company sees its orders and does not place them. A manager of the company can change the role.',
  choose: 'For which company?',
  chooseBody: 'Now you buy for yourself. This page needs a company, and your cart is then for it too.',
  orderFor: (name: string) => `Buy for ${name}`,
  failedBody: 'The shop did not answer. Try again.',
};

const pl: typeof en = {
  loading: 'Wczytywanie…',
  none: 'Ta strona jest dla osób, które zamawiają dla firmy',
  noneBody: 'Skorzystasz z niej, gdy firma doda cię jako osobę kupującą albo kierownika. Dla siebie kupujesz w sklepie.',
  accountantBody: 'Twoja rola w firmie widzi jej zamówienia, ale ich nie składa. Rolę może zmienić kierownik firmy.',
  choose: 'Dla której firmy?',
  chooseBody: 'Teraz kupujesz dla siebie. Ta strona potrzebuje firmy, a koszyk też będzie wtedy dla niej.',
  orderFor: (name: string) => `Kupuj dla: ${name}`,
  failedBody: 'Sklep nie odpowiedział. Spróbuj ponownie.',
};

export const buyersText = { en, pl };

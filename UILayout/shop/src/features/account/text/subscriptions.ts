/** The words the mockup's own start needs; the rest are those of the live page (`src/i18n/subscriptions.ts`). */
const en = {
  start: 'Start a subscription',
  startProduct: 'Product',
  startPrice: (price: string) => `${price} per delivery`,
  startFirst: 'The first delivery is charged and sent at once. From the second one on you can skip, move, pause or end it.',
  startConfirm: 'Start subscription',
  started: 'Subscription started',
};

const pl: typeof en = {
  start: 'Zacznij subskrypcję',
  startProduct: 'Produkt',
  startPrice: (price) => `${price} za dostawę`,
  startFirst: 'Za pierwszą dostawę płacisz od razu i od razu ją wysyłamy. Od drugiej możesz każdą pominąć, przesunąć, wstrzymać albo zakończyć.',
  startConfirm: 'Zacznij subskrypcję',
  started: 'Subskrypcja ruszyła',
};

export const subscriptionsText = { en, pl };

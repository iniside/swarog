import type { OrderState, PaymentMethod, ShipmentState, DeliveryKind } from '../api/contract/orders';

interface OrdersDict {
  historyTitle: string;
  historyLead: string;
  filterLabel: string;
  all: string;
  state: Record<OrderState, string>;
  shipment: Record<ShipmentState, string>;
  delivery: Record<DeliveryKind, string>;
  method: Record<PaymentMethod, string>;
  orderNo: (n: string) => string;
  items: (n: number) => string;
  byAgent: string;
  company: string;
  details: string;
  detailsFor: (n: string) => string;
  reorder: string;
  reorderFor: (n: string) => string;
  reorderAdded: (n: number, all: number) => string;
  reorderNone: string;
  reorderStock: (name: string) => string;
  reorderSource: (name: string) => string;
  reorderGone: (name: string) => string;
  viewCart: string;
  emptyTitle: string;
  emptyBody: string;
  emptyAction: string;
  filterEmptyTitle: string;
  filterEmptyBody: (state: string) => string;
  showAll: string;
  signedOutTitle: string;
  signedOutBody: string;
  signIn: string;
  loading: string;
  back: string;
  placedOn: (date: string) => string;
  erpRef: string;
  notFoundTitle: string;
  notFoundBody: string;
  toOrders: string;
  tracking: string;
  trackingNumber: string;
  copy: string;
  copied: string;
  copyFailed: string;
  carrier: string;
  eta: (date: string) => string;
  mapLabel: string;
  pinForge: string;
  pinParcel: string;
  pinHome: string;
  stepPacking: string;
  stepPackingDetail: string;
  stepOnTheWay: string;
  stepDelivered: string;
  stepCancelled: string;
  stepCancelledDetail: string;
  timelineLabel: string;
  lines: string;
  qty: (n: number) => string;
  engraving: (text: string) => string;
  giftWrap: string;
  unavailable: string;
  totals: string;
  linesTotal: string;
  discount: string;
  deliveryCost: string;
  free: string;
  due: string;
  paid: string;
  refunded: string;
  payment: string;
  paymentRef: string;
  paymentConfirmed: (date: string) => string;
  paymentWaiting: string;
  paymentDeclined: string;
  address: string;
  gift: string;
  giftMessage: string;
  giftDeliverOn: string;
  giftHidePrices: string;
  giftRecipient: string;
  history: string;
  actions: string;
  returnItems: string;
  returnOpen: string;
  invoice: string;
  advance: string;
  advanceNone: string;
  advanced: string;
  issue: {
    oosTitle: string;
    oosBody: (items: string) => string;
    oosRefund: string;
    oosWait: string;
    oosWaitingTitle: string;
    oosWaitingBody: string;
    lateTitle: string;
    lateBody: string;
    refundTitle: string;
    refundBody: string;
    refundAmount: string;
    refundBy: string;
    refundReturn: string;
    mismatchTitle: string;
    mismatchBody: string;
    received: string;
    dueLabel: string;
    missing: string;
    payRest: string;
    cancelRefund: string;
    chargebackTitle: string;
    chargebackBody: string;
    cancelledTitle: string;
    cancelledBody: string;
    cancelledAction: string;
    refundedTitle: string;
    refundedBody: (amount: string) => string;
    pendingTitle: string;
    pendingBody: string;
    doneRefund: string;
    doneWait: string;
    donePayRest: string;
    doneCancel: string;
    failed: string;
  };
}

const en: OrdersDict = {
  historyTitle: 'Your orders',
  historyLead: 'Everything ordered from the forge, newest first. Status comes straight from the warehouse and the payment provider.',
  filterLabel: 'Filter orders by status',
  all: 'All',
  state: { pending: 'Awaiting payment', paid: 'Paid', fulfilled: 'Completed', refunded: 'Refunded', chargeback: 'Payment disputed', cancelled: 'Cancelled' },
  shipment: { awaiting: 'Being packed', shipped: 'On the way', delivered: 'Delivered', cancelled: 'Shipment cancelled' },
  delivery: { courier: 'Courier', locker: 'Parcel locker', pickup: 'Pickup at the forge' },
  method: { card: 'Card', blik: 'BLIK' },
  orderNo: (n) => `Order ${n}`,
  items: (n) => (n === 1 ? '1 item' : `${n} items`),
  byAgent: 'Placed by your agent',
  company: 'Company order',
  details: 'Details',
  detailsFor: (n) => `Details of order ${n}`,
  reorder: 'Order again',
  reorderFor: (n) => `Order the items of ${n} again`,
  reorderAdded: (n, all) => (n === all ? `All ${n} added to the cart` : `${n} of ${all} added to the cart`),
  reorderNone: 'Nothing could be added to the cart',
  reorderStock: (name) => `${name}: not enough in stock right now`,
  reorderSource: (name) => `${name}: ships from a partner, so it needs its own cart`,
  reorderGone: (name) => `${name}: no longer made`,
  viewCart: 'View cart',
  emptyTitle: 'No orders yet',
  emptyBody: 'When something leaves the forge for you, it will show up here with its tracking and receipts.',
  emptyAction: 'Browse the shop',
  filterEmptyTitle: 'Nothing with this status',
  filterEmptyBody: (state) => `None of your orders is "${state}" right now.`,
  showAll: 'Show all orders',
  signedOutTitle: 'Sign in to see your orders',
  signedOutBody: 'Orders are kept with your account.',
  signIn: 'Sign in',
  loading: 'Loading orders',
  back: 'All orders',
  placedOn: (date) => `Placed ${date}`,
  erpRef: 'Warehouse reference',
  notFoundTitle: 'We could not find this order',
  notFoundBody: 'The link may be mistyped, or the order belongs to another account.',
  toOrders: 'Back to your orders',
  tracking: 'Delivery',
  trackingNumber: 'Tracking number',
  copy: 'Copy',
  copied: 'Tracking number copied',
  copyFailed: 'Copying is blocked here. Select the number and copy it by hand.',
  carrier: 'Carrier',
  eta: (date) => `Expected ${date}`,
  mapLabel: 'Map with the route of the parcel',
  pinForge: 'Forge',
  pinParcel: 'Your parcel',
  pinHome: 'Delivery address',
  stepPacking: 'Packing at the forge',
  stepPackingDetail: 'We check the edge, oil the steel and wrap it.',
  stepOnTheWay: 'On the way',
  stepDelivered: 'Delivered',
  stepCancelled: 'Shipment cancelled',
  stepCancelledDetail: 'Nothing will be sent for this order.',
  timelineLabel: 'Delivery progress',
  lines: 'Items',
  qty: (n) => `Qty ${n}`,
  engraving: (text) => `Engraving: "${text}"`,
  giftWrap: 'Gift wrapped',
  unavailable: 'Out of stock',
  totals: 'Summary',
  linesTotal: 'Items',
  discount: 'Discount',
  deliveryCost: 'Delivery',
  free: 'Free',
  due: 'Total',
  paid: 'Paid',
  refunded: 'Refunded',
  payment: 'Payment',
  paymentRef: 'Payment reference',
  paymentConfirmed: (date) => `Confirmed by the provider ${date}`,
  paymentWaiting: 'Waiting for the provider to confirm',
  paymentDeclined: 'The payment was declined',
  address: 'Delivery address',
  gift: 'Gift',
  giftMessage: 'Message',
  giftDeliverOn: 'Deliver on',
  giftHidePrices: 'Prices hidden on the packing slip',
  giftRecipient: 'Recipient',
  history: 'Order history',
  actions: 'Order actions',
  returnItems: 'Return items',
  returnOpen: 'See the return',
  invoice: 'Invoices',
  advance: 'Demo: advance shipment',
  advanceNone: 'This shipment has nowhere further to go',
  advanced: 'Shipment moved one step',
  issue: {
    oosTitle: 'One item ran out after you paid',
    oosBody: (items) => `${items} sold out at the warehouse moments after the payment went through. Everything else is ready. Choose what suits you better.`,
    oosRefund: 'Refund this item',
    oosWait: 'Wait for the next batch',
    oosWaitingTitle: 'Waiting for the next batch',
    oosWaitingBody: 'The missing item is reserved from the next forging. We will send the whole order together and email you when it leaves.',
    lateTitle: 'Your payment arrived late, and the order is back',
    lateBody: 'The reservation had already expired when the payment provider confirmed the money. We put the order back together, so there is nothing to do.',
    refundTitle: 'Your refund is on its way',
    refundBody: 'The payment provider is sending the money back to the original payment method. Banks usually show it within a few working days.',
    refundAmount: 'Amount',
    refundBy: 'Expected by',
    refundReturn: 'See the return',
    mismatchTitle: 'The payment did not cover the whole order',
    mismatchBody: 'The payment provider confirmed less than the order total, so we are holding the order. Pay the difference, or cancel and get back what arrived.',
    received: 'Received',
    dueLabel: 'Order total',
    missing: 'Missing',
    payRest: 'Pay the rest',
    cancelRefund: 'Cancel and refund',
    chargebackTitle: 'This payment is disputed',
    chargebackBody: 'The bank reversed the payment after a dispute. The order is on hold while the bank reviews it. If the dispute was a mistake, contact your bank; we will be in touch by email.',
    cancelledTitle: 'This order was cancelled',
    cancelledBody: 'The reservation ran out before the payment was confirmed, so nothing was charged and the items went back on the shelf.',
    cancelledAction: 'Back to the shop',
    refundedTitle: 'Refunded in full',
    refundedBody: (amount) => `${amount} went back to the original payment method.`,
    pendingTitle: 'Waiting for the payment provider',
    pendingBody: 'The order is paid only when the provider confirms it in the background. This usually takes under a minute.',
    doneRefund: 'Refund started for the missing item',
    doneWait: 'We will wait for the next batch',
    donePayRest: 'Remaining amount paid',
    doneCancel: 'Order cancelled, money on its way back',
    failed: 'That did not go through. Try again in a moment.',
  },
};

const pl: OrdersDict = {
  historyTitle: 'Twoje zamówienia',
  historyLead: 'Wszystko, co zamówiono w kuźni, od najnowszych. Status przychodzi prosto z magazynu i od operatora płatności.',
  filterLabel: 'Filtruj zamówienia według statusu',
  all: 'Wszystkie',
  state: { pending: 'Czeka na płatność', paid: 'Opłacone', fulfilled: 'Zrealizowane', refunded: 'Zwrócone', chargeback: 'Płatność zakwestionowana', cancelled: 'Anulowane' },
  shipment: { awaiting: 'W pakowaniu', shipped: 'W drodze', delivered: 'Doręczone', cancelled: 'Wysyłka anulowana' },
  delivery: { courier: 'Kurier', locker: 'Paczkomat', pickup: 'Odbiór w kuźni' },
  method: { card: 'Karta', blik: 'BLIK' },
  orderNo: (n) => `Zamówienie ${n}`,
  items: (n) => (n === 1 ? '1 produkt' : n % 10 >= 2 && n % 10 <= 4 && (n % 100 < 12 || n % 100 > 14) ? `${n} produkty` : `${n} produktów`),
  byAgent: 'Złożone przez twojego agenta',
  company: 'Zamówienie firmowe',
  details: 'Szczegóły',
  detailsFor: (n) => `Szczegóły zamówienia ${n}`,
  reorder: 'Zamów ponownie',
  reorderFor: (n) => `Zamów ponownie produkty z ${n}`,
  reorderAdded: (n, all) => (n === all ? `Wszystko (${n}) trafiło do koszyka` : `Do koszyka trafiło ${n} z ${all}`),
  reorderNone: 'Nie udało się dodać niczego do koszyka',
  reorderStock: (name) => `${name}: za mało w magazynie`,
  reorderSource: (name) => `${name}: wysyła partner, więc potrzebny jest osobny koszyk`,
  reorderGone: (name) => `${name}: już niedostępne`,
  viewCart: 'Zobacz koszyk',
  emptyTitle: 'Nie ma jeszcze zamówień',
  emptyBody: 'Gdy coś wyjedzie z kuźni, pojawi się tutaj razem ze śledzeniem przesyłki i potwierdzeniami.',
  emptyAction: 'Przejdź do sklepu',
  filterEmptyTitle: 'Brak zamówień z tym statusem',
  filterEmptyBody: (state) => `Żadne zamówienie nie ma teraz statusu „${state}”.`,
  showAll: 'Pokaż wszystkie zamówienia',
  signedOutTitle: 'Zaloguj się, aby zobaczyć zamówienia',
  signedOutBody: 'Zamówienia są zapisane na koncie.',
  signIn: 'Zaloguj się',
  loading: 'Wczytywanie zamówień',
  back: 'Wszystkie zamówienia',
  placedOn: (date) => `Złożone ${date}`,
  erpRef: 'Numer w magazynie',
  notFoundTitle: 'Nie znaleźliśmy tego zamówienia',
  notFoundBody: 'Link może zawierać literówkę albo zamówienie należy do innego konta.',
  toOrders: 'Wróć do zamówień',
  tracking: 'Dostawa',
  trackingNumber: 'Numer przesyłki',
  copy: 'Kopiuj',
  copied: 'Skopiowano numer przesyłki',
  copyFailed: 'Kopiowanie jest tu zablokowane. Zaznacz numer i skopiuj go ręcznie.',
  carrier: 'Przewoźnik',
  eta: (date) => `Spodziewana dostawa: ${date}`,
  mapLabel: 'Mapa z trasą przesyłki',
  pinForge: 'Kuźnia',
  pinParcel: 'Twoja paczka',
  pinHome: 'Adres dostawy',
  stepPacking: 'Pakowanie w kuźni',
  stepPackingDetail: 'Sprawdzamy ostrze, oliwimy stal i owijamy.',
  stepOnTheWay: 'W drodze',
  stepDelivered: 'Doręczone',
  stepCancelled: 'Wysyłka anulowana',
  stepCancelledDetail: 'Nic nie zostanie wysłane w ramach tego zamówienia.',
  timelineLabel: 'Postęp dostawy',
  lines: 'Produkty',
  qty: (n) => `Ilość: ${n}`,
  engraving: (text) => `Grawer: „${text}”`,
  giftWrap: 'Zapakowane na prezent',
  unavailable: 'Brak w magazynie',
  totals: 'Podsumowanie',
  linesTotal: 'Produkty',
  discount: 'Rabat',
  deliveryCost: 'Dostawa',
  free: 'Gratis',
  due: 'Razem',
  paid: 'Zapłacono',
  refunded: 'Zwrócono',
  payment: 'Płatność',
  paymentRef: 'Numer płatności',
  paymentConfirmed: (date) => `Potwierdzona przez operatora ${date}`,
  paymentWaiting: 'Czeka na potwierdzenie operatora',
  paymentDeclined: 'Płatność została odrzucona',
  address: 'Adres dostawy',
  gift: 'Prezent',
  giftMessage: 'Liścik',
  giftDeliverOn: 'Dostarczyć dnia',
  giftHidePrices: 'Ceny ukryte na dokumencie w paczce',
  giftRecipient: 'Odbiorca',
  history: 'Historia zamówienia',
  actions: 'Działania dla zamówienia',
  returnItems: 'Zwróć produkty',
  returnOpen: 'Zobacz zwrot',
  invoice: 'Faktury',
  advance: 'Demo: przesuń wysyłkę',
  advanceNone: 'Ta przesyłka nie ma już dalszego etapu',
  advanced: 'Przesyłka przeszła o krok dalej',
  issue: {
    oosTitle: 'Jeden produkt skończył się po opłaceniu',
    oosBody: (items) => `${items} — zapas wyczerpał się w magazynie chwilę po przyjęciu płatności. Reszta jest gotowa. Wybierz, co bardziej pasuje.`,
    oosRefund: 'Zwróć pieniądze za ten produkt',
    oosWait: 'Poczekam na następną partię',
    oosWaitingTitle: 'Czekamy na następną partię',
    oosWaitingBody: 'Brakujący produkt jest zarezerwowany z najbliższego kucia. Wyślemy całe zamówienie razem i damy znać e-mailem, gdy wyjedzie.',
    lateTitle: 'Płatność dotarła po czasie, zamówienie wróciło',
    lateBody: 'Rezerwacja zdążyła wygasnąć, zanim operator potwierdził wpłatę. Złożyliśmy zamówienie z powrotem, więc nie trzeba nic robić.',
    refundTitle: 'Zwrot pieniędzy jest w drodze',
    refundBody: 'Operator płatności odsyła pieniądze tą samą metodą, którą zapłacono. Banki zwykle pokazują je w ciągu kilku dni roboczych.',
    refundAmount: 'Kwota',
    refundBy: 'Spodziewany do',
    refundReturn: 'Zobacz zwrot',
    mismatchTitle: 'Wpłata nie pokryła całego zamówienia',
    mismatchBody: 'Operator potwierdził mniej, niż wynosi kwota zamówienia, więc wstrzymujemy je. Można dopłacić różnicę albo anulować zamówienie i odzyskać to, co już wpłynęło.',
    received: 'Wpłynęło',
    dueLabel: 'Kwota zamówienia',
    missing: 'Brakuje',
    payRest: 'Dopłać resztę',
    cancelRefund: 'Anuluj i zwróć pieniądze',
    chargebackTitle: 'Ta płatność jest zakwestionowana',
    chargebackBody: 'Bank cofnął płatność po reklamacji. Zamówienie czeka, aż bank ją rozpatrzy. Jeśli reklamacja to pomyłka, warto skontaktować się z bankiem; odezwiemy się e-mailem.',
    cancelledTitle: 'To zamówienie zostało anulowane',
    cancelledBody: 'Rezerwacja wygasła, zanim płatność została potwierdzona, więc nic nie pobrano, a produkty wróciły na półkę.',
    cancelledAction: 'Wróć do sklepu',
    refundedTitle: 'Zwrócono całą kwotę',
    refundedBody: (amount) => `${amount} wróciło tą samą metodą płatności.`,
    pendingTitle: 'Czekamy na operatora płatności',
    pendingBody: 'Zamówienie jest opłacone dopiero wtedy, gdy operator potwierdzi to w tle. Zwykle trwa to krócej niż minutę.',
    doneRefund: 'Rozpoczęto zwrot za brakujący produkt',
    doneWait: 'Czekamy na następną partię',
    donePayRest: 'Dopłata przyjęta',
    doneCancel: 'Zamówienie anulowane, pieniądze wracają',
    failed: 'Nie udało się. Spróbuj ponownie za chwilę.',
  },
};

export const ordersText = { en, pl };

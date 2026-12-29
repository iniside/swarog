import type { OrderState, PaymentMethod, ReturnState } from '../api/contract/orders';

type Reason = 'changed_mind' | 'too_small' | 'too_large' | 'not_as_described' | 'damaged' | 'wrong_item' | 'other';

interface ReturnsDict {
  backToOrder: string;
  backToOrders: string;
  requestTitle: (number: string) => string;
  requestLead: string;
  waysLabel: string;
  wayForm: string;
  wayGuided: string;
  formTitle: string;
  formLead: string;
  guidedTitle: string;
  guidedLead: string;
  linesLegend: string;
  qtyLabel: (name: string) => string;
  decrease: string;
  increase: string;
  qtyMax: (n: number) => string;
  bought: (n: number) => string;
  engraved: string;
  reasonLabel: string;
  reasonPlaceholder: string;
  reasons: Record<Reason, string>;
  noteLabel: string;
  noteHint: string;
  refundTitle: string;
  refundAmount: string;
  refundNothing: string;
  refundTo: Record<PaymentMethod, string>;
  refundTiming: string;
  shippingFree: string;
  windowNote: (date: string) => string;
  submit: string;
  errorLines: string;
  errorEngraved: string;
  errorReason: string;
  errorSubmit: string;
  errorSubmitBody: string;
  blockedTitle: string;
  blocked: Record<OrderState, string>;
  windowClosed: (date: string) => string;
  alreadyTitle: string;
  alreadyBody: string;
  alreadyLink: string;
  contact: string;
  notFoundOrder: string;
  notFoundOrderBody: string;
  loading: string;
  statusTitle: (number: string) => string;
  statusTitleBare: string;
  requestedOn: (date: string) => string;
  progressTitle: string;
  progressLabel: string;
  states: Record<ReturnState, string>;
  stateDetail: Record<ReturnState, string>;
  nowTitle: string;
  now: Record<ReturnState, string>;
  labelCode: string;
  copy: string;
  copied: string;
  copyFailed: string;
  labelSteps: string[];
  labelDeadline: string;
  linesTitle: string;
  qty: (n: number) => string;
  reasonTitle: string;
  refundDone: string;
  orderLink: string;
  notFoundReturn: string;
  notFoundReturnBody: string;
  unknownItem: string;
  hoodRequested: string;
  hoodPicking: string;
}

const en: ReturnsDict = {
  backToOrder: 'Back to the order',
  backToOrders: 'Your orders',
  requestTitle: (n) => `Return items from ${n}`,
  requestLead: 'Two ways, one result: a free return label and the money back the way you paid.',
  waysLabel: 'How to make the return',
  wayForm: 'Fill in the form',
  wayGuided: 'Talk it through',
  formTitle: 'The form',
  formLead: 'Tick what goes back, tell us why, and the label is on its way.',
  guidedTitle: 'With the shop assistant',
  guidedLead: 'Say what happened in your own words. The assistant fills in the same form and you confirm it.',
  linesLegend: 'What goes back',
  qtyLabel: (name) => `How many of ${name}`,
  decrease: 'One fewer',
  increase: 'One more',
  qtyMax: (n) => (n === 1 ? 'There was only one in the order' : `There were ${n} in the order`),
  bought: (n) => (n === 1 ? '1 in the order' : `${n} in the order`),
  engraved: 'Engraved for you: it comes back only when it is damaged, wrong or not as described.',
  reasonLabel: 'Why is it going back?',
  reasonPlaceholder: 'Choose a reason',
  reasons: {
    changed_mind: 'I changed my mind',
    too_small: 'Smaller than I expected',
    too_large: 'Larger than I expected',
    not_as_described: 'Not what the page described',
    damaged: 'It arrived damaged',
    wrong_item: 'A different item arrived',
    other: 'Something else',
  },
  noteLabel: 'Anything we should know? (optional)',
  noteHint: 'One sentence helps the smith who checks the parcel.',
  refundTitle: 'Your refund',
  refundAmount: 'Refund',
  refundNothing: 'Tick an item to see the amount.',
  refundTo: {
    card: 'Back to the card you paid with.',
    blik: 'Back to the bank account behind your BLIK payment.',
  },
  refundTiming: 'We send it the day the parcel reaches us. Banks usually show it within 3 to 5 working days.',
  shippingFree: 'The return label is free.',
  windowNote: (d) => `You can send it back until ${d}, 30 days from delivery.`,
  submit: 'Request the return',
  errorLines: 'Tick at least one item to return.',
  errorEngraved: 'An engraved item does not come back for this reason. Untick it, or send it back in a return of its own when it is damaged, wrong or not as described.',
  errorReason: 'Choose a reason. It tells us what to look at.',
  errorSubmit: 'The return did not go through',
  errorSubmitBody: 'Nothing was sent. Try again in a moment.',
  blockedTitle: 'This order cannot be returned',
  blocked: {
    pending: 'It has not been paid yet, so there is nothing to send back.',
    paid: 'It has not reached you yet. Once it arrives, you can return it here for 30 days.',
    fulfilled: 'It has not reached you yet. Once it arrives, you can return it here for 30 days.',
    refunded: 'It has already been refunded in full.',
    chargeback: 'The payment is disputed with your bank. Returns are paused until the bank decides.',
    cancelled: 'It was cancelled before it left the forge, so nothing was sent.',
  },
  windowClosed: (d) => `The 30-day return window closed on ${d}. If something is wrong with the piece, write to us anyway.`,
  alreadyTitle: 'A return is already open for this order',
  alreadyBody: 'You can follow it, and the refund, on its own page.',
  alreadyLink: 'See the return',
  contact: 'Write to us',
  notFoundOrder: 'We cannot find this order',
  notFoundOrderBody: 'It may belong to another account, or the link is incomplete.',
  loading: 'Loading the return',
  statusTitle: (n) => `Return for ${n}`,
  statusTitleBare: 'Your return',
  requestedOn: (d) => `Requested ${d}`,
  progressTitle: 'Where it is now',
  progressLabel: 'Return progress',
  states: {
    requested: 'Return requested',
    label_sent: 'Return label sent',
    in_transit: 'On its way back',
    received: 'Received and checked',
    refund_in_progress: 'Refund on its way',
    refunded: 'Money returned',
    rejected: 'Return declined',
  },
  stateDetail: {
    requested: 'We are preparing the label. It usually takes a minute.',
    label_sent: 'The label is in your inbox and below. The parcel is the next step.',
    in_transit: 'The carrier has the parcel.',
    received: 'The smith is checking the pieces.',
    refund_in_progress: 'Stripe has the refund. Your bank is booking it.',
    refunded: 'The money is back where it came from.',
    rejected: 'We could not accept the return. The reason is in the email we sent.',
  },
  nowTitle: 'What to do now',
  now: {
    requested: 'Nothing yet. The label appears here in a moment.',
    label_sent: 'Pack the items and send them with the code below.',
    in_transit: 'Nothing. We check the parcel when it arrives, usually within 2 working days.',
    received: 'Nothing. The refund follows within one working day.',
    refund_in_progress: 'Nothing. Banks usually show a refund within 3 to 5 working days.',
    refunded: 'Nothing left to do. Thank you for giving the piece a fair try.',
    rejected: 'If you think we got it wrong, write to us and a person will look again.',
  },
  labelCode: 'Return code',
  copy: 'Copy code',
  copied: 'Code copied',
  copyFailed: 'Copying did not work. Select the code and copy it by hand.',
  labelSteps: [
    'Pack the items in any sturdy box, blades wrapped in paper or cloth.',
    'At a parcel locker choose "Send with a code" and type the code in. No printer needed.',
    'Or show the code to the courier when they come by.',
  ],
  labelDeadline: 'Send it within 14 days so the code stays valid.',
  linesTitle: 'Items in this return',
  qty: (n) => `${n} pcs`,
  reasonTitle: 'Reason',
  refundDone: 'Refunded',
  orderLink: 'Go to the order',
  notFoundReturn: 'We cannot find this return',
  notFoundReturnBody: 'It may belong to another account, or the link is incomplete.',
  unknownItem: 'Item from the order',
  hoodRequested: 'The shop asked Swarog to open a return',
  hoodPicking: 'Swarog asked Odoo for an incoming return and a label',
};

const pl: ReturnsDict = {
  backToOrder: 'Wróć do zamówienia',
  backToOrders: 'Twoje zamówienia',
  requestTitle: (n) => `Zwrot z zamówienia ${n}`,
  requestLead: 'Dwie drogi, jeden efekt: darmowa etykieta zwrotna i pieniądze z powrotem tam, skąd przyszły.',
  waysLabel: 'Sposób zgłoszenia zwrotu',
  wayForm: 'Formularz',
  wayGuided: 'Rozmowa',
  formTitle: 'Formularz',
  formLead: 'Zaznacz, co wraca, napisz dlaczego, a etykieta zaraz będzie gotowa.',
  guidedTitle: 'Z asystentem sklepu',
  guidedLead: 'Opisz własnymi słowami, co się stało. Asystent wypełni ten sam formularz, a ty go zatwierdzisz.',
  linesLegend: 'Co wraca do kuźni',
  qtyLabel: (name) => `Liczba sztuk: ${name}`,
  decrease: 'O jedną mniej',
  increase: 'O jedną więcej',
  qtyMax: (n) => (n === 1 ? 'W zamówieniu była tylko jedna sztuka' : `W zamówieniu było ${n} szt.`),
  bought: (n) => `${n} szt. w zamówieniu`,
  engraved: 'Grawer zrobiony na zamówienie: tę sztukę można odesłać tylko wtedy, gdy jest uszkodzona, niewłaściwa lub niezgodna z opisem.',
  reasonLabel: 'Powód zwrotu',
  reasonPlaceholder: 'Wybierz powód',
  reasons: {
    changed_mind: 'Zmiana decyzji',
    too_small: 'Mniejsze, niż się wydawało',
    too_large: 'Większe, niż się wydawało',
    not_as_described: 'Niezgodne z opisem',
    damaged: 'Przyszło uszkodzone',
    wrong_item: 'Przyszło coś innego',
    other: 'Inny powód',
  },
  noteLabel: 'Coś, o czym warto wiedzieć? (opcjonalnie)',
  noteHint: 'Jedno zdanie pomoże kowalowi, który sprawdzi paczkę.',
  refundTitle: 'Zwrot pieniędzy',
  refundAmount: 'Do zwrotu',
  refundNothing: 'Zaznacz produkt, a pokażemy kwotę.',
  refundTo: {
    card: 'Na kartę, którą opłacono zamówienie.',
    blik: 'Na konto bankowe, z którego poszła płatność BLIK.',
  },
  refundTiming: 'Wysyłamy go w dniu, w którym paczka do nas dotrze. Banki księgują zwrot zwykle w 3–5 dni roboczych.',
  shippingFree: 'Etykieta zwrotna jest bezpłatna.',
  windowNote: (d) => `Na odesłanie jest czas do ${d}, czyli 30 dni od doręczenia.`,
  submit: 'Zgłoś zwrot',
  errorLines: 'Zaznacz co najmniej jeden produkt do zwrotu.',
  errorEngraved: 'Z tego powodu nie można odesłać sztuki z grawerem. Odznacz ją albo zgłoś w osobnym zwrocie, gdy jest uszkodzona, niewłaściwa lub niezgodna z opisem.',
  errorReason: 'Wybierz powód. Dzięki temu wiemy, na co zwrócić uwagę.',
  errorSubmit: 'Nie udało się zgłosić zwrotu',
  errorSubmitBody: 'Nic nie zostało wysłane. Spróbuj ponownie za chwilę.',
  blockedTitle: 'Tego zamówienia nie można zwrócić',
  blocked: {
    pending: 'Zamówienie nie jest jeszcze opłacone, więc nie ma czego odsyłać.',
    paid: 'Paczka jeszcze nie dotarła. Po doręczeniu zwrot można zgłosić tutaj przez 30 dni.',
    fulfilled: 'Paczka jeszcze nie dotarła. Po doręczeniu zwrot można zgłosić tutaj przez 30 dni.',
    refunded: 'Całe zamówienie zostało już zwrócone.',
    chargeback: 'Płatność jest sporna w banku. Zwroty czekają, aż bank podejmie decyzję.',
    cancelled: 'Zamówienie anulowano, zanim opuściło kuźnię, więc nic nie zostało wysłane.',
  },
  windowClosed: (d) => `Termin 30 dni na zwrot minął ${d}. Jeśli z wyrobem jest coś nie tak, i tak do nas napisz.`,
  alreadyTitle: 'Dla tego zamówienia trwa już zwrot',
  alreadyBody: 'Jego postęp i zwrot pieniędzy widać na osobnej stronie.',
  alreadyLink: 'Zobacz zwrot',
  contact: 'Napisz do nas',
  notFoundOrder: 'Nie znaleźliśmy tego zamówienia',
  notFoundOrderBody: 'Może należy do innego konta albo link jest niepełny.',
  loading: 'Wczytywanie zwrotu',
  statusTitle: (n) => `Zwrot z zamówienia ${n}`,
  statusTitleBare: 'Twój zwrot',
  requestedOn: (d) => `Zgłoszono ${d}`,
  progressTitle: 'Na jakim etapie jest zwrot',
  progressLabel: 'Postęp zwrotu',
  states: {
    requested: 'Zgłoszono zwrot',
    label_sent: 'Etykieta zwrotna wysłana',
    in_transit: 'Paczka w drodze do kuźni',
    received: 'Odebrana i sprawdzona',
    refund_in_progress: 'Zwrot pieniędzy w drodze',
    refunded: 'Pieniądze zwrócone',
    rejected: 'Zwrot odrzucony',
  },
  stateDetail: {
    requested: 'Przygotowujemy etykietę. Zwykle trwa to minutę.',
    label_sent: 'Etykieta jest w skrzynce e-mail i poniżej. Teraz kolej na paczkę.',
    in_transit: 'Paczka jest już u przewoźnika.',
    received: 'Kowal sprawdza wyroby.',
    refund_in_progress: 'Zwrot jest w Stripe. Bank go księguje.',
    refunded: 'Pieniądze wróciły tam, skąd przyszły.',
    rejected: 'Nie mogliśmy przyjąć zwrotu. Powód jest w wysłanym e-mailu.',
  },
  nowTitle: 'Co teraz',
  now: {
    requested: 'Na razie nic. Etykieta pojawi się tu za chwilę.',
    label_sent: 'Zapakuj produkty i nadaj paczkę z kodem poniżej.',
    in_transit: 'Nic. Sprawdzimy paczkę po dotarciu, zwykle w ciągu 2 dni roboczych.',
    received: 'Nic. Zwrot pieniędzy wyślemy w ciągu jednego dnia roboczego.',
    refund_in_progress: 'Nic. Banki pokazują zwrot zwykle w 3–5 dni roboczych.',
    refunded: 'Wszystko załatwione. Dziękujemy za uczciwą próbę.',
    rejected: 'Jeśli to pomyłka, napisz do nas, a ktoś z zespołu sprawdzi sprawę jeszcze raz.',
  },
  labelCode: 'Kod zwrotu',
  copy: 'Kopiuj kod',
  copied: 'Kod skopiowany',
  copyFailed: 'Kopiowanie nie zadziałało. Zaznacz kod i skopiuj go ręcznie.',
  labelSteps: [
    'Zapakuj produkty w solidne pudełko, ostrza owiń papierem lub materiałem.',
    'W paczkomacie wybierz „Nadaj z kodem” i wpisz kod. Drukarka nie jest potrzebna.',
    'Albo pokaż kod kurierowi, gdy przyjedzie.',
  ],
  labelDeadline: 'Nadaj paczkę w ciągu 14 dni, wtedy kod jest ważny.',
  linesTitle: 'Produkty w tym zwrocie',
  qty: (n) => `${n} szt.`,
  reasonTitle: 'Powód',
  refundDone: 'Zwrócono',
  orderLink: 'Przejdź do zamówienia',
  notFoundReturn: 'Nie znaleźliśmy tego zwrotu',
  notFoundReturnBody: 'Może należy do innego konta albo link jest niepełny.',
  unknownItem: 'Produkt z zamówienia',
  hoodRequested: 'Sklep poprosił Swarog o otwarcie zwrotu',
  hoodPicking: 'Swarog poprosił Odoo o przyjęcie zwrotu i etykietę',
};

export const returnsText = { en, pl };

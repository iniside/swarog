export interface ExplainCtx {
  number: string;
  placed: string;
  items: string;
  due: string;
  paid: string;
  refunded: string;
  received: string;
  method: string;
  confirmed: string;
  carrier: string;
  tracking: string;
  eta: string;
  delivered: string;
  returnBy: string;
}

type Line = (c: ExplainCtx) => string;

export type HappenedKey =
  | 'pending'
  | 'paid'
  | 'fulfilled'
  | 'refunded'
  | 'chargeback'
  | 'cancelled'
  | 'out_of_stock_after_payment'
  | 'late_payment_revived'
  | 'refund_in_progress'
  | 'amount_mismatch';
export type NextKey =
  | 'pending'
  | 'awaiting'
  | 'shipped_tracking'
  | 'shipped_plain'
  | 'parcel_ready'
  | 'parcel_failed'
  | 'parcel_returning'
  | 'parcel_returned'
  | 'delivered'
  | 'ship_cancelled'
  | 'refunded'
  | 'chargeback'
  | 'cancelled'
  | 'oos_refund'
  | 'oos_wait'
  | 'oos_open'
  | 'revived'
  | 'refund_in_progress'
  | 'mismatch_open'
  | 'chosen';
export type TodoKey = 'nothing' | 'parcel_ready' | 'parcel_failed' | 'pending' | 'delivered' | 'chargeback' | 'cancelled' | 'oos_open' | 'mismatch_open' | 'refund';

export type ReasonId = 'mind' | 'damaged' | 'described' | 'wrong' | 'fit' | 'late';

interface AgentCareText {
  agent: string;
  you: string;
  rescue: {
    expiringTitle: string;
    expiringReason: string;
    toPayment: string;
    keep: string;
    kept: string;
    keptPlain: string;
    goneTitle: (name: string) => string;
    goneReason: (name: string) => string;
    goneNone: (name: string) => string;
    changed: string;
    swap: string;
    remove: string;
    see: string;
    swapped: (name: string) => string;
    removed: (name: string) => string;
    undo: string;
    undone: string;
    capped: (n: number) => string;
    swapPlain: string;
    removePlain: string;
  };
  explain: {
    title: string;
    badge: string;
    thinking: string;
    happened: string;
    next: string;
    todo: string;
    hide: string;
    show: string;
    followUp: string;
    prefill: (number: string) => string;
    loading: string;
    card: string;
    blik: string;
    soon: string;
    happenedText: Record<HappenedKey, Line>;
    nextText: Record<NextKey, Line>;
    todoText: Record<TodoKey, Line>;
  };
  returns: {
    title: string;
    thinking: string;
    askItems: (number: string) => string;
    noItems: string;
    continue: string;
    pickAtLeastOne: string;
    askReason: string;
    reasons: Record<ReasonId, string>;
    askResolution: string;
    refund: string;
    exchange: string;
    refundHint: (amount: string) => string;
    exchangeHint: string;
    summaryIntro: string;
    summaryItems: string;
    summaryReason: string;
    summaryOutcome: string;
    summaryRefund: (amount: string) => string;
    summaryExchange: string;
    summaryShipping: string;
    summaryShippingBody: string;
    confirm: string;
    change: string;
    sending: string;
    failedTitle: string;
    failedBody: string;
    retry: string;
    done: (id: string) => string;
    doneBody: string;
    track: string;
    itemsPick: (names: string) => string;
    draftedPlain: string;
    createdPlain: string;
    exchangeNote: string;
  };
}

const en: AgentCareText = {
  agent: 'KOVAN assistant',
  you: 'You',
  rescue: {
    expiringTitle: 'Your reservation is about to run out',
    expiringReason: 'We are holding these pieces for a few more minutes. Pay now, or ask us to keep your place a little longer.',
    toPayment: 'Go to payment',
    keep: 'Keep my place',
    kept: 'Done. We asked the warehouse to hold your items a little longer. The timer above shows the new time.',
    keptPlain: 'The assistant asked to extend the reservation',
    goneTitle: (name) => `${name} sold out while you were checking out`,
    goneReason: (name) => `Someone else bought the last ${name}. Here is the closest one we still have on the shelf.`,
    goneNone: (name) => `Someone else bought the last ${name}, and nothing close enough is in stock right now. You can remove it and pay for the rest.`,
    changed: 'Changed',
    swap: 'Swap it',
    remove: 'Remove it',
    see: 'See the product',
    swapped: (name) => `Swapped for ${name}`,
    removed: (name) => `${name} removed from your order`,
    undo: 'Undo',
    undone: 'Undone. Your order is as it was.',
    capped: (n) => `Only ${n} in stock, so the quantity is now ${n}.`,
    swapPlain: 'The assistant swapped a sold-out item for a close substitute',
    removePlain: 'The assistant removed a sold-out item from the order',
  },
  explain: {
    title: 'Your order, explained',
    badge: 'Assistant',
    thinking: 'Reading your order',
    happened: 'What happened',
    next: 'What happens next',
    todo: 'What you need to do',
    hide: 'Hide explanation',
    show: 'Show explanation',
    followUp: 'Ask a follow-up',
    prefill: (number) => `About order ${number}: `,
    loading: 'Loading the explanation',
    card: 'card',
    blik: 'BLIK',
    soon: 'soon',
    happenedText: {
      pending: (c) => `You placed ${c.number} on ${c.placed} and we reserved ${c.items} for you.`,
      paid: (c) => `Stripe confirmed your payment of ${c.paid} on ${c.confirmed}.`,
      fulfilled: (c) => `${c.number} is complete: ${c.items} reached you on ${c.delivered}.`,
      refunded: (c) => `We refunded ${c.refunded} for ${c.number}.`,
      chargeback: (c) => `Your bank reversed the payment of ${c.paid} for ${c.number} after a dispute.`,
      cancelled: (c) => `${c.number} was cancelled because the 35-minute reservation ran out before the payment came in.`,
      out_of_stock_after_payment: (c) => `Your payment of ${c.paid} went through, but the warehouse is short of a product.`,
      late_payment_revived: (c) => `The reservation for ${c.number} ran out and the order was cancelled, then your payment of ${c.paid} arrived after all.`,
      refund_in_progress: (c) => `We started a refund of ${c.refunded} for ${c.number}.`,
      amount_mismatch: (c) => `Stripe confirmed ${c.received} for ${c.number}, but the order total is ${c.due}.`,
    },
    nextText: {
      pending: () => 'The order counts as paid only when Stripe confirms the payment in the background. That usually takes a few seconds.',
      awaiting: (c) => `We are packing ${c.items}. ${c.carrier} picks the parcel up next and it should reach you by ${c.eta}.`,
      shipped_tracking: (c) => `It left the forge with ${c.carrier}, tracking number ${c.tracking}. Expected by ${c.eta}.`,
      shipped_plain: (c) => `It left the forge with ${c.carrier}. The carrier has not given us a tracking number yet; it appears here as soon as it does.`,
      parcel_ready: (c) => `${c.carrier} has your parcel waiting for you.`,
      parcel_failed: (c) => `${c.carrier} could not hand the parcel over. They try again or leave it where you can collect it.`,
      parcel_returning: (c) => `${c.carrier} is bringing the parcel back to us. When it is back, we decide about returning your money.`,
      parcel_returned: () => 'The parcel came back to us. We decide about returning your money.',
      delivered: (c) => `${c.carrier} delivered it on ${c.delivered}. Nothing else is planned.`,
      ship_cancelled: (c) => `The shipment was cancelled, so we return ${c.paid} to your ${c.method}.`,
      refunded: (c) => `The money is on its way back to your ${c.method}. Banks usually show it within 3 to 5 working days.`,
      chargeback: () => 'Your bank now decides the dispute. We sent them the order and delivery details, and the order is on hold meanwhile.',
      cancelled: () => 'The items went back on the shelf and nothing was charged.',
      oos_refund: (c) => `We are sending the money for the whole order back to your ${c.method}.`,
      oos_wait: () => 'You chose to wait. The order goes out once the product is there. Until then you can still take the money for the whole order back.',
      oos_open: () => 'The order may be delayed. You can wait, or take the money for the whole order back.',
      revived: () => 'We revived the order instead of refunding it: everything was still in stock, so it is packed as normal.',
      refund_in_progress: (c) => `Stripe passes the refund to your bank. It usually shows on your ${c.method} statement within 3 to 5 working days.`,
      mismatch_open: () => 'That payment did not pay the order, so nothing is sent.',
      chosen: () => 'The return of that payment was asked for. This page says when it is made.',
    },
    todoText: {
      nothing: () => 'Nothing. We will write if anything changes.',
      parcel_ready: () => 'Collect it. How, and until when it waits, is in the message from the carrier.',
      parcel_failed: () => 'Look for a message or a note from the carrier: it says when they try again or where the parcel waits.',
      pending: () => 'Nothing, unless the payment page was closed before paying. Then pay again from this order.',
      delivered: (c) => `Nothing. If something is not right, you can return it until ${c.returnBy}.`,
      chargeback: () => 'If the dispute was a mistake, tell your bank. Otherwise, nothing.',
      cancelled: () => 'Nothing. If you still want these pieces, put them in the cart again.',
      oos_open: () => 'Choose on this page: waiting, or the money back. If you do nothing, the order waits.',
      mismatch_open: (c) => `Ask for the ${c.received} back on this page.`,
      refund: () => 'Nothing. If the money has not appeared after 5 working days, write to us.',
    },
  },
  returns: {
    title: 'Return with the assistant',
    thinking: 'Thinking',
    askItems: (number) => `Which pieces from ${number} would you like to send back?`,
    noItems: 'There is nothing in this order that can be returned.',
    continue: 'Continue',
    pickAtLeastOne: 'Pick at least one piece.',
    askReason: 'Thanks. What is the reason? It helps us at the forge.',
    reasons: {
      mind: 'Change of mind',
      damaged: 'Arrived damaged',
      described: 'Not as described',
      wrong: 'Wrong item or variant',
      fit: 'Does not suit my needs',
      late: 'Arrived too late',
    },
    askResolution: 'Would you prefer your money back, or the same piece again?',
    refund: 'Refund',
    exchange: 'Exchange',
    refundHint: (amount) => `${amount} back to the original payment method`,
    exchangeHint: 'The same piece, sent once yours reaches us',
    summaryIntro: 'Here is what I will send. Nothing happens until you confirm.',
    summaryItems: 'Pieces',
    summaryReason: 'Reason',
    summaryOutcome: 'Outcome',
    summaryRefund: (amount) => `Refund of ${amount}`,
    summaryExchange: 'Exchange for the same piece, no extra charge',
    summaryShipping: 'Sending it back',
    summaryShippingBody: 'A free return label for any parcel locker. It arrives by email right after you confirm.',
    confirm: 'Confirm the return',
    change: 'Change',
    sending: 'Sending the return request',
    failedTitle: 'The return did not go through',
    failedBody: 'Our system did not answer. Nothing was registered, so you can safely try again.',
    retry: 'Try again',
    done: (id) => `Return ${id} is registered.`,
    doneBody: 'The label is in your inbox. Drop the parcel at any parcel locker within 14 days.',
    track: 'See the return',
    itemsPick: (names) => names,
    draftedPlain: 'The assistant prepared a return for confirmation',
    createdPlain: 'A return was registered and a parcel-locker label issued',
    exchangeNote: 'exchange',
  },
};

const pl: AgentCareText = {
  agent: 'Asystent KOVAN',
  you: 'Ty',
  rescue: {
    expiringTitle: 'Rezerwacja zaraz wygaśnie',
    expiringReason: 'Trzymamy te przedmioty jeszcze kilka minut. Można zapłacić teraz albo poprosić o dłuższe przytrzymanie miejsca.',
    toPayment: 'Przejdź do płatności',
    keep: 'Przytrzymaj moje miejsce',
    kept: 'Gotowe. Poprosiliśmy magazyn o dłuższe przytrzymanie produktów. Nowy czas widać na liczniku powyżej.',
    keptPlain: 'Asystent poprosił o przedłużenie rezerwacji',
    goneTitle: (name) => `${name} wyprzedał się w trakcie zamawiania`,
    goneReason: (name) => `Ktoś kupił ostatni egzemplarz: ${name}. Oto najbliższy zamiennik, który wciąż mamy na półce.`,
    goneNone: (name) => `Ktoś kupił ostatni egzemplarz: ${name}, a nic podobnego nie ma teraz w magazynie. Można go usunąć i zapłacić za resztę.`,
    changed: 'Zmiana',
    swap: 'Zamień',
    remove: 'Usuń',
    see: 'Zobacz produkt',
    swapped: (name) => `Zamieniono na: ${name}`,
    removed: (name) => `Usunięto z zamówienia: ${name}`,
    undo: 'Cofnij',
    undone: 'Cofnięto. Zamówienie wygląda jak wcześniej.',
    capped: (n) => `W magazynie jest tylko ${n} szt., więc tyle teraz jest w zamówieniu.`,
    swapPlain: 'Asystent zamienił wyprzedany produkt na bliski zamiennik',
    removePlain: 'Asystent usunął wyprzedany produkt z zamówienia',
  },
  explain: {
    title: 'Zamówienie w prostych słowach',
    badge: 'Asystent',
    thinking: 'Czytam zamówienie',
    happened: 'Co się stało',
    next: 'Co dalej',
    todo: 'Co trzeba zrobić',
    hide: 'Zwiń wyjaśnienie',
    show: 'Pokaż wyjaśnienie',
    followUp: 'Zapytaj o więcej',
    prefill: (number) => `W sprawie zamówienia ${number}: `,
    loading: 'Ładuję wyjaśnienie',
    card: 'karta',
    blik: 'BLIK',
    soon: 'wkrótce',
    happenedText: {
      pending: (c) => `Zamówienie ${c.number} złożono ${c.placed}; zarezerwowaliśmy: ${c.items}.`,
      paid: (c) => `Stripe potwierdził płatność ${c.paid} w dniu ${c.confirmed}.`,
      fulfilled: (c) => `Zamówienie ${c.number} jest zakończone: ${c.items} dotarło ${c.delivered}.`,
      refunded: (c) => `Zwróciliśmy ${c.refunded} za zamówienie ${c.number}.`,
      chargeback: (c) => `Bank cofnął płatność ${c.paid} za zamówienie ${c.number} po zgłoszeniu reklamacji.`,
      cancelled: (c) => `Zamówienie ${c.number} anulowano, bo 35-minutowa rezerwacja minęła przed wpłatą.`,
      out_of_stock_after_payment: (c) => `Płatność ${c.paid} przeszła, ale w magazynie brakuje produktu.`,
      late_payment_revived: (c) => `Rezerwacja zamówienia ${c.number} minęła i zamówienie anulowano, a potem jednak dotarła płatność ${c.paid}.`,
      refund_in_progress: (c) => `Rozpoczęliśmy zwrot ${c.refunded} za zamówienie ${c.number}.`,
      amount_mismatch: (c) => `Stripe potwierdził wpłatę ${c.received} za zamówienie ${c.number}, a jego wartość to ${c.due}.`,
    },
    nextText: {
      pending: () => 'Zamówienie jest opłacone dopiero wtedy, gdy Stripe potwierdzi płatność w tle. Zwykle trwa to kilka sekund.',
      awaiting: (c) => `Pakujemy: ${c.items}. Paczkę odbierze ${c.carrier}; powinna dotrzeć do ${c.eta}.`,
      shipped_tracking: (c) => `Paczka wyjechała z kuźni z ${c.carrier}, numer przesyłki ${c.tracking}. Spodziewana do ${c.eta}.`,
      shipped_plain: (c) => `Paczka wyjechała z kuźni z ${c.carrier}. Przewoźnik nie podał jeszcze numeru przesyłki; pojawi się tutaj, gdy tylko go dostaniemy.`,
      parcel_ready: (c) => `Paczka czeka na odbiór, dostarcza ją ${c.carrier}.`,
      parcel_failed: (c) => `${c.carrier} nie mógł przekazać paczki. Spróbuje ponownie albo zostawi ją w miejscu, z którego można ją odebrać.`,
      parcel_returning: (c) => `Paczka wraca do nas z ${c.carrier}. Gdy będzie na miejscu, zdecydujemy o zwrocie pieniędzy.`,
      parcel_returned: () => 'Paczka wróciła do nas. Zdecydujemy o zwrocie pieniędzy.',
      delivered: (c) => `${c.carrier} doręczył paczkę ${c.delivered}. Nic więcej nie jest zaplanowane.`,
      ship_cancelled: (c) => `Wysyłkę anulowano, więc ${c.paid} wraca tą samą metodą płatności (${c.method}).`,
      refunded: (c) => `Pieniądze wracają tą samą metodą płatności (${c.method}). Banki pokazują je zwykle w ciągu 3–5 dni roboczych.`,
      chargeback: () => 'O reklamacji decyduje teraz bank. Przekazaliśmy mu dane zamówienia i doręczenia, a zamówienie czeka do rozstrzygnięcia.',
      cancelled: () => 'Produkty wróciły na półkę i nic nie zostało pobrane.',
      oos_refund: (c) => `Zwracamy pieniądze za całe zamówienie tą samą metodą płatności (${c.method}).`,
      oos_wait: () => 'Wybrano czekanie. Zamówienie wyjedzie, gdy produkt będzie dostępny. Do tego czasu można jeszcze odzyskać pieniądze za całe zamówienie.',
      oos_open: () => 'Zamówienie może się opóźnić. Można poczekać albo odzyskać pieniądze za całe zamówienie.',
      revived: () => 'Zamiast zwracać pieniądze, przywróciliśmy zamówienie: wszystko było jeszcze w magazynie, więc pakujemy je normalnie.',
      refund_in_progress: (c) => `Stripe przekazuje zwrot do banku. Zwykle widać go na wyciągu (${c.method}) w ciągu 3–5 dni roboczych.`,
      mismatch_open: () => 'Ta płatność nie opłaciła zamówienia, więc nic nie zostanie wysłane.',
      chosen: () => 'Zlecono zwrot tej płatności. Ta strona pokaże, kiedy zostanie wykonany.',
    },
    todoText: {
      nothing: () => 'Nic. Napiszemy, jeśli coś się zmieni.',
      parcel_ready: () => 'Odbierz paczkę. Jak to zrobić i do kiedy czeka, podaje wiadomość od przewoźnika.',
      parcel_failed: () => 'Poszukaj wiadomości lub kartki od przewoźnika: podaje, kiedy będzie następna próba albo gdzie czeka paczka.',
      pending: () => 'Nic, chyba że strona płatności została zamknięta przed zapłatą. Wtedy wystarczy zapłacić ponownie z poziomu tego zamówienia.',
      delivered: (c) => `Nic. Jeśli coś jest nie tak, zwrot jest możliwy do ${c.returnBy}.`,
      chargeback: () => 'Jeśli reklamacja to pomyłka, wystarczy dać znać bankowi. W przeciwnym razie nic.',
      cancelled: () => 'Nic. Jeśli te przedmioty są nadal potrzebne, wystarczy znowu dodać je do koszyka.',
      oos_open: () => 'Wybór jest na tej stronie: czekanie albo zwrot pieniędzy. Bez wyboru zamówienie czeka.',
      mismatch_open: (c) => `Na tej stronie można poprosić o zwrot kwoty ${c.received}.`,
      refund: () => 'Nic. Jeśli pieniądze nie pojawią się po 5 dniach roboczych, prosimy o wiadomość.',
    },
  },
  returns: {
    title: 'Zwrot z asystentem',
    thinking: 'Zastanawiam się',
    askItems: (number) => `Które przedmioty z zamówienia ${number} mają wrócić do nas?`,
    noItems: 'W tym zamówieniu nie ma niczego, co można zwrócić.',
    continue: 'Dalej',
    pickAtLeastOne: 'Wybierz przynajmniej jeden przedmiot.',
    askReason: 'Dziękuję. Jaki jest powód zwrotu? To pomaga nam w kuźni.',
    reasons: {
      mind: 'Zmiana decyzji',
      damaged: 'Dotarło uszkodzone',
      described: 'Inne niż w opisie',
      wrong: 'Przyszedł inny produkt lub wariant',
      fit: 'Nie spełnia oczekiwań',
      late: 'Dotarło za późno',
    },
    askResolution: 'Zwrot pieniędzy czy ten sam przedmiot jeszcze raz?',
    refund: 'Zwrot pieniędzy',
    exchange: 'Wymiana',
    refundHint: (amount) => `${amount} wraca tą samą metodą płatności`,
    exchangeHint: 'Ten sam przedmiot, wysłany, gdy paczka do nas dotrze',
    summaryIntro: 'Oto co wyślę. Nic się nie stanie bez potwierdzenia.',
    summaryItems: 'Przedmioty',
    summaryReason: 'Powód',
    summaryOutcome: 'Rozwiązanie',
    summaryRefund: (amount) => `Zwrot ${amount}`,
    summaryExchange: 'Wymiana na ten sam przedmiot, bez dopłaty',
    summaryShipping: 'Jak odesłać',
    summaryShippingBody: 'Bezpłatna etykieta zwrotna do dowolnego paczkomatu. Przyjdzie mailem zaraz po potwierdzeniu.',
    confirm: 'Potwierdź zwrot',
    change: 'Zmień',
    sending: 'Wysyłam zgłoszenie zwrotu',
    failedTitle: 'Zwrot nie przeszedł',
    failedBody: 'Nasz system nie odpowiedział. Nic nie zostało zapisane, więc można bezpiecznie spróbować ponownie.',
    retry: 'Spróbuj ponownie',
    done: (id) => `Zwrot ${id} jest zarejestrowany.`,
    doneBody: 'Etykieta jest już w skrzynce mailowej. Paczkę można nadać w dowolnym paczkomacie w ciągu 14 dni.',
    track: 'Zobacz zwrot',
    itemsPick: (names) => names,
    draftedPlain: 'Asystent przygotował zwrot do potwierdzenia',
    createdPlain: 'Zarejestrowano zwrot i wystawiono etykietę do paczkomatu',
    exchangeNote: 'wymiana',
  },
};

export const agentCareText = { en, pl };

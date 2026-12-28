const en = {
  final: 'You cannot undo this decision.',
  approveEffect: (total: string) => `The buyer may then order exactly these products for at most ${total} net, within 7 days, and pays for the order. Nothing is reserved until then.`,
  commentOptional: 'Optional. The buyer sees it.',
  cancel: 'Cancel',
  close: 'Close',
  commentMissing: 'Write a comment first.',
  onlyManager: 'Only the company manager can approve, reject or send a request back.',
  received: 'Decisions you received',
  noDecisions: 'No decisions yet. They appear here as soon as Marek decides.',
  by: 'Decided by',
  at: 'When',
  managerComment: 'Comment:',
  noComment: 'No comment.',
  quantity: (n: number) => `${n} pcs`,
  totalNet: 'Total net',
  limitNone: 'no limit set',
  requestId: (id: string) => `Request ${id}`,
};

export type ApprovalsText = typeof en;

const pl: ApprovalsText = {
  final: 'Tej decyzji nie można cofnąć.',
  approveEffect: (total) => `Kupujący będzie mógł przez 7 dni zamówić dokładnie te produkty najwyżej za ${total} netto i sam za nie zapłaci. Do tego czasu nic nie jest zarezerwowane.`,
  commentOptional: 'Nieobowiązkowy. Zobaczy go kupujący.',
  cancel: 'Anuluj',
  close: 'Zamknij',
  commentMissing: 'Najpierw wpisz komentarz.',
  onlyManager: 'Tylko kierownik firmy może zaakceptować, odrzucić albo odesłać prośbę do poprawy.',
  received: 'Otrzymane decyzje',
  noDecisions: 'Na razie brak decyzji. Pojawią się tu, gdy tylko Marek zdecyduje.',
  by: 'Kto zdecydował',
  at: 'Kiedy',
  managerComment: 'Komentarz:',
  noComment: 'Bez komentarza.',
  quantity: (n) => `${n} szt.`,
  totalNet: 'Razem netto',
  limitNone: 'bez ustalonego limitu',
  requestId: (id) => `Prośba ${id}`,
};

export const approvalsText = { en, pl };

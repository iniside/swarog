const en = {
  undo: 'Undo',
  undone: 'Decision undone. The request waits again.',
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
  undo: 'Cofnij',
  undone: 'Decyzja cofnięta. Prośba znowu czeka.',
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

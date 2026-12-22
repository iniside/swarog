import { clock } from '../state/clock';
import type { ContactMessage, ContactReceipt, FaqGroup, HelpApi } from './contract/help';
import { respond } from './mock/control';
import { ApiError } from './error';
import { contactSeed, faqSeed } from './mock/seed/help';

let sent = 0;

export const help: HelpApi = {
  faq: () => respond<FaqGroup[]>(() => faqSeed, []),
  contact: () => respond(() => contactSeed),
  send: (message: ContactMessage) =>
    respond<ContactReceipt>(() => {
      if (!message.email.includes('@') || message.message.trim().length === 0) throw new ApiError('Invalid', 'The message is incomplete.');
      sent += 1;
      return { reference: `KV-MSG-${String(400 + sent).padStart(4, '0')}`, receivedAt: clock.now() };
    }),
};

export function faqCount(groups: FaqGroup[]): number {
  return groups.reduce((n, g) => n + g.items.length, 0);
}

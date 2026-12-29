/** An order that is a present (`api/shipping`: `Present`), what the checkout holds of it, and why an order does not take one. */
import { hasUnseen } from './account/rules';
import { refusalWord } from './quote';

/** The fixed words a refusal about a present starts with (`api/shipping`: `PRESENT_*`). */
const WORDS = ['present_fixed', 'present_not_allowed', 'present_message_refused', 'present_day_refused'] as const;
export type PresentWord = (typeof WORDS)[number];
export const presentWord = (reason: string) => WORDS.find((word) => word === refusalWord(reason));

/** In characters, trimmed. */
export const MAX_MESSAGE = 300;
/** The last wished day, in days from today; the first is tomorrow. */
const MAX_DAYS = 60;
const DAY_MS = 86_400_000;

/** As it is sent and answered. One with nothing in it is no present. */
export interface Present {
  message: string;
  /** `YYYY-MM-DD`. */
  wished_day?: string;
  hide_prices: boolean;
}

/** As it is typed. What was typed stays while `on` is taken back. */
export interface PresentDraft {
  on: boolean;
  message: string;
  /** Empty for none. */
  day: string;
  hidePrices: boolean;
}

export const NO_PRESENT: PresentDraft = { on: false, message: '', day: '', hidePrices: true };

export function isPresentDraft(value: unknown): value is PresentDraft {
  if (typeof value !== 'object' || value === null) return false;
  const v = value as Record<string, unknown>;
  return typeof v.on === 'boolean' && typeof v.message === 'string' && typeof v.day === 'string' && typeof v.hidePrices === 'boolean';
}

export const draftOf = (present?: Present): PresentDraft | undefined => present && { on: true, message: present.message, day: present.wished_day ?? '', hidePrices: present.hide_prices };

const messageOf = ({ message }: PresentDraft) => message.replace(/\r\n/g, '\n').trim();
export const lettersLeft = (draft: PresentDraft) => MAX_MESSAGE - [...messageOf(draft)].length;

/** What to send. Undefined, where nothing was said about it here, leaves the order the present it has; an empty one takes it away. */
export function presentToSend(draft?: PresentDraft): Present | undefined {
  if (!draft) return undefined;
  if (!draft.on) return { message: '', hide_prices: false };
  return { message: messageOf(draft), ...(draft.day && { wished_day: draft.day }), hide_prices: draft.hidePrices };
}

const isEmpty = ({ message, wished_day: day, hide_prices: hide }: Present) => message === '' && !day && !hide;

/** Whether what is typed is not what the order has. */
export const presentDiffers = (draft: PresentDraft, held?: Present) => JSON.stringify(presentToSend(draft)) !== JSON.stringify(presentToSend(draftOf(held) ?? NO_PRESENT));

/** An older service takes the address, passes over the present and answers none. */
export const presentDropped = (sent: Present | undefined, kept: Present | undefined) => sent !== undefined && !isEmpty(sent) && kept === undefined;

/** The day in Warsaw `ahead` days from now, by which the server counts. */
function warsawDay(ahead: number): string {
  const today = new Intl.DateTimeFormat('sv-SE', { timeZone: 'Europe/Warsaw' }).format(new Date());
  return new Date(Date.parse(`${today}T00:00:00Z`) + ahead * DAY_MS).toISOString().slice(0, 10);
}
export const wishDays = () => ({ first: warsawDay(1), last: warsawDay(MAX_DAYS) });

/** The message of each wrong field by its input's id, in page order. The day the order already `held` is taken also when it has come. */
export function presentErrors(draft: PresentDraft | undefined, held: Present | undefined, x: { nothing: string; tooLong: string; unseen: string; dayWrong: string }) {
  if (!draft?.on) return {};
  const { first, last } = wishDays();
  return {
    'present-message': isEmpty(presentToSend(draft)!) ? x.nothing : lettersLeft(draft) < 0 ? x.tooLong : hasUnseen(messageOf(draft)) ? x.unseen : undefined,
    'present-day': draft.day && draft.day !== held?.wished_day && (draft.day < first || draft.day > last) ? x.dayWrong : undefined,
  };
}

export function readPresent(value: unknown): Present | undefined {
  if (typeof value !== 'object' || value === null) return undefined;
  const { message, wished_day: day, hide_prices: hide } = value as Record<string, unknown>;
  return { message: typeof message === 'string' ? message : '', ...(typeof day === 'string' && { wished_day: day }), hide_prices: hide === true };
}

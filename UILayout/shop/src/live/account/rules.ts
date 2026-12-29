/** Hints after the server's password rule; the server decides. */
export interface Rules {
  length: boolean;
  cases: boolean;
  digit: boolean;
  notEmail: boolean;
}

export const passwordRules = (password: string, email: string): Rules => ({
  length: [...password].length >= 10,
  cases: /\p{Ll}/u.test(password) && /\p{Lu}/u.test(password),
  digit: /[0-9]/.test(password),
  notEmail: password !== '' && password.toLowerCase() !== email.trim().toLowerCase(),
});

/** What sign-in asks of an address: an account made elsewhere may have a domain without a dot. */
export const isAddress = (value: string) => /^[^\s@]+@[^\s@]+$/.test(value.trim());

// Control characters and the hidden ones of shared/invisible-chars.
const UNSEEN = /[\p{Cc}\u{ad}\u{61c}\u{180e}\u{200b}-\u{200f}\u{2028}-\u{202e}\u{2060}-\u{206f}\u{feff}]/gu;

/** As the server accepts a text field: tabs and line breaks become spaces, control and hidden characters go. */
export const clean = (value: string) => value.replace(/[\t\n\r]+/g, ' ').replace(UNSEEN, '').trim();

/** Whether the server refuses the lines for a character nobody sees, as the joiner inside an emoji made of several; tabs and line breaks stand. */
export const hasUnseen = (lines: string) => lines.replace(/[\t\n]/g, '').search(UNSEEN) >= 0;

const bytes = (value: string) => new TextEncoder().encode(value).length;

/** Whether an order's email looks like one mail can be sent to (shared/email-address). A hint: the server decides, and it also judges the name an international domain maps to. */
export function isOrderEmail(value: string): boolean {
  if (value.search(UNSEEN) >= 0) return false;
  const email = value.trim();
  const at = email.indexOf('@');
  if (at < 0) return false;
  const local = email.slice(0, at);
  const domain = email.slice(at + 1);
  return (
    bytes(local) <= 64 &&
    local.split('.').every((part) => /^[\p{Alphabetic}\p{N}!#$%&'*+/=?^_`{|}~-]+$/u.test(part)) &&
    bytes(domain) <= 253 &&
    domain.split('.').every((label) => bytes(label) <= 63 && /^[\p{Alphabetic}\p{N}-]+$/u.test(label) && !label.startsWith('-') && !label.endsWith('-'))
  );
}

/** Registration asks for a dot too. */
export const isEmail = (value: string) => /^[^\s@]+@[^\s@]+\.[^\s@]{2,}$/.test(value.trim());

/** An email a page hands on to the next form; empty without one. */
export function emailIn(state: unknown): string {
  const email = (state as { email?: unknown } | null)?.email;
  return typeof email === 'string' ? email : '';
}

/** The state for a link to the sign-in pages: the page to come back to, and from those pages themselves what they were given. */
export const wayBack = ({ pathname, search, state }: { pathname: string; search: string; state: unknown }): unknown => (/^\/(signin|register)$/.test(pathname) ? state : { from: pathname + search });

/** For a guest who registers: an order they were not shown does not open in the new account either. */
export function afterRegistering(state: unknown): object | null {
  const { notTheGuests, ...rest } = (state ?? {}) as { notTheGuests?: unknown };
  return notTheGuests === true ? { ...rest, from: '/account/orders' } : (state as object | null);
}

/** The page to show after signing in: the one asked for, only when it is a page of this app. */
export function returnPath(state: unknown): string {
  const from = (state as { from?: unknown } | null)?.from;
  if (typeof from !== 'string' || !from.startsWith('/') || from.startsWith('//') || from.includes('\\')) return '/account';
  return /^\/(signin|register|forgot|reset|verify)([/?#]|$)/.test(from) ? '/account' : from;
}

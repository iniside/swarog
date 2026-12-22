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

const MAX_EMAIL_BYTES = 320;

/** An order's email as the server takes it (shared/email-address): one bare address of at most 320 bytes. */
export function isOrderEmail(value: string): boolean {
  if (value.search(UNSEEN) >= 0) return false;
  const email = value.trim();
  if (new TextEncoder().encode(email).length > MAX_EMAIL_BYTES) return false;
  const at = email.indexOf('@');
  if (at < 0) return false;
  const local = email.slice(0, at).split('.');
  const domain = email.slice(at + 1).split('.');
  return (
    local.every((part) => part !== '' && !/[\s@<>()[\]\\,;:"]/.test(part)) &&
    domain.every((label) => /^[\p{Alphabetic}\p{N}-]+$/u.test(label) && !label.startsWith('-') && !label.endsWith('-'))
  );
}

/** Registration asks for a dot too. */
export const isEmail = (value: string) => /^[^\s@]+@[^\s@]+\.[^\s@]{2,}$/.test(value.trim());

/** The page to show after signing in: the one asked for, only when it is a page of this app. */
export function returnPath(state: unknown): string {
  const from = (state as { from?: unknown } | null)?.from;
  if (typeof from !== 'string' || !from.startsWith('/') || from.startsWith('//') || from.includes('\\')) return '/account';
  return /^\/(signin|register|forgot|reset|verify)([/?#]|$)/.test(from) ? '/account' : from;
}

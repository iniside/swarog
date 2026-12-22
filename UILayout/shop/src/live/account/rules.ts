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

/** As the server accepts a text field: tabs and line breaks become spaces, control and hidden characters go (shared/invisible-chars). */
export const clean = (value: string) =>
  value
    .replace(/[\t\n\r]+/g, ' ')
    .replace(/[\p{Cc}\u{ad}\u{61c}\u{180e}\u{200b}-\u{200f}\u{2028}-\u{202e}\u{2060}-\u{206f}\u{feff}]/gu, '')
    .trim();

/** Registration asks for a dot too. */
export const isEmail = (value: string) => /^[^\s@]+@[^\s@]+\.[^\s@]{2,}$/.test(value.trim());

/** The page to show after signing in: the one asked for, only when it is a page of this app. */
export function returnPath(state: unknown): string {
  const from = (state as { from?: unknown } | null)?.from;
  if (typeof from !== 'string' || !from.startsWith('/') || from.startsWith('//') || from.includes('\\')) return '/account';
  return /^\/(signin|register|forgot|reset|verify)([/?#]|$)/.test(from) ? '/account' : from;
}

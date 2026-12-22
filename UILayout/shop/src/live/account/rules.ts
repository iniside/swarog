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

export const isEmail = (value: string) => /^[^\s@]+@[^\s@]+\.[^\s@]{2,}$/.test(value.trim());

/** The page to show after signing in: the one asked for, only when it is a page of this app. */
export function returnPath(state: unknown): string {
  const from = (state as { from?: unknown } | null)?.from;
  if (typeof from !== 'string' || !from.startsWith('/') || from.startsWith('//') || from.includes('\\')) return '/account';
  return /^\/(signin|register)([/?#]|$)/.test(from) ? '/account' : from;
}

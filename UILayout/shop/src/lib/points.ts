import type { Standing } from '../api/contract/account';

/** The day a server's date or UTC time names, the same in every time zone. */
export const serverDay = (value: string, locale: string) => new Intl.DateTimeFormat(locale, { dateStyle: 'long', timeZone: 'UTC' }).format(Date.parse(value.slice(0, 10)));

/** A count of points in English; `shown` is how it is written. */
export const pts = (count: number, shown: string) => `${shown} ${Math.abs(count) === 1 ? 'pt' : 'pts'}`;

/** The level somebody has, the next one, and how far between the two they are, from 0 to 1. */
export function levelOf({ levels, level, year_points }: Standing) {
  const current = levels[level]!;
  const next = levels[level + 1];
  return { current, next, progress: next ? (year_points - current.from_points) / (next.from_points - current.from_points) : 1 };
}

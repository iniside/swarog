import { damaged } from './refusal.ts';

export type Json = Record<string, unknown>;

/** `value` as an object. */
export function object(value: unknown, where: string): Json {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) {
    throw damaged('bad-value', where, 'is not an object');
  }
  return value as Json;
}

export const optionalObject = (value: unknown, where: string): Json | undefined =>
  value === undefined ? undefined : object(value, where);

export function array(value: unknown, where: string): unknown[] {
  if (!Array.isArray(value)) throw damaged('bad-value', where, 'is not a list');
  return value;
}

/** The list `key` of `owner`, each entry an object; empty when it is absent. */
export function objects(owner: Json, key: string, where = key): Json[] {
  const list = owner[key] === undefined ? [] : array(owner[key], where);
  list.forEach((entry, i) => object(entry, `${where}[${i}]`));
  return list as Json[];
}

/** A whole number from 0 to 2^53. */
export function whole(value: unknown, where: string): number {
  if (typeof value !== 'number' || !Number.isSafeInteger(value) || value < 0) {
    throw damaged('bad-value', where, 'is not a whole number');
  }
  return value;
}

export const wholeOr = (value: unknown, fallback: number, where: string): number =>
  value === undefined ? fallback : whole(value, where);

/** An index into a list of `length` entries. */
export function index(value: unknown, length: number, where: string): number {
  const at = whole(value, where);
  if (at >= length) throw damaged('bad-reference', where, 'names an entry that does not exist');
  return at;
}

export const optionalIndex = (value: unknown, length: number, where: string): number | undefined =>
  value === undefined ? undefined : index(value, length, where);

const finite = (value: unknown): value is number => typeof value === 'number' && Number.isFinite(value);

export function optionalNumber(value: unknown, where: string): number | undefined {
  if (value !== undefined && !finite(value)) throw damaged('bad-value', where, 'is not a number');
  return value;
}

/** An absent value or a list of exactly `length` finite numbers. */
export function numbers(value: unknown, length: number, where: string): number[] | undefined {
  if (value === undefined) return undefined;
  const list = array(value, where);
  if (list.length !== length || !list.every(finite)) {
    throw damaged('bad-value', where, `is not a list of ${length} numbers`);
  }
  return list as number[];
}

/** `fields` without those that are undefined. */
export const present = (fields: Json): Json =>
  Object.fromEntries(Object.entries(fields).filter(([, value]) => value !== undefined));

/** Entries of a list of the file that something uses, each cleaned once and numbered in the order of first use. */
export class Used<T> {
  readonly list: T[] = [];
  readonly #at = new Map<number, number>();
  readonly #clean: (index: number) => T;

  constructor(clean: (index: number) => T) {
    this.#clean = clean;
  }

  /** The new number of the file's entry `index`. */
  add(index: number): number {
    let at = this.#at.get(index);
    if (at === undefined) {
      at = this.list.push(this.#clean(index)) - 1;
      this.#at.set(index, at);
    }
    return at;
  }
}

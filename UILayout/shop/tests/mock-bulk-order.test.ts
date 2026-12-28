import { expect, it } from 'vitest';
import type { Family } from '../src/api/contract/catalog';
import { catalog } from '../src/api/catalog';
import { parseList, sampleLists } from '../src/features/b2b/parse';

const kinds = (text: string, families: Family[]) => parseList(text, families, () => 0).map(({ check }) => check.kind);

it('the samples of the mockup reach every state of a line, and no code is guessed', async () => {
  const families = await catalog.families();
  const { clean, errors, more } = sampleLists(families, 'en');
  expect(new Set(kinds(clean, families))).toEqual(new Set(['ok']));
  expect(kinds(more, families)).toEqual(['choice', 'no_vat', 'too_many', 'no_line', 'bad_qty']);
  expect(kinds(errors, families)).toEqual(['ok', 'sold_out', 'short', 'no_qty', 'bad_qty', 'merged', 'short', 'unknown']);
  const [typo, turned] = parseList('chef-210-oak-sati 1\n2 pan-crepe', families, () => 0);
  expect(typo!.check).toEqual({ kind: 'unknown', code: 'chef-210-oak-sati' });
  expect(turned!.check).toEqual({ kind: 'unknown', code: '2' });
});

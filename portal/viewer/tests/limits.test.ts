import assert from 'node:assert/strict';
import { test } from 'node:test';
import { decideLoad, decideTextures, MIB } from '../src/limits.ts';
import { size, tooLarge } from '../src/refusal.ts';

test('size and triangles decide together, each limit itself still inside', () => {
  const cases: [number, number, string][] = [
    [10 * MIB, 2_000_000, 'load'],
    [10 * MIB + 1, 2_000_000, 'ask'],
    [128 * MIB, 2_000_000, 'ask'],
    [128 * MIB + 1, 1, 'warn'],
    [1, 2_000_001, 'warn'],
    [512 * MIB, 12_000_000, 'warn'],
    [512 * MIB + 1, 1, 'refuse'],
    [1, 12_000_001, 'refuse'],
    [1, Number.NaN, 'refuse'],
  ];
  for (const [bytes, drawn, decision] of cases) assert.equal(decideLoad(bytes, drawn), decision, `${bytes} ${drawn}`);
});

test('the refusal names the numbers', () => {
  const refusal = tooLarge(785_561_992, 28_055_742);
  assert.equal(refusal.code, 'too-large');
  assert.match(refusal.text, /^749 MB and 28,055,742 triangles is too large\. The limit is 512 MiB and 12,000,000 triangles\.$/);
});

test('a set of four large textures loads, and one pixel more is warned about', () => {
  assert.equal(decideTextures(4 * 4096 * 4096), 'load');
  assert.equal(decideTextures(4 * 4096 * 4096 + 1), 'warn');
});

test('sizes read as on the other pages of the portal', () => {
  const sizes = [0, 410, 1536, 96.4 * MIB, 412 * MIB, 1024 * MIB].map(size);
  assert.deepEqual(sizes, ['0 B', '410 B', '1.5 KB', '96.4 MB', '412 MB', '1.0 GB']);
});

import assert from 'node:assert/strict';
import { test } from 'node:test';
import { checkGlb } from '../src/check.ts';
import { GlbRefusal, refusing } from '../src/refusal.ts';
import { type Any, glb, refused } from './fixture.ts';
import { load } from './loaded.ts';
import { rich } from './rich.ts';

/** A small generator with a seed (mulberry32), so that a failure comes back. */
function random(seed: number): (below: number) => number {
  let state = seed;
  return (below) => {
    state = (state + 0x6d2b79f5) | 0;
    let t = Math.imul(state ^ (state >>> 15), 1 | state);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) % below;
  };
}

const deep = (levels: number): Any => JSON.parse('['.repeat(levels) + ']'.repeat(levels));
const ODD: (() => Any)[] = [
  () => null,
  () => true,
  () => '',
  () => '__proto__',
  () => 'constructor',
  () => 'data:image/png;base64,AAAA',
  () => 0,
  () => 1,
  () => 3,
  () => 255,
  () => -1,
  () => 0.5,
  () => 2 ** 31,
  () => 2 ** 53,
  () => 1e300,
  () => [],
  () => [0],
  () => [null],
  () => ({}),
  () => ({ length: 1e15 }),
  () => ({ toString: 1, valueOf: 1, toJSON: 1 }),
  () => JSON.parse('{"__proto__":{"mesh":0,"length":5},"constructor":1}'),
  () => deep(20_000),
];

/** Changes one place somewhere in `json`: puts something odd there, takes it away or puts a neighbour in its place. */
function spoil(json: Any, pick: (below: number) => number): void {
  let owner = json;
  for (;;) {
    const keys = Object.keys(owner);
    if (keys.length === 0) return;
    const key = keys[pick(keys.length)] as string;
    const value = owner[key];
    if (value !== null && typeof value === 'object' && pick(6) > 0) {
      owner = value;
      continue;
    }
    const way = pick(4);
    if (way === 0) delete owner[key];
    else if (way === 1) owner[key] = owner[keys[pick(keys.length)] as string];
    else owner[key] = (ODD[pick(ODD.length)] as () => Any)();
    return;
  }
}

test('an error nobody foresaw comes out as a refusal', () => {
  refused('damaged', () => refusing(() => (null as Any).nodes));
  const own = new GlbRefusal('changed', 'The file changed.');
  assert.throws(() => refusing(() => { throw own; }), (error) => error === own);
});

test('whatever is wrong with the JSON, the file is refused or three.js loads it', async () => {
  const pick = random(815);
  let accepted = 0;
  for (let round = 0; round < 6_000; round++) {
    const { json, bin } = rich();
    for (let changes = 1 + pick(3); changes > 0; changes--) spoil(json, pick);
    let text: string;
    try {
      text = JSON.stringify(json);
    } catch {
      continue;
    }
    let model: ArrayBuffer;
    try {
      ({ model } = checkGlb(glb(text, bin)));
    } catch (error) {
      assert.ok(error instanceof GlbRefusal, `round ${round}: ${error}\n${text.slice(0, 5_000)}`);
      continue;
    }
    accepted += 1;
    await assert.doesNotReject(load(model), `round ${round}`);
  }
  assert.ok(accepted > 1_000 && accepted < 5_000, `${accepted} accepted`);
});

test('whatever is wrong with the bytes, the file is refused or checked', () => {
  const pick = random(357);
  const { json, bin } = rich();
  const sound = new Uint8Array(glb(json, bin));
  for (let round = 0; round < 3_000; round++) {
    const bytes = sound.slice(0, pick(10) === 0 ? pick(sound.length) : sound.length);
    // Most of the changes hit the headers and the JSON.
    for (let changes = 1 + pick(4); changes > 0; changes--) bytes[pick(pick(2) === 0 ? 24 : bytes.length)] = pick(256);
    try {
      checkGlb(bytes.buffer);
    } catch (error) {
      assert.ok(error instanceof GlbRefusal, `round ${round}: ${error}`);
    }
  }
});

test('nesting far deeper than any model is refused or left behind', () => {
  const nested = (put: (json: Any, value: Any) => void) => {
    const { json, bin } = rich();
    put(json, 'HERE');
    const text = JSON.stringify(json).replace('"HERE"', '['.repeat(1_000_000) + ']'.repeat(1_000_000));
    return () => checkGlb(glb(text, bin));
  };
  assert.ok(nested((json, value) => (json.extras = value))());
  const places: ((json: Any, value: Any) => void)[] = [
    (json, value) => (json.extensionsRequired = value),
    (json, value) => (json.images[0].mimeType = value),
    (json, value) => (json.asset.version = value),
    (json, value) => (json.nodes[0].children = value),
    (json, value) => (json.materials[0].alphaMode = value),
  ];
  for (const place of places) assert.throws(nested(place), GlbRefusal);
});

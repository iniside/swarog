import assert from 'node:assert/strict';
import { test } from 'node:test';
import { checkGlb } from '../src/check.ts';
import { MAX_CHUNKS, MAX_JSON_BYTES } from '../src/limits.ts';
import { BIN_CHUNK, chunk, container, glb, JSON_CHUNK, jsonChunk, refused, square } from './fixture.ts';

const { json, bin } = square();
const parts = () => [jsonChunk(json), chunk(BIN_CHUNK, bin)];

test('a sound file passes and gives its binary chunk', () => {
  const file = glb(json, bin);
  const { report, bin: found } = checkGlb(file);
  assert.equal(report.triangles, 2);
  assert.deepEqual(found, bin);
  assert.equal(found.buffer, file);
});

test('the new JSON takes the place of the old one, or a new file when it is longer', () => {
  const spaced = JSON.stringify({ ...json, extras: { note: 'x'.repeat(100) } });
  const same = glb(spaced, bin);
  const size = same.byteLength;
  const short = checkGlb(same);
  assert.equal(short.model, same);
  assert.equal(short.model.byteLength, size);
  // 1e9 is written out as 1000000000.
  const longer = JSON.stringify(json).replace('"min":[0,0,0]', '"min":[1e19,1e19,1e19]');
  const file = glb(longer, bin);
  const long = checkGlb(file);
  assert.notEqual(long.model, file);
  assert.deepEqual(long.bin, bin);
  assert.equal(long.bin.buffer, long.model);
  for (const { model } of [short, long]) {
    const again = checkGlb(model.slice(0));
    assert.equal(again.report.triangles, 2);
    assert.deepEqual(new Uint8Array(again.model), new Uint8Array(model));
  }
});

test('something else is not a GLB', () => {
  refused('not-glb', () => checkGlb(new ArrayBuffer(0)));
  refused('not-glb', () => checkGlb(glb(json, bin).slice(0, 19)));
  refused('not-glb', () => checkGlb(new TextEncoder().encode('{"asset":{"version":"2.0"}}').buffer));
});

test('only version 2 is taken', () => {
  refused('glb-version', () => checkGlb(container(parts(), { version: 1 })), /version 1/);
  refused('glb-version', () => checkGlb(glb({ ...json, asset: { version: '1.0' } }, bin)));
  refused('glb-version', () => checkGlb(glb({ ...json, asset: { version: '2.0', minVersion: '3.0' } }, bin)));
  refused('bad-value', () => checkGlb(glb({ ...json, asset: { version: 2 } }, bin)));
  refused('bad-value', () => checkGlb(glb({ ...json, asset: undefined }, bin)));
});

test('the header must state the size the file has', () => {
  refused('length-mismatch', () => checkGlb(glb(json, bin).slice(0, -4)));
  refused('length-mismatch', () => checkGlb(container(parts(), { length: 0xffffffff })), /4,294,967,295/);
});

test('chunks tile the file, the JSON first and the binary one second', () => {
  const j = jsonChunk(json);
  const b = chunk(BIN_CHUNK, bin);
  const other = chunk(0x31313131, new Uint8Array(4));
  const longer = (part: Uint8Array) => {
    const copy = part.slice();
    new DataView(copy.buffer).setUint32(0, 0xfffffff0, true);
    return copy;
  };
  checkGlb(container([j, b, other]));
  const broken = [[b, j], [j, b, j], [j, b, b], [j, other, b], [j, longer(b)], [longer(j), b]];
  broken.push([j, b, longer(other)], [j, b, new Uint8Array(5)], [j, new Uint8Array(5)]);
  broken.push([j, b, ...Array.from({ length: MAX_CHUNKS }, () => other)]);
  for (const chunks of broken) refused('bad-chunks', () => checkGlb(container(chunks)));
});

test('the JSON is limited, UTF-8 and well formed', () => {
  const wide = (bytes: number) => container([chunk(JSON_CHUNK, new Uint8Array(bytes).fill(0x20))]);
  refused('bad-json', () => checkGlb(wide(MAX_JSON_BYTES)));
  refused('json-too-large', () => checkGlb(wide(MAX_JSON_BYTES + 1)));
  refused('bad-json', () => checkGlb(glb('{"asset":')));
  refused('bad-json', () => checkGlb(container([chunk(JSON_CHUNK, new Uint8Array([0x22, 0xff, 0x22]))])));
  for (const text of ['null', '[]', '3', '"x"']) refused('bad-value', () => checkGlb(glb(text)));
});

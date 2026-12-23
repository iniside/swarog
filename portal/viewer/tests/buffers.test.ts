import assert from 'node:assert/strict';
import { test } from 'node:test';
import { checkGlb } from '../src/check.ts';
import { type Any, checked, glb, refused, square } from './fixture.ts';

const NOT_WHOLE = [-1, 1.5, 2 ** 53, 1e300, '4', null, true, [4], {}];

test('a number that is no whole number is refused wherever it counts bytes', () => {
  const places: ((json: Any, bad: unknown) => void)[] = [
    (json, bad) => (json.accessors[0].count = bad),
    (json, bad) => (json.accessors[0].byteOffset = bad),
    (json, bad) => (json.accessors[0].bufferView = bad),
    (json, bad) => (json.bufferViews[0].byteOffset = bad),
    (json, bad) => (json.bufferViews[0].byteLength = bad),
    (json, bad) => (json.bufferViews[0].byteStride = bad),
    (json, bad) => (json.bufferViews[0].buffer = bad),
    (json, bad) => (json.buffers[0].byteLength = bad),
  ];
  for (const place of places) {
    for (const bad of NOT_WHOLE) refused('bad-value', () => checked((json) => place(json, bad)));
  }
  refused('bad-value', () => checked((json) => delete json.accessors[0].count));
  const infinite = JSON.stringify(square().json).replace('"count":4', '"count":1e999');
  refused('bad-value', () => checkGlb(glb(infinite, square().bin)));
});

test('a buffer, a view and an accessor lie inside the data', () => {
  const outside: ((json: Any) => void)[] = [
    (json) => (json.buffers[0].byteLength = 125),
    (json) => (json.bufferViews[2].byteLength = 65),
    (json) => (json.bufferViews[2].byteOffset = 61),
    (json) => (json.bufferViews[2].byteOffset = 2 ** 53 - 1),
    (json) => (json.bufferViews[2].byteLength = 2 ** 53 - 1),
    (json) => (json.accessors[0].count = 5),
    (json) => (json.accessors[0].byteOffset = 4),
    (json) => (json.accessors[0].byteOffset = 2 ** 53 - 4),
  ];
  for (const change of outside) refused('out-of-bounds', () => checked(change));
  refused('out-of-bounds', () => checkGlb(glb(square().json)), /buffers\[0\]/);
});

test('a count larger than the file is refused with and without a view', () => {
  for (const count of [100_000, 2 ** 32, 2 ** 53 - 1]) {
    refused('out-of-bounds', () => checked((json) => (json.accessors[0].count = count)));
    refused('out-of-bounds', () =>
      checked((json) => {
        json.accessors[0].count = count;
        delete json.accessors[0].bufferView;
      }),
    );
  }
});

test('an accessor without a view is zeros', () => {
  assert.equal(checked((json) => delete json.accessors[0].bufferView).report.triangles, 2);
});

test('a stride holds the item, fits its type and may leave out the tail of the last row', () => {
  const interleaved = (stride: number, count: number) => (json: Any) => {
    json.bufferViews[0] = { buffer: 0, byteLength: 16 * 3 + 12, byteStride: stride };
    json.accessors[0].count = count;
  };
  assert.equal(checked(interleaved(16, 4)).report.triangles, 2);
  refused('out-of-bounds', () => checked(interleaved(20, 4)));
  refused('bad-value', () => checked(interleaved(8, 4)));
  refused('bad-value', () => checked(interleaved(14, 4)));
  refused('bad-value', () => checked(interleaved(256, 1)));
});

test('an unknown type and an unaligned start are refused', () => {
  for (const type of ['VEC5', 'constructor', '__proto__', 3, null, undefined]) {
    refused('bad-value', () => checked((json) => (json.accessors[0].type = type)));
  }
  for (const type of [5124, 5130, '5126', null, undefined]) {
    refused('bad-value', () => checked((json) => (json.accessors[0].componentType = type)));
  }
  refused('bad-value', () => checked((json) => (json.accessors[1].byteOffset = 1)));
});

test('a sparse accessor is checked in all its parts', () => {
  const sparse = (change: (sparse: Any) => void) => (json: Any) => {
    json.accessors[0].sparse = {
      count: 2,
      indices: { bufferView: 2, componentType: 5123 },
      values: { bufferView: 2, byteOffset: 4 },
    };
    change(json.accessors[0].sparse);
  };
  assert.equal(checked(sparse(() => {})).report.triangles, 2);
  refused('out-of-bounds', () => checked(sparse((s) => (s.count = 5))));
  refused('out-of-bounds', () => checked(sparse((s) => (s.count = 2 ** 40))));
  refused('out-of-bounds', () => checked(sparse((s) => (s.values.byteOffset = 44))));
  refused('out-of-bounds', () => checked(sparse((s) => (s.indices.byteOffset = 62))));
  refused('bad-value', () => checked(sparse((s) => (s.indices.byteOffset = 1))));
  refused('bad-value', () => checked(sparse((s) => (s.values.byteOffset = 2))));
  refused('bad-value', () => checked(sparse((s) => (s.indices.componentType = 5126))));
  refused('bad-value', () => checked(sparse((s) => (s.count = -1))));
  refused('bad-value', () => checked(sparse((s) => delete s.values)));
  refused('bad-reference', () => checked(sparse((s) => (s.indices.bufferView = 3))));
});

test('many views, accessors, targets or strips over the same bytes are refused', () => {
  const size = 1024 * 1024;
  const big = (change: (json: Any) => void) => {
    const { json } = square();
    json.buffers = [{ byteLength: size }];
    json.bufferViews = [{ buffer: 0, byteLength: size }];
    json.accessors = [{ bufferView: 0, componentType: 5121, type: 'VEC3', count: Math.floor(size / 3) }];
    json.meshes = [{ primitives: [{ attributes: { POSITION: 0 } }] }];
    change(json);
    return checkGlb(glb(json, new Uint8Array(size)));
  };
  const times = (n: number, entry: Any) => Array.from({ length: n }, () => ({ ...entry }));
  /** A primitive for each of `n` accessors. */
  const drawAll = (json: Any, n: number) => {
    json.meshes[0].primitives = Array.from({ length: n }, (_, i) => ({ attributes: { POSITION: i } }));
  };
  assert.equal(big(() => {}).report.triangles, 116_508);
  // What nothing uses is not loaded and costs nothing.
  assert.ok(big((json) => (json.accessors = times(1000, json.accessors[0]))));
  const accessors = (n: number) => (json: Any) => {
    json.accessors = times(n, json.accessors[0]);
    drawAll(json, n);
  };
  assert.ok(big(accessors(66)));
  refused('too-much-data', () => big(accessors(67)));
  const views = (n: number) => (json: Any) => {
    json.bufferViews = times(n, json.bufferViews[0]);
    json.accessors = Array.from({ length: n }, (_, i) => ({ ...json.accessors[0], bufferView: i, count: 3 }));
    drawAll(json, n);
  };
  assert.ok(big(views(66)));
  refused('too-much-data', () => big(views(67)));
  refused('too-much-data', () =>
    big((json) => {
      delete json.accessors[0].bufferView;
      accessors(70)(json);
    }),
  );
  const targets = (n: number, kinds: string[]) => (json: Any) => {
    const [primitive] = json.meshes[0].primitives;
    for (const kind of kinds) primitive.attributes[kind] = 0;
    const [first, ...rest] = kinds;
    primitive.targets = times(n, { [first as string]: 0 });
    for (const kind of rest) primitive.targets[0][kind] = 0;
  };
  // A texel for each vertex, two where normals move, three where colours do; a wide texture ends in a part row.
  assert.ok(big(targets(6, ['POSITION'])));
  refused('too-much-data', () => big(targets(7, ['POSITION'])));
  refused('too-much-data', () => big(targets(4, ['POSITION', 'NORMAL'])));
  refused('too-much-data', () => big(targets(3, ['POSITION', 'COLOR_0'])));
  refused('too-much-data', () =>
    big((json) => (json.meshes[0].primitives = times(20, { ...json.meshes[0].primitives[0], mode: 5 }))),
  );
  // A primitive beside a moved one gets moves of zero, which take as much as any.
  const still = (counts: number[], n: number, componentType = 5121) => (json: Any) => {
    json.accessors = [3, ...counts].map((count) => ({ ...json.accessors[0], componentType, count }));
    json.meshes[0].primitives = json.accessors.map((_: Any, i: number) => ({
      attributes: { POSITION: i },
      targets: times(n, i ? {} : { POSITION: 0 }),
    }));
  };
  assert.ok(big(still([Math.floor(size / 3)], 6)));
  refused('too-much-data', () => big(still([Math.floor(size / 3)], 7)));
  const falling = (n: number) => Array.from({ length: n }, (_, i) => 4000 - i);
  assert.ok(big(still(falling(700), 1, 5126)));
  refused('too-much-data', () => big(still(falling(900), 1, 5126)));
  // Every row of an interleaved view is copied, however little of it an accessor reads.
  const rows = (n: number) => (json: Any) => {
    json.bufferViews = [{ buffer: 0, byteLength: size, byteStride: 252 }];
    const row = { bufferView: 0, componentType: 5121, type: 'VEC3' };
    json.accessors = Array.from({ length: n }, (_, i) => ({ ...row, count: 4000 + i }));
    drawAll(json, n);
  };
  assert.ok(big(rows(60)));
  refused('too-much-data', () => big(rows(70)));
  // One interleaved array shared by its accessors is counted once.
  assert.ok(
    big((json) => {
      json.bufferViews[0].byteStride = 64;
      const row = { bufferView: 0, componentType: 5121, type: 'VEC3', count: size / 64 };
      json.accessors = Array.from({ length: 61 }, (_, byteOffset) => ({ ...row, byteOffset }));
      json.accessors.push(...json.accessors);
      drawAll(json, 122);
    }),
  );
});

test('a buffer of another file and one written into its address are refused', () => {
  refused(
    'external-file',
    () => checked((json) => (json.buffers[0].uri = 'https://evil.example/\u{202e}\n<b>model.bin')),
    /"https:\/\/evil\.example\/ <b>model\.bin"/,
  );
  refused('embedded-uri', () => checked((json) => (json.buffers[0].uri = 'data:application/octet-stream;base64,AAAA')));
  refused('bad-value', () => checked((json) => (json.buffers[0].uri = 5)));
  refused('external-file', () => checked((json) => json.buffers.push({ byteLength: 1, uri: 'b.bin' })), /"b\.bin"/);
  refused('bad-reference', () => checked((json) => json.buffers.push({ byteLength: 1 })));
});

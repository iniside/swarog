import assert from 'node:assert/strict';
import { test } from 'node:test';
import { checkGlb } from '../src/check.ts';
import { MAX_JOINTS } from '../src/limits.ts';
import type { RefusalCode } from '../src/refusal.ts';
import { type Any, glb, refused, square } from './fixture.ts';
import { cost, load, picture, trianglesOf } from './loaded.ts';
import { LEAK, rich } from './rich.ts';

const list = (length: number, entry: (i: number) => Any) => Array.from({ length }, (_, i) => entry(i));

const changed = (change: (json: Any) => void) => {
  const { json, bin } = square();
  change(json);
  return glb(json, bin);
};

/** Two primitives with weights of their node; the first is moved and the second has `targets`. */
const unmoved = (targets: Any[]) => {
  const { json } = square();
  const [primitive] = json.meshes[0].primitives;
  json.meshes[0].primitives = [
    { ...primitive, targets: [{ POSITION: 0 }, { POSITION: 0 }] },
    { attributes: { POSITION: 0, NORMAL: 0 }, targets },
  ];
  return json;
};

const models: [string, () => ArrayBuffer][] = [
  ['a square', () => changed(() => {})],
  ['a strip', () => changed((json) => (json.meshes[0].primitives[0].mode = 5))],
  ['a fan', () => changed((json) => (json.meshes[0].primitives[0] = { mode: 6, attributes: { POSITION: 0 } }))],
  ['a mesh of many nodes', () => changed((json) => (json.nodes = [{ mesh: 0, children: [1, 2] }, { mesh: 0 }, { mesh: 0 }]))],
  ['a root whose parent the scene leaves out', () => changed((json) => json.nodes.push({ children: [0], scale: [2, 2, 2] }))],
  ['all the preview knows', () => glb(rich().json, rich().bin)],
];

for (const [name, make] of models) {
  test(`three.js shows the same from the new JSON: ${name}`, async () => {
    const before = await load(make());
    const { model, report } = checkGlb(make());
    const after = await load(model);
    assert.deepEqual(picture(after), picture(before));
    assert.ok(picture(after).length > 0);
    assert.equal(report.triangles, trianglesOf(after));
  });
}

test('targets that move only normals beside others that move positions can be drawn', async () => {
  const json = unmoved([{ NORMAL: 0 }, { NORMAL: 0 }]);
  json.nodes[0].weights = [0.5, 0.25];
  const { scene } = await load(checkGlb(glb(json, square().bin)).model);
  const [, second] = (scene.children[0] as Any).children;
  const { position, normal } = second.geometry.morphAttributes;
  assert.deepEqual(second.morphTargetInfluences, [0.5, 0.25]);
  // three.js reads as many positions as normals when it draws them.
  assert.deepEqual([position.length, position[0].count, normal.length], [2, 4, 2]);
  assert.ok(position[0].array.every((n: number) => n === 0));
  assert.ok(normal[0].array.some((n: number) => n !== 0));
  // The loader sets the weights of the node on every primitive, one whose targets are empty too.
  const empty = unmoved([{}, {}]);
  empty.nodes[0].weights = [0.5, 0.25];
  await assert.rejects(load(glb(empty, square().bin)), TypeError);
  await load(checkGlb(glb(empty, square().bin)).model);
});

test('nothing the preview does not use reaches the loader', async () => {
  const { json, bin } = rich();
  assert.match(JSON.stringify(json), new RegExp(LEAK));
  const { model, report } = checkGlb(glb(json, bin));
  assert.equal(report.animated, true);
  const { parser, animations, cameras } = await load(model);
  const text = JSON.stringify(parser.json);
  assert.doesNotMatch(text, new RegExp(`${LEAK}|VENDOR|parameters|camera|generator`));
  assert.deepEqual([animations.length, cameras.length], [0, 0]);
});

test('an interleaved view whose last row ends with its last item is loaded', async () => {
  const tight = (json: Any) => {
    json.bufferViews[0] = { buffer: 0, byteLength: 60, byteStride: 16 };
  };
  await assert.rejects(load(changed(tight)), RangeError);
  assert.equal(trianglesOf(await load(checkGlb(changed(tight)).model)), 2);
  // At the very end of the data there are no bytes to fill the row with.
  refused('layout', () =>
    checkGlb(changed((json) => (json.bufferViews[0] = { buffer: 0, byteOffset: 64, byteLength: 60, byteStride: 16 }))),
  );
});

/** A mesh of `size` bytes of data over which the hostile files lay their lists. */
const wide = (change: (json: Any) => void, size = 1024 * 1024) => {
  const { json } = square();
  json.buffers = [{ byteLength: size }];
  json.bufferViews = [{ buffer: 0, byteLength: size }];
  json.accessors = [{ bufferView: 0, componentType: 5126, type: 'VEC3', count: 3, min: [0, 0, 0], max: [1, 1, 1] }];
  json.meshes = [{ primitives: [{ attributes: { POSITION: 0 } }] }];
  change(json);
  return glb(json, new Uint8Array(size));
};
const useBy = (json: Any, nodes: number) => {
  json.nodes = list(nodes, () => ({ mesh: 0 }));
  json.scenes = [{ nodes: list(nodes, (i) => i) }];
};
const morphed = (json: Any, targets: number, primitives = 1) => {
  const primitive = { attributes: { POSITION: 0 }, targets: list(targets, () => ({ POSITION: 0 })) };
  json.meshes[0].primitives = list(primitives, () => primitive);
};
const animate = (json: Any, channels: number, path: string, node = 0) => {
  json.animations = [
    { samplers: [{ input: 0, output: 1 }], channels: list(channels, () => ({ sampler: 0, target: { node, path } })) },
  ];
};

/** A mesh of `primitives` on a skin with as many joints as the check takes. */
const skinned = (json: Any, primitives: number) => {
  json.accessors.push({ bufferView: 0, componentType: 5121, type: 'VEC4', count: 3 });
  const attributes = { POSITION: 0, JOINTS_0: 1, WEIGHTS_0: 1 };
  json.meshes[0].primitives = list(primitives, () => ({ attributes }));
  json.skins = [{ joints: list(MAX_JOINTS, () => 0) }];
  json.nodes[0].skin = 0;
};

/** Files of about a mebibyte that made the loader take hundreds, or never end, when it got the JSON of the file: how
 * each is refused, or that it loads. */
const hostile: [string, RefusalCode | 'loads', (json: Any) => void][] = [
  ['mesh weights that only have a length', 'bad-value', (json) => {
    morphed(json, 1);
    json.meshes[0].weights = { length: 1e15 };
  }],
  ['node weights that only have a length', 'bad-value', (json) => {
    morphed(json, 1);
    json.nodes[0].weights = { length: 1e15 };
  }],
  ['more weights than targets', 'bad-value', (json) => {
    morphed(json, 1, 200);
    json.meshes[0].weights = list(500_000, () => 0);
  }],
  ['empty morph targets on a mesh of many nodes', 'too-much-data', (json) => {
    morphed(json, 1);
    json.meshes[0].primitives[0].targets = [{ POSITION: 0 }, ...list(200_000, () => ({}))];
    useBy(json, 200);
  }],
  ['empty morph targets alone', 'loads', (json) => {
    json.meshes[0].primitives[0].targets = list(200_000, () => ({}));
    useBy(json, 200);
  }],
  ['extras of a mesh of many nodes', 'loads', (json) => {
    json.meshes[0].extras = list(100_000, () => 1);
    useBy(json, 200);
  }],
  ['an unknown extension of a mesh of many nodes', 'loads', (json) => {
    json.meshes[0].extensions = { VENDOR_any: list(100_000, () => 1) };
    useBy(json, 200);
  }],
  ['a long name on many primitives', 'loads', (json) => {
    json.meshes[0].name = '['.repeat(1_000_000);
    morphed(json, 0, 200);
  }],
  ['animation parameters that name other accessors', 'loads', (json) => {
    json.accessors.push(
      { bufferView: 0, componentType: 5126, type: 'SCALAR', count: 1 },
      { bufferView: 0, componentType: 5121, type: 'SCALAR', count: 1024 * 1024, normalized: true },
    );
    animate(json, 200, 'scale');
    json.animations[0].parameters = [1, 2];
  }],
  ['animations over an interleaved view', 'loads', (json) => {
    json.bufferViews.push({ buffer: 0, byteLength: 1024 * 1024 - 256, byteStride: 252 });
    json.accessors.push({ bufferView: 1, componentType: 5121, type: 'SCALAR', count: 4160, normalized: true });
    animate(json, 200, 'scale');
  }],
  ['animated weights of a group of many meshes', 'loads', (json) => {
    morphed(json, 1);
    json.accessors.push({ bufferView: 0, componentType: 5121, type: 'SCALAR', count: 1024 * 1024, normalized: true });
    useBy(json, 201);
    json.cameras = [{ type: 'perspective', perspective: { yfov: 1 } }];
    json.nodes[0] = { mesh: 0, camera: 0, children: list(200, (i) => i + 1) };
    json.scenes = [{ nodes: [0] }];
    animate(json, 1, 'weights');
  }],
  ['sparse accessors over an interleaved view', 'layout', (json) => {
    json.bufferViews.push({ buffer: 0, byteLength: 1024 * 1024 - 256, byteStride: 252 });
    const part = { bufferView: 0, componentType: 5121 };
    const sparse = { count: 1, indices: part, values: part };
    json.accessors = list(200, () => ({ bufferView: 1, componentType: 5126, type: 'VEC3', count: 4160, sparse }));
    json.meshes[0].primitives = list(200, (i) => ({ attributes: { POSITION: i } }));
  }],
  ['skins over the same vertices', 'too-many', (json) => {
    const count = 1_000_000;
    json.buffers = [{ byteLength: 4 * count }];
    json.bufferViews = [{ buffer: 0, byteLength: 4 * count }];
    json.accessors = [
      { bufferView: 0, componentType: 5121, type: 'VEC3', count },
      { bufferView: 0, componentType: 5121, type: 'VEC4', count },
    ];
    const attributes = { POSITION: 0, JOINTS_0: 1, WEIGHTS_0: 1 };
    json.meshes[0].primitives = list(100, () => ({ attributes }));
    json.skins = [{ joints: [0] }];
    json.nodes[0].skin = 0;
  }],
  ['a skinned root that the scene names many times', 'two-parents', (json) => {
    skinned(json, 1);
    json.scenes = [{ nodes: list(200, () => 0) }];
  }],
  ['a skinned root that is also a child', 'two-parents', (json) => {
    skinned(json, 200);
    json.nodes.push({ children: [0] });
    json.scenes = [{ nodes: [1, 0] }];
  }],
  ['one skin on many primitives and nodes', 'loads', (json) => {
    skinned(json, 20);
    json.nodes = list(20, () => json.nodes[0]);
    json.scenes = [{ nodes: list(20, (i) => i) }];
  }],
];

for (const [name, expected, change] of hostile) {
  test(`cheap to load or refused: ${name}`, async () => {
    const file = wide(change, name.startsWith('skins') ? 4_000_000 : undefined);
    if (expected !== 'loads') return refused(expected, () => checkGlb(file));
    const { mib, ms } = await cost(checkGlb(file).model);
    assert.ok(mib < 30 && ms < 1_000, `${mib.toFixed(1)} MiB in ${ms.toFixed()} ms`);
  });
}

test('the measure sees what the loader does with the JSON of the file', async () => {
  for (const name of ['extras of a mesh of many nodes', 'a skinned root that the scene names many times']) {
    const [, , change] = hostile.find((entry) => entry[0] === name) as (typeof hostile)[0];
    const { mib } = await cost(wide(change));
    assert.ok(mib > 60, `${name}: ${mib.toFixed(1)} MiB`);
  }
});

test('what the budgets let through stays near them in the loader', async () => {
  // One step more of each is refused.
  const edges: [string, number, (json: Any, n: number) => void][] = [
    ['targets of a mesh of many nodes', 660, (json, n) => {
      morphed(json, n);
      useBy(json, 400);
    }],
    ['accessors over one view', 65, (json, n) => {
      json.accessors = list(n, () => ({ bufferView: 0, componentType: 5126, type: 'VEC3', count: 87_381 }));
      json.meshes[0].primitives = list(n, (i) => ({ attributes: { POSITION: i } }));
    }],
  ];
  for (const [name, most, change] of edges) {
    const { mib, ms } = await cost(checkGlb(wide((json) => change(json, most))).model);
    assert.ok(mib < 150 && ms < 5_000, `${name}: ${mib.toFixed(1)} MiB in ${ms.toFixed()} ms`);
    refused('too-much-data', () => checkGlb(wide((json) => change(json, most * 1.05 + 1))));
  }
});

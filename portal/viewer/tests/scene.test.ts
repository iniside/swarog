import assert from 'node:assert/strict';
import { test } from 'node:test';
import {
  MAX_DEPTH,
  MAX_DRAW_CALLS,
  MAX_INSTANCES,
  MAX_JOINTS,
  MAX_LIGHTS,
  MAX_NODES,
  MAX_SKINNED_VERTICES,
  MAX_VERTICES,
} from '../src/limits.ts';
import { type Any, checked, refused } from './fixture.ts';

const list = (length: number, entry: (i: number) => Any) => Array.from({ length }, (_, i) => entry(i));
const range = (length: number) => list(length, (i) => i);

/** `length` nodes, each made by `node`, all of them in the scene. */
const flat = (length: number, node: (i: number) => Any) => (json: Any) => {
  json.nodes = list(length, node);
  json.scenes = [{ nodes: range(length) }];
};

/** Makes the square's node draw it `copies` times. */
const instanced = (copies: number, attributes: Any = { TRANSLATION: 2 }) => (json: Any) => {
  json.accessors.push({ componentType: 5121, type: 'VEC3', count: copies });
  json.nodes[0].extensions = { EXT_mesh_gpu_instancing: { attributes } };
  // As large as the zeros it stands for.
  json.extras = 'x'.repeat(Math.min(copies, MAX_INSTANCES + 1));
};

test('a mesh used by many nodes counts once for each', () => {
  const { report } = checked(flat(1000, () => ({ mesh: 0 })));
  assert.equal(report.triangles, 2000);
  assert.equal(report.drawCalls, 1000);
  assert.equal(report.nodes, 1000);
});

test('triangles follow the mode and the indices', () => {
  const count = (mode: number | undefined, indices: boolean) => {
    const { report } = checked((json) => {
      const [primitive] = json.meshes[0].primitives;
      primitive.mode = mode;
      if (!indices) delete primitive.indices;
    });
    return [report.triangles, report.drawn];
  };
  // Four vertices, six indices.
  const expected: [number | undefined, number[], number[]][] = [
    [undefined, [2, 2], [1, 1]],
    [0, [0, 6], [0, 4]],
    [1, [0, 3], [0, 2]],
    [2, [0, 6], [0, 4]],
    [3, [0, 5], [0, 3]],
    [4, [2, 2], [1, 1]],
    [5, [4, 4], [2, 2]],
    [6, [4, 4], [2, 2]],
  ];
  for (const [mode, indexed, plain] of expected) {
    assert.deepEqual(count(mode, true), indexed, `mode ${mode} indexed`);
    assert.deepEqual(count(mode, false), plain, `mode ${mode}`);
  }
  for (const mode of [7, -1, '4', 1.5]) {
    refused('bad-value', () => checked((json) => (json.meshes[0].primitives[0].mode = mode)));
  }
});

test('instances multiply the triangles', () => {
  const { report } = checked((json) => {
    instanced(50)(json);
    json.nodes.push({ mesh: 0 });
    json.scenes[0].nodes.push(1);
  });
  assert.equal(report.triangles, 102);
  assert.equal(report.instances, 50);
  assert.equal(report.drawCalls, 2);
  refused('too-many', () => checked(instanced(MAX_INSTANCES + 1)), /instances/);
  refused('out-of-bounds', () => checked(instanced(2 ** 40)));
  refused('bad-value', () => checked(instanced(4, { TRANSLATION: 2, SCALE: 1 })));
  refused('bad-value', () => checked(instanced(4, { ROTATION: 2 })));
  refused('bad-value', () => checked(instanced(5, { TRANSLATION: 2, SCALE: 0 })));
});

test('the caps hold on both sides', () => {
  const lights = (n: number) => (json: Any) => {
    json.extensions = { KHR_lights_punctual: { lights: [{ type: 'point' }] } };
    flat(n, () => ({ mesh: 0, extensions: { KHR_lights_punctual: { light: 0 } } }))(json);
  };
  const joints = (n: number) => (json: Any) => {
    json.skins = [{ joints: list(n, () => 0) }];
    json.nodes[0].skin = 0;
  };
  // Primitives over the same vertices: 250,000 zeros for each, and one of 4 more.
  const vertices = (n: number) => (json: Any) => {
    json.extras = 'x'.repeat(250_000);
    json.accessors.push({ componentType: 5121, type: 'VEC3', count: 250_000 });
    const [primitive] = json.meshes[0].primitives;
    json.meshes[0].primitives = list(Math.floor(n / 250_000), () => ({ attributes: { POSITION: 2 } }));
    if (n % 250_000 > 0) json.meshes[0].primitives.push(primitive);
  };
  const caps: [string, number, (n: number) => (json: Any) => void][] = [
    ['nodes', MAX_NODES, (n) => (json) => flat(n, (i) => (i ? {} : { mesh: 0 }))(json)],
    ['draw calls', MAX_DRAW_CALLS, (n) => flat(n, () => ({ mesh: 0 }))],
    ['lights', MAX_LIGHTS, lights],
    ['joints', MAX_JOINTS, joints],
    ['vertices', MAX_VERTICES, vertices],
    ['skinned vertices', MAX_SKINNED_VERTICES, (n) => (json) => {
      vertices(n)(json);
      joints(1)(json);
    }],
  ];
  for (const [things, max, change] of caps) {
    assert.ok(checked(change(max)), things);
    refused('too-many', () => checked(change(max + 1)), new RegExp(`${things}\\. The preview`));
  }
});

test('only the scene that is shown counts', () => {
  const { report } = checked((json) => {
    json.nodes.push({ mesh: 0 }, { mesh: 99, skin: 'x' });
    json.scenes.push({ nodes: [0, 1] }, { nodes: [2] });
    json.scene = 1;
  });
  assert.equal(report.triangles, 4);
});

test('a chain is refused past the depth limit and long before it can hurt', () => {
  const chain = (length: number) => (json: Any) => {
    json.nodes = list(length, (i) => (i + 1 < length ? { children: [i + 1] } : { mesh: 0 }));
  };
  assert.equal(checked(chain(MAX_DEPTH)).report.triangles, 2);
  refused('too-deep', () => checked(chain(MAX_DEPTH + 1)));
  refused('too-deep', () => checked(chain(MAX_NODES)));
});

test('a cycle and a node with two parents are refused', () => {
  const nodes = (...children: number[][]) => (json: Any) => {
    json.nodes = [{ mesh: 0 }, ...children.map((list) => ({ children: list }))];
  };
  refused('node-cycle', () => checked(nodes([1])));
  refused('node-cycle', () => checked(nodes([2], [3], [1])));
  refused('two-parents', () => checked(nodes([3], [3], [])));
  refused('two-parents', () => checked(nodes([0, 0])));
  const roots = (...list: number[]) => (json: Any) => {
    nodes([0], [])(json);
    json.scenes = [{ nodes: list }];
  };
  assert.equal(checked(roots(1, 2)).report.triangles, 2);
  refused('two-parents', () => checked(roots(1, 2, 1)), /scenes\[0\]\.nodes names node 1 twice/);
  for (const list of [[1, 0], [0, 1]]) {
    refused('two-parents', () => checked(roots(...list)), /names node 0, which is already a part of node 1/);
  }
  const below = (json: Any) => {
    nodes([0], [1])(json);
    json.scenes = [{ nodes: [2, 0] }];
  };
  refused('two-parents', () => checked(below), /names node 0, which is already a part of node 1/);
});

const skinned = (json: Any, skin: Any) => {
  json.skins = [skin];
  json.nodes[0].skin = 0;
};

test('an index that leads nowhere is refused', () => {
  const places: ((json: Any, bad: unknown) => void)[] = [
    (json, bad) => (json.scene = bad),
    (json, bad) => (json.scenes[0].nodes = [bad]),
    (json, bad) => (json.nodes[0].children = [bad]),
    (json, bad) => (json.nodes[0].mesh = bad),
    (json, bad) => (json.nodes[0].skin = bad),
    (json, bad) => (json.nodes[0].extensions = { KHR_lights_punctual: { light: bad } }),
    (json, bad) => (json.nodes[0].extensions = { EXT_mesh_gpu_instancing: { attributes: { SCALE: bad } } }),
    (json, bad) => (json.meshes[0].primitives[0].attributes.POSITION = bad),
    (json, bad) => (json.meshes[0].primitives[0].indices = bad),
    (json, bad) => (json.meshes[0].primitives[0].material = bad),
    (json, bad) => (json.meshes[0].primitives[0].targets = [{ POSITION: bad }]),
    (json, bad) => skinned(json, { joints: [bad] }),
    (json, bad) => skinned(json, { joints: [0], inverseBindMatrices: bad }),
  ];
  for (const place of places) {
    refused('bad-reference', () => checked((json) => place(json, 99)));
    for (const bad of ['0', -1, 0.5, null, '__proto__']) {
      refused('bad-value', () => checked((json) => place(json, bad)));
    }
  }
});

test('the parts have the types the loader relies on', () => {
  const wrong: ((json: Any) => void)[] = [
    (json) => (json.nodes = {}),
    (json) => (json.nodes = [null]),
    (json) => (json.nodes[0].children = 1),
    (json) => (json.nodes[0].matrix = [1, 2, 3]),
    (json) => (json.nodes[0].translation = [0, 0, '1']),
    (json) => (json.nodes[0].extensions = []),
    (json) => (json.meshes[0].primitives = {}),
    (json) => (json.meshes[0].primitives[0].attributes = null),
    (json) => (json.accessors[0].min = null),
    (json) => (json.accessors[0].max = [1, 1]),
    // Indices that are positions, and positions that are indices.
    (json) => (json.meshes[0].primitives[0].indices = 0),
    (json) => (json.meshes[0].primitives[0].attributes.POSITION = 1),
    // Six normals for four vertices.
    (json) => {
      json.accessors.push({ componentType: 5126, type: 'VEC3', count: 6 });
      json.meshes[0].primitives[0].attributes.NORMAL = 2;
    },
    (json) => skinned(json, { joints: [0], inverseBindMatrices: 0 }),
    (json) => {
      json.extensions = { KHR_lights_punctual: { lights: [{ type: 'sun' }] } };
      json.nodes[0].extensions = { KHR_lights_punctual: { light: 0 } };
    },
    (json) => (json.animations = 'yes'),
  ];
  for (const change of wrong) refused('bad-value', () => checked(change));
});

test('a __proto__ key is data and never a prototype', () => {
  // Assignment would set the prototype, so the key goes in through the text.
  const own = (json: string) => JSON.parse(json);
  const { report } = checked((json) => {
    json.nodes.push(own('{"__proto__":{"mesh":0}}'));
    json.scenes[0].nodes.push(1);
    json.meshes[0].primitives[0].attributes = own('{"POSITION":0,"__proto__":{"NORMAL":0}}');
    instanced(4, own('{"__proto__":{"TRANSLATION":2}}'))(json);
  });
  assert.equal(report.drawCalls, 1);
  assert.equal(report.instances, 0);
});

test('a file with nothing in its scene is refused', () => {
  refused('nothing-to-draw', () => checked((json) => (json.scenes = [{}])));
  refused('nothing-to-draw', () => checked((json) => delete json.nodes[0].mesh));
  refused('nothing-to-draw', () => checked((json) => json.scenes.unshift({ nodes: [] })));
  refused('nothing-to-draw', () =>
    checked((json) => {
      delete json.scene;
      delete json.scenes;
    }),
  );
});

test('an extension is refused by name when the preview cannot do without it', () => {
  const names = {
    KHR_draco_mesh_compression: 'Draco compression',
    EXT_meshopt_compression: 'meshopt compression',
    KHR_texture_basisu: 'KTX2 textures',
    toString: 'the extension "toString"',
  };
  for (const [name, shown] of Object.entries(names)) {
    refused('extension', () => checked((json) => (json.extensionsRequired = [name])), new RegExp(`^It needs ${shown}, which`));
  }
  // A compressed mesh with its plain data beside it is drawn from that; without it there is nothing to draw.
  const packed = (json: Any) => (json.meshes[0].primitives[0].extensions = { KHR_draco_mesh_compression: {} });
  assert.ok(checked(packed));
  refused(
    'extension',
    () =>
      checked((json) => {
        packed(json);
        delete json.accessors[0].bufferView;
      }),
    /Draco/,
  );
  refused(
    'extension',
    () => checked((json) => json.buffers.push({ byteLength: 9, extensions: { EXT_meshopt_compression: {} } })),
    /meshopt/,
  );
  for (const name of [5, null, [[]], { toString: 1, valueOf: 1 }]) {
    refused('bad-value', () => checked((json) => (json.extensionsRequired = [name])));
  }
  assert.ok(checked((json) => (json.extensionsRequired = ['KHR_mesh_quantization', 'KHR_materials_unlit'])));
  assert.ok(checked((json) => (json.extensionsUsed = ['EXT_meshopt_compression', 'VENDOR_unknown'])));
  refused('bad-value', () => checked((json) => (json.extensionsRequired = 'KHR_materials_unlit')));
});

test('an animated model is reported as one', () => {
  assert.equal(checked(() => {}).report.animated, false);
  const animated = checked((json) => (json.animations = [{ samplers: [], channels: [] }]));
  assert.equal(animated.report.animated, true);
});

test('morph targets move what is there, and count with every use', () => {
  const morphed = (targets: Any[], more: (json: Any) => void = () => {}) => (json: Any) => {
    json.meshes[0].primitives[0].targets = targets;
    more(json);
  };
  assert.ok(checked(morphed([{ POSITION: 0 }], (json) => (json.meshes[0].weights = [0.5]))));
  // Tools write an empty list, or weights of targets that are gone.
  assert.ok(checked((json) => (json.meshes[0].weights = [0, 0])));
  for (const weights of [[], [0, 0], ['0'], 1, null, { length: 1 }]) {
    refused('bad-value', () => checked(morphed([{ POSITION: 0 }], (json) => (json.meshes[0].weights = weights))));
    refused('bad-value', () => checked(morphed([{ POSITION: 0 }], (json) => (json.nodes[0].weights = weights))));
  }
  refused('bad-value', () => checked(morphed([{ POSITION: 1 }])));
  refused('bad-value', () =>
    checked(morphed([{ POSITION: 0 }], (json) => json.meshes[0].primitives.push({ attributes: { POSITION: 0 } }))),
  );
});

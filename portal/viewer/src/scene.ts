import type { Buffers } from './buffers.ts';
import { Budget } from './buffers.ts';
import { type MeshCost, type Meshes, morphWeights } from './geometry.ts';
import {
  array,
  index,
  type Json,
  numbers,
  objects,
  optionalIndex,
  optionalNumber,
  optionalObject,
  present,
  Used,
} from './json.ts';
import {
  MAX_DEPTH,
  MAX_DRAW_CALLS,
  MAX_INSTANCES,
  MAX_JOINTS,
  MAX_LIGHTS,
  MAX_NODES,
  MAX_SKINNED_VERTICES,
  MAX_VERTICES,
  TARGET_BYTES,
} from './limits.ts';
import { type Counted, count, damaged, GlbRefusal, tooMany } from './refusal.ts';

export const LIGHTS = 'KHR_lights_punctual';
export const INSTANCING = 'EXT_mesh_gpu_instancing';

/** What the loader builds for the scene. */
export interface Cost {
  nodes: number;
  drawCalls: number;
  triangles: number;
  drawn: number;
  vertices: number;
  skinnedVertices: number;
  instances: number;
  lights: number;
}

const LIMITS: [keyof Cost, Counted, number][] = [
  ['nodes', 'nodes', MAX_NODES],
  ['drawCalls', 'draw calls', MAX_DRAW_CALLS],
  ['vertices', 'vertices', MAX_VERTICES],
  ['skinnedVertices', 'skinned vertices', MAX_SKINNED_VERTICES],
  ['instances', 'instances', MAX_INSTANCES],
  ['lights', 'lights', MAX_LIGHTS],
];

/** Checks the scene the preview shows and returns it for the loader, with what it costs. Other scenes stay behind,
 * and of the nodes only they hold, joints of a skin at most, their places alone. */
export function checkScene(root: Json, buffers: Buffers, meshes: Meshes, fileSize: number): { json: Json; cost: Cost } {
  const nodes = objects(root, 'nodes');
  if (nodes.length > MAX_NODES) throw tooMany('nodes', nodes.length, MAX_NODES);
  const scenes = objects(root, 'scenes');
  const shown = scenes[optionalIndex(root.scene, scenes.length, 'scene') ?? 0];
  const where = `scenes[${root.scene ?? 0}].nodes`;
  const roots = (shown?.nodes === undefined ? [] : array(shown.nodes, where)).map((node, i) =>
    index(node, nodes.length, `${where}[${i}]`),
  );
  const { children, built } = checkTree(nodes, roots, where);
  const skins = new Skins(root, nodes.length, buffers);
  const lights = new Lights(root);

  const cost: Cost = { nodes: 0, drawCalls: 0, triangles: 0, drawn: 0, vertices: 0, skinnedVertices: 0, instances: 0, lights: 0 };
  const cloned = new Budget(fileSize);
  const clean = nodes.map((node, i): Json => {
    const at = `nodes[${i}]`;
    const place = checkPlace(node, at);
    if (!built.has(i)) return place;
    cost.nodes += 1;
    const extensions: Json = {};
    const given = optionalObject(node.extensions, `${at}.extensions`);

    const light = optionalObject(given?.[LIGHTS], `${at}.extensions.${LIGHTS}`)?.light;
    if (light !== undefined) {
      extensions[LIGHTS] = { light: lights.use(light, `${at}.extensions.${LIGHTS}.light`) };
      cost.lights += 1;
    }

    const drawing: Json = {};
    const meshIndex = optionalIndex(node.mesh, meshes.length, `${at}.mesh`);
    if (meshIndex !== undefined) {
      drawing.mesh = meshes.use(meshIndex);
      const mesh = meshes.costs[drawing.mesh as number] as MeshCost;
      if (node.skin !== undefined) {
        drawing.skin = skins.use(node.skin, `${at}.skin`);
        cost.skinnedVertices += mesh.vertices;
      }
      drawing.weights = morphWeights(node.weights, mesh.targets, `${at}.weights`);
      const instancing = mesh.instancing
        ? checkInstancing(given?.[INSTANCING], buffers, `${at}.extensions.${INSTANCING}`)
        : undefined;
      if (instancing) {
        extensions[INSTANCING] = { attributes: instancing.attributes };
        // The loader keeps one table of places for every primitive.
        cost.instances += instancing.copies * mesh.primitives;
      }
      const drawn = instancing?.copies ?? 1;
      cost.drawCalls += mesh.primitives;
      cost.triangles += mesh.triangles * drawn;
      cost.drawn += mesh.drawn * drawn;
      cost.vertices += mesh.vertices;
      // One for the mesh the loader keeps, and one for its copy in the scene.
      cloned.add(2 * mesh.primitives * mesh.targets * TARGET_BYTES);
    }
    return present({
      ...place,
      ...drawing,
      children: (children[i] as number[]).length > 0 ? children[i] : undefined,
      extensions: Object.keys(extensions).length > 0 ? extensions : undefined,
    });
  });
  for (const [key, things, max] of LIMITS) {
    if (!(cost[key] <= max)) throw tooMany(things, cost[key], max);
  }
  if (cost.drawn === 0) throw new GlbRefusal('nothing-to-draw', 'This file has no model to show in its scene.');
  return {
    cost,
    json: { scene: 0, scenes: [{ nodes: roots }], nodes: clean, skins: skins.list, ...lights.json() },
  };
}

function checkPlace(node: Json, where: string): Json {
  const matrix = numbers(node.matrix, 16, `${where}.matrix`);
  const translation = numbers(node.translation, 3, `${where}.translation`);
  const rotation = numbers(node.rotation, 4, `${where}.rotation`);
  const scale = numbers(node.scale, 3, `${where}.scale`);
  return present(matrix ? { matrix } : { translation, rotation, scale });
}

/** Refuses a cycle, a node in two places and a tree too deep. Returns the children of each node and the nodes a scene of
 * `roots` builds. */
function checkTree(nodes: Json[], roots: number[], where: string): { children: number[][]; built: Set<number> } {
  const parent = new Int32Array(nodes.length).fill(-1);
  const children = nodes.map((node, i) => {
    const list = node.children === undefined ? [] : array(node.children, `nodes[${i}].children`);
    return list.map((value, c) => {
      const child = index(value, nodes.length, `nodes[${i}].children[${c}]`);
      if (parent[child] !== -1) {
        throw new GlbRefusal('two-parents', `The file is damaged: node ${child} hangs in two places.`);
      }
      parent[child] = i;
      return child;
    });
  });
  const depth = new Int32Array(nodes.length);
  const order: number[] = [];
  parent.forEach((of, i) => {
    if (of === -1) order.push(i);
  });
  // The list grows while it is walked: parents come before their children.
  for (let at = 0; at < order.length; at++) {
    const node = order[at] as number;
    const below = (depth[node] as number) + 1;
    for (const child of children[node] as number[]) {
      if (below >= MAX_DEPTH) {
        throw new GlbRefusal(
          'too-deep',
          `The parts of this model nest deeper than the ${count(MAX_DEPTH)} levels the preview takes.`,
        );
      }
      depth[child] = below;
      order.push(child);
    }
  }
  if (order.length < nodes.length) {
    throw new GlbRefusal('node-cycle', 'The file is damaged: a part of the model contains itself.');
  }
  // A node the scene would show twice is refused: the loader copies it, with a skeleton of its own for every skinned mesh
  // below it. A root whose parent the scene leaves out is shown once, and some tools write that.
  const built = new Set<number>();
  for (const node of roots) {
    if (built.has(node)) throw new GlbRefusal('two-parents', `The file is damaged: ${where} names node ${node} twice.`);
    built.add(node);
  }
  // A set hands out what is added while it is walked.
  for (const node of built) for (const child of children[node] as number[]) built.add(child);
  for (const node of roots) {
    if (built.has(parent[node] as number)) {
      throw new GlbRefusal(
        'two-parents',
        `The file is damaged: ${where} names node ${node}, which is already a part of node ${parent[node]}.`,
      );
    }
  }
  return { children, built };
}

/** Where the copies of a mesh go; undefined without the extension or without a place for any copy. */
function checkInstancing(
  value: unknown,
  buffers: Buffers,
  where: string,
): { copies: number; attributes: Json } | undefined {
  const given = optionalObject(value, where);
  if (given === undefined) return undefined;
  const source = optionalObject(given.attributes, `${where}.attributes`) ?? {};
  let copies: number | undefined;
  const attributes: Json = {};
  const sizes: [string, number[]][] = [
    ['TRANSLATION', [3]],
    ['ROTATION', [4]],
    ['SCALE', [3]],
    ['_COLOR_0', [3, 4]],
  ];
  for (const [name, size] of sizes) {
    if (source[name] === undefined) continue;
    const at = `${where}.attributes.${name}`;
    const accessor = buffers.get(source[name], at);
    if (!size.includes(accessor.itemSize)) throw damaged('bad-value', at, 'has the wrong type');
    if (copies !== undefined && copies !== accessor.count) {
      throw damaged('bad-value', at, 'has a different number of copies than its neighbours');
    }
    copies = accessor.count;
    attributes[name] = buffers.use(source[name], at);
  }
  return copies === undefined ? undefined : { copies, attributes };
}

class Skins {
  readonly list: Json[];
  readonly #json: Json[];
  readonly #nodes: number;
  readonly #buffers: Buffers;
  #joints = 0;
  readonly #used = new Used((i) => this.#skin(this.#json[i] as Json, `skins[${i}]`));

  constructor(root: Json, nodes: number, buffers: Buffers) {
    this.#json = objects(root, 'skins');
    this.#nodes = nodes;
    this.#buffers = buffers;
    this.list = this.#used.list;
  }

  use(value: unknown, where: string): number {
    return this.#used.add(index(value, this.#json.length, where));
  }

  #skin(skin: Json, where: string): Json {
    const joints = array(skin.joints, `${where}.joints`);
    this.#joints += joints.length;
    if (this.#joints > MAX_JOINTS) throw tooMany('joints', this.#joints, MAX_JOINTS);
    joints.forEach((joint, i) => index(joint, this.#nodes, `${where}.joints[${i}]`));
    if (skin.inverseBindMatrices === undefined) return { joints };
    const at = `${where}.inverseBindMatrices`;
    const matrices = this.#buffers.get(skin.inverseBindMatrices, at);
    if (matrices.itemSize !== 16 || !matrices.float || matrices.strided || matrices.count < joints.length) {
      throw damaged('bad-value', at, 'does not hold a matrix for every joint');
    }
    return { joints, inverseBindMatrices: this.#buffers.use(skin.inverseBindMatrices, at) };
  }
}

class Lights {
  readonly #json: Json[];
  readonly #used = new Used((i) => cleanLight(this.#json[i] as Json, `${LIGHTS}.lights[${i}]`));

  constructor(root: Json) {
    const given = optionalObject(optionalObject(root.extensions, 'extensions')?.[LIGHTS], LIGHTS);
    this.#json = given === undefined ? [] : objects(given, 'lights', `${LIGHTS}.lights`);
  }

  use(value: unknown, where: string): number {
    return this.#used.add(index(value, this.#json.length, where));
  }

  json(): Json {
    return this.#used.list.length > 0 ? { extensions: { [LIGHTS]: { lights: this.#used.list } } } : {};
  }
}

function cleanLight(light: Json, where: string): Json {
  const { type } = light;
  if (type !== 'directional' && type !== 'point' && type !== 'spot') {
    throw damaged('bad-value', `${where}.type`, 'is unknown');
  }
  const spot = type === 'spot' ? optionalObject(light.spot, `${where}.spot`) : undefined;
  return present({
    type,
    color: numbers(light.color, 3, `${where}.color`),
    intensity: optionalNumber(light.intensity, `${where}.intensity`),
    range: optionalNumber(light.range, `${where}.range`),
    spot:
      spot &&
      present({
        innerConeAngle: optionalNumber(spot.innerConeAngle, `${where}.spot.innerConeAngle`),
        outerConeAngle: optionalNumber(spot.outerConeAngle, `${where}.spot.outerConeAngle`),
      }),
  });
}

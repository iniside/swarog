import { type Accessor, Budget, type Buffers } from './buffers.ts';
import { array, type Json, numbers, object, objects, optionalObject, present, Used, wholeOr } from './json.ts';
import type { Materials } from './materials.ts';
import { damaged, unsupportedExtension } from './refusal.ts';

const DRACO = 'KHR_draco_mesh_compression';

const POINTS = 0;
const LINES = 1;
const LINE_LOOP = 2;
const LINE_STRIP = 3;
const TRIANGLES = 4;
const TRIANGLE_STRIP = 5;
const TRIANGLE_FAN = 6;

/** The attributes three.js draws, with the sizes it takes; the position comes first. */
const ATTRIBUTES: [string, number[]][] = [
  ['POSITION', [3]],
  ['NORMAL', [3]],
  ['TANGENT', [4]],
  ['TEXCOORD_0', [2]],
  ['TEXCOORD_1', [2]],
  ['TEXCOORD_2', [2]],
  ['TEXCOORD_3', [2]],
  ['COLOR_0', [3, 4]],
  ['JOINTS_0', [4]],
  ['WEIGHTS_0', [4]],
];
/** What a morph target may move, and how many texels a vertex takes when the last of these is moved. */
const MOVED: [string, number][] = [
  ['POSITION', 1],
  ['NORMAL', 2],
  ['COLOR_0', 3],
];
/** Rows of a texture on the smallest graphics cards: a wider one is broken into rows and its last one filled up. */
const TEXTURE_ROW = 4096;

/** What drawing a mesh once costs. */
export interface MeshCost {
  primitives: number;
  triangles: number;
  /** Triangles, lines and points together. */
  drawn: number;
  vertices: number;
  /** Morph targets of each primitive. */
  targets: number;
  /** Whether the loader draws it many times at once for EXT_mesh_gpu_instancing. */
  instancing: boolean;
}

/** The meshes of a file; only those a shown node uses are read and go to the loader. */
export class Meshes {
  readonly costs: MeshCost[] = [];
  readonly #json: Json[];
  readonly #buffers: Buffers;
  readonly #materials: Materials;
  /** Morph targets become a texture and strips become plain triangles: memory the accessors do not show. */
  readonly #derived: Budget;
  readonly #used = new Used((i) => this.#mesh(this.#json[i] as Json, `meshes[${i}]`));

  constructor(root: Json, buffers: Buffers, materials: Materials, fileSize: number) {
    this.#json = objects(root, 'meshes');
    this.#buffers = buffers;
    this.#materials = materials;
    this.#derived = new Budget(fileSize);
  }

  /** The number under which the loader finds the file's mesh `at`, which is also its place in `costs`. */
  use(at: number): number {
    return this.#used.add(at);
  }

  get length(): number {
    return this.#json.length;
  }

  json(): Json {
    return { meshes: this.#used.list };
  }

  #mesh(mesh: Json, where: string): Json {
    const cost: MeshCost = { primitives: 0, triangles: 0, drawn: 0, vertices: 0, targets: 0, instancing: true };
    const drawable = array(mesh.primitives, `${where}.primitives`)
      .map((entry, p): [Json, string] => {
        const at = `${where}.primitives[${p}]`;
        return [object(entry, at), at];
      })
      // glTF lets a reader skip what has no positions; three.js could not draw it.
      .filter(([primitive, at]) => object(primitive.attributes, `${at}.attributes`).POSITION !== undefined);
    const moved = drawable.some(([primitive, at]) => targetsOf(primitive, at).some(movesPosition));
    const primitives = drawable.map(([primitive, at]) => this.#primitive(primitive, cost, moved, at));
    this.costs.push(cost);
    return present({ primitives, weights: morphWeights(mesh.weights, cost.targets, `${where}.weights`) });
  }

  #primitive(primitive: Json, cost: MeshCost, moved: boolean, where: string): Json {
    const attributes = this.#attributes(object(primitive.attributes, where), where);
    const position = attributes.get('POSITION') as Accessor;
    const vertices = position.count;
    const packed = optionalObject(primitive.extensions, `${where}.extensions`)?.[DRACO];
    if (packed !== undefined && position.empty) throw unsupportedExtension(DRACO);

    const targets = moved ? this.#targets(primitive, attributes, where) : [];
    if (cost.primitives > 0 && cost.targets !== targets.length) {
      throw damaged('bad-value', `${where}.targets`, 'does not have as many entries as its neighbours');
    }
    cost.targets = targets.length;

    const mode = wholeOr(primitive.mode, TRIANGLES, `${where}.mode`);
    if (mode > TRIANGLE_FAN) throw damaged('bad-value', `${where}.mode`, 'is unknown');
    let drawn = shapes(mode, vertices);
    if (primitive.indices !== undefined) {
      const order = this.#buffers.get(primitive.indices, `${where}.indices`);
      if (order.itemSize !== 1 || !order.unsigned || order.strided) {
        throw damaged('bad-value', `${where}.indices`, 'is not a list of vertex numbers');
      }
      drawn = shapes(mode, order.count);
    }
    if (mode === TRIANGLE_STRIP || mode === TRIANGLE_FAN) this.#derived.add(drawn * 3 * 4);
    if (mode >= TRIANGLES) cost.triangles += drawn;
    else cost.instancing = false;
    cost.drawn += drawn;
    cost.vertices += vertices;
    cost.primitives += 1;

    const source = primitive.attributes as Json;
    return present({
      mode: primitive.mode,
      attributes: Object.fromEntries(
        [...attributes.keys()].map((name) => [name, this.#use(source[name], name, `${where}.attributes.${name}`)]),
      ),
      indices: primitive.indices === undefined ? undefined : this.#buffers.use(primitive.indices, `${where}.indices`),
      material:
        primitive.material === undefined ? undefined : this.#materials.use(primitive.material, `${where}.material`),
      targets: targets.length > 0 ? targets : undefined,
    });
  }

  #attributes(source: Json, where: string): Map<string, Accessor> {
    const found = new Map<string, Accessor>();
    for (const [name, sizes] of ATTRIBUTES) {
      if (source[name] === undefined) continue;
      const at = `${where}.attributes.${name}`;
      const accessor = this.#buffers.get(source[name], at);
      if (!sizes.includes(accessor.itemSize)) throw damaged('bad-value', at, 'has the wrong type');
      if (accessor.count !== (found.get('POSITION') ?? accessor).count) {
        throw damaged('bad-value', at, 'has a different number of vertices than its neighbours');
      }
      found.set(name, accessor);
    }
    return found;
  }

  /** The morph targets, without what the primitive does not have. three.js cannot draw targets that move no position:
   * a mesh without any goes without its targets, and here a primitive beside moved ones gets moves of zero. */
  #targets(primitive: Json, attributes: Map<string, Accessor>, where: string): Json[] {
    const targets = targetsOf(primitive, where);
    let texels = 1;
    const clean = targets.map((): Json => ({}));
    for (const [name, wide] of MOVED) {
      const base = attributes.get(name);
      if (base === undefined) continue;
      targets.forEach((target, t) => {
        if (target[name] === undefined) return;
        const at = `${where}.targets[${t}].${name}`;
        const accessor = this.#buffers.get(target[name], at);
        if (accessor.itemSize !== base.itemSize || accessor.count !== base.count) {
          throw damaged('bad-value', at, 'does not fit the vertices it moves');
        }
        (clean[t] as Json)[name] = this.#use(target[name], name, at);
        texels = wide;
      });
    }
    const width = attributes.get('POSITION')?.count ?? 0;
    if (!targets.some(movesPosition)) for (const target of clean) target.POSITION = this.#buffers.zeros(width);
    const filled = width * texels > TEXTURE_ROW ? 2 : 1;
    this.#derived.add(width * texels * filled * targets.length * 16);
    return clean;
  }

  /** Positions keep the bounds the view is framed by. */
  #use(value: unknown, name: string, where: string): number {
    const accessor = this.#buffers.get(value, where);
    if (name === 'POSITION') {
      const min = numbers(accessor.json.min, 3, `${where}.min`);
      const max = numbers(accessor.json.max, 3, `${where}.max`);
      if (min && max) Object.assign(accessor.clean, { min, max });
    }
    return this.#buffers.use(value, where);
  }
}

const targetsOf = (primitive: Json, where: string): Json[] =>
  primitive.targets === undefined
    ? []
    : array(primitive.targets, `${where}.targets`).map((entry, t) => object(entry, `${where}.targets[${t}]`));

const movesPosition = (target: Json): boolean => target.POSITION !== undefined;

/** The default weights of `targets` morph targets; the loader writes as many as there are for every primitive. */
export function morphWeights(value: unknown, targets: number, where: string): number[] | undefined {
  if (targets > 0) return numbers(value, targets, where);
  if (value !== undefined) array(value, where);
  return undefined;
}

/** How many points, lines or triangles `n` vertices make. */
function shapes(mode: number, n: number): number {
  switch (mode) {
    case POINTS:
    case LINE_LOOP:
      return n;
    case LINES:
      return Math.floor(n / 2);
    case LINE_STRIP:
      return Math.max(0, n - 1);
    case TRIANGLES:
      return Math.floor(n / 3);
    default:
      return Math.max(0, n - 2);
  }
}

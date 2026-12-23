import { type Any, glb } from '../fixture.ts';
import { png } from './png.ts';

/** The colours of the quarters of `QUARTERS`: top left, top right, bottom left, bottom right. */
export const COLOURS = [
  [200, 40, 40],
  [40, 170, 40],
  [40, 40, 200],
  [190, 170, 40],
];
export const QUARTERS = png(64, 64, (x, y) => COLOURS[(y < 32 ? 0 : 2) + (x < 32 ? 0 : 1)] as number[]);

/** Collects the binary chunk and its accessors. */
export class Builder {
  readonly json: Any = {
    asset: { version: '2.0' },
    extensionsUsed: ['KHR_materials_unlit'],
    scene: 0,
    scenes: [{ nodes: [0] }],
    nodes: [{ mesh: 0 }],
    meshes: [],
    accessors: [],
    bufferViews: [],
    buffers: [{ byteLength: 0 }],
  };
  readonly #parts: Uint8Array[] = [];
  #size = 0;

  view(content: Uint8Array): number {
    const padded = new Uint8Array(Math.ceil(content.length / 4) * 4);
    padded.set(content);
    this.#parts.push(padded);
    this.json.bufferViews.push({ buffer: 0, byteOffset: this.#size, byteLength: content.length });
    this.#size += padded.length;
    return this.json.bufferViews.length - 1;
  }

  accessor(type: string, componentType: number, values: Float32Array | Uint16Array | Uint8Array): number {
    const size = { SCALAR: 1, VEC2: 2, VEC3: 3, VEC4: 4, MAT4: 16 }[type] as number;
    const bufferView = this.view(new Uint8Array(values.buffer, values.byteOffset, values.byteLength));
    this.json.accessors.push({ bufferView, componentType, type, count: values.length / size });
    return this.json.accessors.length - 1;
  }

  floats = (type: string, ...values: number[]): number => this.accessor(type, 5126, new Float32Array(values));

  /** Adds an unlit material showing `image`; returns its number. */
  picture(image: Uint8Array, name: string): number {
    this.json.images = [...(this.json.images ?? []), { bufferView: this.view(image), mimeType: 'image/png', name }];
    this.json.textures = [...(this.json.textures ?? []), { source: this.json.images.length - 1 }];
    return this.material({ baseColorTexture: { index: this.json.textures.length - 1 }, metallicFactor: 0 });
  }

  material(pbrMetallicRoughness: Any, extensions: Any = { KHR_materials_unlit: {} }): number {
    this.json.materials = [...(this.json.materials ?? []), { pbrMetallicRoughness, extensions, doubleSided: true }];
    return this.json.materials.length - 1;
  }

  /** Adds a square mesh from `x`, `y`, facing the reader; returns its number. */
  square(material: number, x = 0, y = 0, size = 1, more: Any = {}): number {
    const [r, t] = [x + size, y + size];
    const attributes = {
      POSITION: this.floats('VEC3', x, y, 0, r, y, 0, r, t, 0, x, t, 0),
      TEXCOORD_0: this.floats('VEC2', 0, 1, 1, 1, 1, 0, 0, 0),
      ...more,
    };
    const indices = this.accessor('SCALAR', 5123, new Uint16Array([0, 1, 2, 0, 2, 3]));
    this.json.meshes.push({ primitives: [{ attributes, indices, material }] });
    return this.json.meshes.length - 1;
  }

  build(): Uint8Array {
    this.json.buffers[0].byteLength = this.#size;
    return new Uint8Array(glb(this.json, Buffer.concat(this.#parts)));
  }
}

/** The square with the four colours, after `change`. */
export function quarters(change: (model: Builder) => void = () => undefined): Uint8Array {
  const model = new Builder();
  model.square(model.picture(QUARTERS, 'quarters'));
  change(model);
  return model.build();
}

/** A square that hangs on two joints, the second `up` above the first; every corner follows `joint`. */
export function skinned(joint: number, up = 0): Uint8Array {
  const model = new Builder();
  const joints = new Uint8Array(16);
  for (let corner = 0; corner < 4; corner++) joints[corner * 4] = joint;
  model.square(model.picture(QUARTERS, 'quarters'), 0, 0, 1, {
    JOINTS_0: model.accessor('VEC4', 5121, joints),
    WEIGHTS_0: model.floats('VEC4', ...Array.from({ length: 4 }, () => [1, 0, 0, 0]).flat()),
  });
  Object.assign(model.json, {
    nodes: [{ mesh: 0, skin: 0 }, { children: [2] }, { translation: [0, up, 0] }],
    scenes: [{ nodes: [0, 1] }],
    skins: [{ joints: [1, 2] }],
  });
  return model.build();
}

import { createHash } from 'node:crypto';
import { setFlagsFromString } from 'node:v8';
import { runInNewContext } from 'node:vm';
import {
  type BufferGeometry,
  type InstancedMesh,
  type Light,
  type Material,
  type Mesh,
  type Object3D,
  type SkinnedMesh,
  Texture,
} from 'three';
import { type GLTF, GLTFLoader } from 'three/examples/jsm/loaders/GLTFLoader.js';
import { MIB } from '../src/limits.ts';
import type { Any } from './fixture.ts';

const hash = (data: Uint8Array | string): string => createHash('sha256').update(data).digest('hex').slice(0, 16);

/** three.js's own loader, reading images as the hash of their bytes: Node has nothing to decode them with. */
export function load(file: ArrayBuffer): Promise<GLTF> {
  const loader = new GLTFLoader();
  loader.register((parser: Any) => ({
    // Takes the place of the loader's own, which would decode the image.
    name: 'EXT_texture_webp',
    async loadTexture(index: number) {
      const { source, sampler, extensions } = parser.json.textures[index];
      const image = parser.json.images[extensions?.EXT_texture_webp?.source ?? source];
      const bytes = image.uri
        ? Buffer.from(image.uri.split(',')[1], 'base64')
        : new Uint8Array(await parser.getDependency('bufferView', image.bufferView));
      const { magFilter, minFilter, wrapS, wrapT } = parser.json.samplers?.[sampler] ?? {};
      const texture = new Texture();
      texture.name = `${hash(bytes)} ${JSON.stringify([magFilter, minFilter, wrapS, wrapT])}`;
      return texture;
    },
  }));
  return loader.parseAsync(file, '');
}

/** The scene three.js shows, as text: places, geometry, materials, textures and lights, without names and extras. */
export function picture(gltf: GLTF): string[] {
  const parts: string[] = [];
  gltf.scene.updateMatrixWorld(true);
  gltf.scene.traverse((object: Object3D) => {
    const place = object.matrixWorld.elements.map((n) => Math.fround(n)).join(' ');
    const light = object as Any as Light;
    if (light.isLight) {
      const { type, intensity, distance, angle, penumbra } = light as Any;
      parts.push(`${type} ${light.color.getHexString()} ${[intensity, distance, angle, penumbra]} at ${place}`);
    }
    const mesh = object as Mesh;
    if (!mesh.geometry) return;
    const facts: Any = { type: mesh.type, place, geometry: geometryOf(mesh.geometry), material: look(mesh.material as Material) };
    if (mesh.morphTargetInfluences) facts.weights = mesh.morphTargetInfluences;
    const copies = mesh as InstancedMesh;
    if (copies.isInstancedMesh) facts.copies = [copies.count, hash(bytesOf(copies.instanceMatrix.array))];
    const skinned = mesh as SkinnedMesh;
    if (skinned.isSkinnedMesh) {
      const { bones, boneInverses } = skinned.skeleton;
      facts.bones = bones.map((bone) => bone.matrix.elements.join(' '));
      facts.inverses = boneInverses.map((inverse) => inverse.elements.join(' '));
    }
    parts.push(JSON.stringify(facts));
  });
  return parts;
}

export function trianglesOf(gltf: GLTF): number {
  let triangles = 0;
  gltf.scene.traverse((object) => {
    const mesh = object as InstancedMesh;
    if (!mesh.isMesh) return;
    const { index, attributes } = mesh.geometry;
    const vertices = index ? index.count : (attributes.position?.count ?? 0);
    triangles += Math.floor(vertices / 3) * (mesh.isInstancedMesh ? mesh.count : 1);
  });
  return triangles;
}

const bytesOf = (array: ArrayBufferView | Any): Uint8Array =>
  new Uint8Array(array.buffer, array.byteOffset, array.byteLength);

const DRAWN = ['position', 'normal', 'tangent', 'uv', 'uv1', 'uv2', 'uv3', 'color', 'skinIndex', 'skinWeight'];

function geometryOf(geometry: BufferGeometry): Any {
  const values = (attribute: Any): string => {
    // An interleaved attribute shares its array with others: its own values are what counts.
    if (!attribute.isInterleavedBufferAttribute) return hash(bytesOf(attribute.array));
    const own: number[] = [];
    for (let i = 0; i < attribute.count; i++) {
      for (let k = 0; k < attribute.itemSize; k++) own.push(attribute.getComponent(i, k));
    }
    return hash(JSON.stringify(own));
  };
  const facts: Any = { index: geometry.index && values(geometry.index) };
  for (const name of DRAWN) if (geometry.attributes[name]) facts[name] = values(geometry.attributes[name]);
  for (const [name, targets] of Object.entries(geometry.morphAttributes)) facts[`morph ${name}`] = targets?.map(values);
  return facts;
}

/** Everything a material sets that its class has a value for. */
function look(material: Material): Any {
  const facts: Any = {};
  for (const [key, value] of Object.entries(material) as [string, Any][]) {
    if (['uuid', 'name', 'userData', 'version', '_listeners'].includes(key)) continue;
    facts[key] = value?.isTexture
      ? [value.name, value.channel, value.colorSpace, value.rotation, ...value.offset, ...value.repeat]
      : value?.isColor
        ? value.toArray()
        : value;
  }
  return facts;
}

// The loader has much to say about hostile files and accessors without bounds.
console.warn = () => undefined;
console.error = () => undefined;

setFlagsFromString('--expose_gc');
const gc = runInNewContext('gc') as () => void;
const used = () => {
  gc();
  const { heapUsed, external } = process.memoryUsage();
  return heapUsed + external;
};

/** What the loader holds on to for `file` and how long it takes. */
export async function cost(file: ArrayBuffer): Promise<{ mib: number; ms: number }> {
  const before = used();
  const start = performance.now();
  const gltf = await load(file);
  const ms = performance.now() - start;
  const held = used() - before;
  if (gltf.scenes.length < 0) throw new Error('keeps the model alive until it is measured');
  return { mib: held / MIB, ms };
}

import { Buffers } from './buffers.ts';
import { type Bin, checkChunks, parseFront, replaceJson } from './container.ts';
import { Meshes } from './geometry.ts';
import { checkPixels, Images, type ModelImage } from './images.ts';
import { array, type Json, object, objects } from './json.ts';
import { MATERIAL_EXTENSIONS, Materials } from './materials.ts';
import { damaged, GlbRefusal, quoted, refusing, unsupportedExtension } from './refusal.ts';
import { checkScene, INSTANCING, LIGHTS } from './scene.ts';

/** Extensions a file may require. */
const SUPPORTED = new Set([...MATERIAL_EXTENSIONS, INSTANCING, LIGHTS, 'EXT_texture_webp', 'KHR_mesh_quantization']);

/** What the scene the preview shows holds, as the loader builds it. */
export interface ModelReport {
  /** Shown to the user. */
  triangles: number;
  /** Triangles, lines and points together: what `decideLoad` takes. */
  drawn: number;
  /** Of every mesh each time it is used. */
  vertices: number;
  nodes: number;
  drawCalls: number;
  instances: number;
  lights: number;
  /** The file has animations, which the preview does not play and the loader does not get. */
  animated: boolean;
  images: ModelImage[];
}

/** The check of D6 on the JSON of a file of `fileSize` bytes. Returns a new JSON for the loader, built from the fields
 * the preview needs, each of them checked: a field no part of the check names never reaches the loader. Throws a
 * `GlbRefusal`. The work grows with the size of the JSON alone. */
export function checkModel(json: unknown, bin: Bin | null, fileSize: number): { report: ModelReport; json: Json } {
  return refusing(() => {
    const root = object(json, 'the model');
    checkVersion(root);
    checkRequired(root);
    const buffers = new Buffers(root, bin, fileSize);
    const images = new Images(root, buffers, fileSize);
    const materials = new Materials(root, images);
    const meshes = new Meshes(root, buffers, materials, fileSize);
    const scene = checkScene(root, buffers, meshes, fileSize);
    const animated = objects(root, 'animations').length > 0;
    return {
      report: { ...scene.cost, animated, images: images.list },
      json: withoutEmptyLists({
        asset: { version: '2.0' },
        extensionsUsed: [...materials.declared],
        ...scene.json,
        ...meshes.json(),
        ...materials.json(),
        ...images.json(),
        ...buffers.json(),
      }),
    };
  });
}

const withoutEmptyLists = (json: Json): Json =>
  Object.fromEntries(Object.entries(json).filter(([, value]) => !Array.isArray(value) || value.length > 0));

function checkVersion(root: Json): void {
  const asset = object(root.asset, 'asset');
  for (const version of [asset.version, asset.minVersion ?? '2.0']) {
    if (typeof version !== 'string') throw damaged('bad-value', 'asset.version', 'is not a text');
    if (!/^2\.\d+$/.test(version)) {
      throw new GlbRefusal('glb-version', `This model is written in glTF ${quoted(version)}. The preview shows version 2.`);
    }
  }
}

function checkRequired(root: Json): void {
  if (root.extensionsRequired === undefined) return;
  for (const name of array(root.extensionsRequired, 'extensionsRequired')) {
    if (typeof name !== 'string') throw damaged('bad-value', 'extensionsRequired', 'is not a list of names');
    if (!SUPPORTED.has(name)) throw unsupportedExtension(name);
  }
}

export interface CheckedGlb {
  /** What the loader gets, and nothing else: the GLB with the JSON the check wrote. */
  model: ArrayBuffer;
  /** The binary chunk inside `model`, empty when the file has none. */
  bin: Uint8Array;
  report: ModelReport;
  /** Of all textures, as often as the graphics card takes them: what `decideTextures` takes. */
  pixels: number;
}

/** The whole check on a complete file: the chunks, the model and the pixels of its images. It writes its own JSON over
 * the one in `file`, so `file` is not the original any more and `model` is the same buffer. Where the new JSON is
 * longer, which takes numbers written like 1e9, `model` is a new buffer and `file` may be let go. */
export function checkGlb(file: ArrayBuffer): CheckedGlb {
  return refusing(() => {
    const bytes = new Uint8Array(file);
    const front = parseFront(bytes, bytes.length);
    checkChunks(bytes);
    const { report, json } = checkModel(front.json, front.bin, bytes.length);
    const pixels = checkPixels(report.images, chunkOf(file, front.bin));
    const { file: model, bin } = replaceJson(file, front, json);
    return { model, bin: chunkOf(model, bin), report, pixels };
  });
}

const chunkOf = (file: ArrayBuffer, bin: Bin | null): Uint8Array =>
  bin ? new Uint8Array(file, bin.offset, bin.length) : new Uint8Array();

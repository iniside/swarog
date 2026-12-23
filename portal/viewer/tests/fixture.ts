import assert from 'node:assert/strict';
import { type CheckedGlb, checkGlb } from '../src/check.ts';
import { GlbRefusal, type RefusalCode } from '../src/refusal.ts';

/** Any JSON: the tests bend it out of shape. */
export type Any = any;

const PAD = 4;

export function chunk(type: number, content: Uint8Array): Uint8Array {
  const out = new Uint8Array(8 + content.length);
  const view = new DataView(out.buffer);
  view.setUint32(0, content.length, true);
  view.setUint32(4, type, true);
  out.set(content, 8);
  return out;
}

export const JSON_CHUNK = 0x4e4f534a;
export const BIN_CHUNK = 0x004e4942;

/** A GLB of these chunks; `length` and `version` replace what its header says. */
export function container(chunks: Uint8Array[], header: { length?: number; version?: number } = {}): ArrayBuffer {
  const size = 12 + chunks.reduce((sum, part) => sum + part.length, 0);
  const out = new Uint8Array(size);
  const view = new DataView(out.buffer);
  view.setUint32(0, 0x46546c67, true);
  view.setUint32(4, header.version ?? 2, true);
  view.setUint32(8, header.length ?? size, true);
  let at = 12;
  for (const part of chunks) {
    out.set(part, at);
    at += part.length;
  }
  return out.buffer;
}

export function jsonChunk(json: unknown): Uint8Array {
  const text = typeof json === 'string' ? json : JSON.stringify(json);
  const bytes = new TextEncoder().encode(text);
  const padded = new Uint8Array(Math.ceil(bytes.length / PAD) * PAD).fill(0x20);
  padded.set(bytes);
  return chunk(JSON_CHUNK, padded);
}

export const glb = (json: unknown, bin?: Uint8Array): ArrayBuffer =>
  container(bin ? [jsonChunk(json), chunk(BIN_CHUNK, bin)] : [jsonChunk(json)]);

/** A sound model: one node drawing two triangles of a square, with 64 bytes to spare in the binary chunk. */
export function square(): { json: Any; bin: Uint8Array } {
  const bin = new Uint8Array(48 + 12 + 64);
  new Float32Array(bin.buffer, 0, 12).set([0, 0, 0, 1, 0, 0, 1, 1, 0, 0, 1, 0]);
  new Uint16Array(bin.buffer, 48, 6).set([0, 1, 2, 0, 2, 3]);
  const json = {
    asset: { version: '2.0' },
    scene: 0,
    scenes: [{ nodes: [0] }],
    nodes: [{ mesh: 0 }],
    meshes: [{ primitives: [{ attributes: { POSITION: 0 }, indices: 1 }] }],
    accessors: [
      { bufferView: 0, componentType: 5126, type: 'VEC3', count: 4, min: [0, 0, 0], max: [1, 1, 0] },
      { bufferView: 1, componentType: 5123, type: 'SCALAR', count: 6 },
    ],
    bufferViews: [
      { buffer: 0, byteOffset: 0, byteLength: 48 },
      { buffer: 0, byteOffset: 48, byteLength: 12 },
      { buffer: 0, byteOffset: 60, byteLength: 64 },
    ],
    buffers: [{ byteLength: 124 }],
  };
  return { json, bin };
}

/** The square after `change`, checked. */
export function checked(change: (json: Any, bin: Uint8Array) => void): CheckedGlb {
  const { json, bin } = square();
  change(json, bin);
  return checkGlb(glb(json, bin));
}

/** Asserts that `run` is refused with `code` and a text for the page. */
export function refused(code: RefusalCode, run: () => unknown, text?: RegExp): void {
  assert.throws(run, (error: unknown) => isRefusal(error, code, text));
}

export function isRefusal(error: unknown, code: RefusalCode, text?: RegExp): true {
  assert.ok(error instanceof GlbRefusal, String(error));
  assert.equal(error.code, code, error.text);
  assert.match(error.text, /^[A-Z][^\n]{10,300}\.$/);
  if (text) assert.match(error.text, text);
  return true;
}

/** The start of a PNG that says it has this size. */
export function pngHeader(width: number, height: number): Uint8Array {
  const out = new Uint8Array(33);
  out.set([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 13, 0x49, 0x48, 0x44, 0x52]);
  const view = new DataView(out.buffer);
  view.setUint32(16, width);
  view.setUint32(20, height);
  return out;
}

/** Puts a texture on the square, its image a PNG header of this size in the spare bytes. */
export function textured(json: Any, bin: Uint8Array, width = 8, height = 8): void {
  bin.set(pngHeader(width, height), 60);
  json.images = [{ bufferView: 2, mimeType: 'image/png' }];
  json.textures = [{ source: 0 }];
  json.materials = [{ pbrMetallicRoughness: { baseColorTexture: { index: 0 } } }];
  json.meshes[0].primitives[0].material = 0;
}

import { MAX_CHUNKS, MAX_JSON_BYTES } from './limits.ts';
import { count, GlbRefusal, jsonTooLarge } from './refusal.ts';

const MAGIC = 0x46546c67;
const JSON_CHUNK = 0x4e4f534a;
const BIN_CHUNK = 0x004e4942;
const JSON_START = 20;
const CHUNK_HEADER = 8;
const SPACE = 0x20;

export interface Bin {
  /** From the start of the file. */
  offset: number;
  length: number;
}

export interface Front {
  json: unknown;
  jsonBytes: number;
  /** The binary chunk; a file without buffers has none. */
  bin: Bin | null;
}

const badChunks = (): GlbRefusal =>
  new GlbRefusal('bad-chunks', 'The file is damaged: its parts do not fit together.');

const view = (bytes: Uint8Array): DataView => new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);

/** How many bytes from the start of a file of `fileSize` bytes `parseFront` needs: the JSON and the header of the
 * chunk after it. At most `MAX_JSON_BYTES` and a few; `bytes` holds the first 20 or the whole file. */
export function frontLength(bytes: Uint8Array, fileSize: number): number {
  if (bytes.length < JSON_START || view(bytes).getUint32(0, true) !== MAGIC) {
    throw new GlbRefusal('not-glb', 'This file is not a GLB model.');
  }
  const header = view(bytes);
  const version = header.getUint32(4, true);
  if (version !== 2) {
    throw new GlbRefusal('glb-version', `This is a GLB file of version ${version}. The preview shows version 2.`);
  }
  const declared = header.getUint32(8, true);
  if (declared !== fileSize) {
    throw new GlbRefusal(
      'length-mismatch',
      `The file is damaged: it should have ${count(declared)} bytes and has ${count(fileSize)}.`,
    );
  }
  const jsonBytes = header.getUint32(12, true);
  if (header.getUint32(16, true) !== JSON_CHUNK || JSON_START + jsonBytes > fileSize) throw badChunks();
  if (jsonBytes > MAX_JSON_BYTES) throw jsonTooLarge(jsonBytes);
  return Math.min(JSON_START + jsonBytes + CHUNK_HEADER, fileSize);
}

/** The JSON and the place of the binary chunk, from at least `frontLength` bytes of the file's start. */
export function parseFront(bytes: Uint8Array, fileSize: number): Front {
  if (bytes.length < frontLength(bytes, fileSize)) throw badChunks();
  const header = view(bytes);
  const jsonBytes = header.getUint32(12, true);
  const jsonEnd = JSON_START + jsonBytes;
  let bin: Bin | null = null;
  if (jsonEnd < fileSize) {
    if (jsonEnd + CHUNK_HEADER > fileSize) throw badChunks();
    const length = header.getUint32(jsonEnd, true);
    const offset = jsonEnd + CHUNK_HEADER;
    if (offset + length > fileSize) throw badChunks();
    if (header.getUint32(jsonEnd + 4, true) === BIN_CHUNK) bin = { offset, length };
  }
  let json: unknown;
  try {
    json = JSON.parse(new TextDecoder('utf-8', { fatal: true }).decode(bytes.subarray(JSON_START, jsonEnd)));
  } catch {
    throw new GlbRefusal('bad-json', 'The file is damaged: the description of the model cannot be read.');
  }
  return { json, jsonBytes, bin };
}

/** Puts `json` in the place of the JSON of `file`, filled up with spaces, or into a new file when it is longer. */
export function replaceJson(file: ArrayBuffer, front: Front, json: unknown): { file: ArrayBuffer; bin: Bin | null } {
  const text = new TextEncoder().encode(JSON.stringify(json));
  if (text.length <= front.jsonBytes) {
    new Uint8Array(file, JSON_START, front.jsonBytes).fill(SPACE).set(text);
    return { file, bin: front.bin };
  }
  const jsonBytes = Math.ceil(text.length / 4) * 4;
  const offset = JSON_START + jsonBytes + CHUNK_HEADER;
  const bin = front.bin && { offset, length: front.bin.length };
  const out = new Uint8Array(bin ? offset + bin.length : JSON_START + jsonBytes);
  const header = view(out);
  [MAGIC, 2, out.length, jsonBytes, JSON_CHUNK].forEach((word, i) => header.setUint32(i * 4, word, true));
  out.fill(SPACE, JSON_START, JSON_START + jsonBytes).set(text, JSON_START);
  if (front.bin && bin) {
    header.setUint32(offset - 8, bin.length, true);
    header.setUint32(offset - 4, BIN_CHUNK, true);
    out.set(new Uint8Array(file, front.bin.offset, bin.length), offset);
  }
  return { file: out.buffer, bin };
}

/** Walks the chunks of a complete file. The loader takes the last JSON and binary chunk it meets, so a second one of
 * either would be loaded unchecked. */
export function checkChunks(bytes: Uint8Array): void {
  const file = view(bytes);
  let at = 12;
  for (let index = 0; at < bytes.length; index++) {
    if (index === MAX_CHUNKS || at + CHUNK_HEADER > bytes.length) throw badChunks();
    const type = file.getUint32(at + 4, true);
    if ((type === JSON_CHUNK && index !== 0) || (type === BIN_CHUNK && index !== 1)) throw badChunks();
    at += CHUNK_HEADER + file.getUint32(at, true);
  }
  if (at !== bytes.length) throw badChunks();
}

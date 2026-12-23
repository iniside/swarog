export const MIB = 1024 * 1024;

/** What is read before anything is known of the file: headers of most models fit. */
export const FRONT_BYTES = 64 * 1024;

/** Up to here a model loads by itself (D4). */
export const AUTO_LOAD_BYTES = 10 * MIB;
/** Up to both of these a model loads without a warning (D5). */
export const EASY_BYTES = 128 * MIB;
export const EASY_TRIANGLES = 2_000_000;
/** Above either of these there is no preview (D5). */
export const MAX_BYTES = 512 * MIB;
export const MAX_TRIANGLES = 12_000_000;

export const MAX_JSON_BYTES = 4 * MIB;
export const MAX_CHUNKS = 16;

export const MAX_NODES = 20_000;
export const MAX_DEPTH = 256;
export const MAX_DRAW_CALLS = 10_000;
/** Every light costs shader uniforms, of which a phone has few. */
export const MAX_LIGHTS = 64;
export const MAX_INSTANCES = 200_000;
export const MAX_JOINTS = 50_000;
export const MAX_MATERIALS = 4_096;
/** Vertices of a primitive times the times it is drawn: three.js walks them for skins and bounds. */
export const MAX_VERTICES = 50_000_000;

export const MAX_IMAGES = 512;
export const MAX_TEXTURES = 1_024;
export const MAX_IMAGE_SIDE = 16_384;
export const MAX_IMAGE_PIXELS = 8_192 * 8_192;
/** Over all images, each counted for every copy the graphics card takes of it: 1 GiB decoded. */
export const MAX_TOTAL_PIXELS = 16_384 * 16_384;

/** The loader's copies (views, accessors, images, derived geometry), each as a multiple of the file. */
export const DATA_FACTOR = 2;
export const DATA_SLACK_BYTES = 64 * MIB;
/** What one morph target costs each mesh object: a weight, and an entry in its table of names. */
export const TARGET_BYTES = 128;

/** What the page does with a checked model: load it, offer a button, warn first, or only offer the download. */
export type LoadDecision = 'load' | 'ask' | 'warn' | 'refuse';

/** D4 and D5 on the file's size and what it draws (`ModelReport.drawn`). */
export function decideLoad(bytes: number, drawn: number): LoadDecision {
  if (!(bytes <= MAX_BYTES && drawn <= MAX_TRIANGLES)) return 'refuse';
  if (bytes > EASY_BYTES || drawn > EASY_TRIANGLES) return 'warn';
  return bytes > AUTO_LOAD_BYTES ? 'ask' : 'load';
}

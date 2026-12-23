import { MAX_BYTES, MAX_JSON_BYTES, MAX_TRIANGLES, MIB } from './limits.ts';

/** The things a model may have too many of. */
export type Counted =
  | 'nodes'
  | 'draw calls'
  | 'lights'
  | 'instances'
  | 'joints'
  | 'vertices'
  | 'skinned vertices'
  | 'materials'
  | 'images'
  | 'textures';

/** Why a file is not shown. The page prints `GlbRefusal.text`; the code is for tests and logic. */
export type RefusalCode =
  // The file could not be read.
  | 'network'
  | 'http-status'
  | 'bad-answer'
  | 'short-answer'
  | 'changed'
  // It is no GLB, or a damaged one.
  | 'not-glb'
  | 'glb-version'
  | 'length-mismatch'
  | 'bad-chunks'
  | 'json-too-large'
  | 'bad-json'
  | 'bad-value'
  | 'bad-reference'
  | 'out-of-bounds'
  | 'two-parents'
  | 'node-cycle'
  | 'damaged'
  // It is sound but the preview does not take it.
  | 'nothing-to-draw'
  | 'extension'
  | 'layout'
  | 'external-file'
  | 'embedded-uri'
  | 'image-type'
  | 'bad-image'
  | 'too-deep'
  | 'too-many'
  | 'too-much-data'
  | 'image-too-large'
  | 'too-large'
  // The browser or the graphics card does not manage it.
  | 'no-webgl'
  | 'no-memory'
  | 'cannot-draw'
  | 'context-lost';

/** A file the viewer will not load. `text` is one or two plain English sentences; it may quote the file, so it is
 * set as text, never as markup. */
export class GlbRefusal extends Error {
  readonly code: RefusalCode;

  constructor(code: RefusalCode, text: string) {
    super(text);
    this.name = 'GlbRefusal';
    this.code = code;
  }

  get text(): string {
    return this.message;
  }
}

export const count = (n: number): string => n.toLocaleString('en-US');
export const mib = (bytes: number): string => `${(bytes / MIB).toFixed(1)} MiB`;

/** `bytes` as the portal's pages write a size (`pages::size`): "412 B", "0.4 KB", "96.4 MB", "412 MB". */
export function size(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  const unit = bytes < MIB ? 'KB' : bytes < 1024 * MIB ? 'MB' : 'GB';
  const value = bytes / { KB: 1024, MB: MIB, GB: 1024 * MIB }[unit];
  return `${value.toFixed(value >= 100 ? 0 : 1)} ${unit}`;
}

/** A name out of the file for a sentence: one line, no control or direction characters, cut short. */
export function quoted(name: string): string {
  const plain = name.slice(0, 200).replace(/[\p{C}\p{Z}]+/gu, ' ').trim();
  const cut = [...plain].slice(0, 60).join('');
  return `"${cut}${cut === plain ? '' : '...'}"`;
}

/** The file breaks the format at `where`. */
export const damaged = (
  code: 'bad-value' | 'bad-reference' | 'out-of-bounds',
  where: string,
  what: string,
): GlbRefusal => new GlbRefusal(code, `The file is damaged: ${where} ${what}.`);

const KNOWN: Record<string, string> = {
  KHR_draco_mesh_compression: 'Draco compression',
  EXT_meshopt_compression: 'meshopt compression',
  KHR_texture_basisu: 'KTX2 textures',
};

export const unsupportedExtension = (name: string): GlbRefusal =>
  new GlbRefusal(
    'extension',
    `It needs ${Object.hasOwn(KNOWN, name) ? KNOWN[name] : `the extension ${quoted(name)}`}, which is not supported.`,
  );

export const tooMany = (things: Counted, found: number, max: number): GlbRefusal =>
  new GlbRefusal('too-many', `This model has ${count(found)} ${things}. The preview takes up to ${count(max)}.`);

export const jsonTooLarge = (bytes: number): GlbRefusal =>
  new GlbRefusal(
    'json-too-large',
    `The description of this model takes ${mib(bytes)}. The preview reads up to ${mib(MAX_JSON_BYTES)}.`,
  );

/** three.js cannot read what is valid glTF. */
export const unreadableLayout = (where: string): GlbRefusal =>
  new GlbRefusal('layout', `This model stores its geometry in a way the preview cannot read (${where}).`);

/** Runs a check so that nothing but a `GlbRefusal` comes out of it. */
export function refusing<T>(check: () => T): T {
  try {
    return check();
  } catch (error) {
    if (error instanceof GlbRefusal) throw error;
    throw new GlbRefusal('damaged', 'The file is damaged in a way the preview cannot describe.');
  }
}

/** The refusal of D5, for a model `decideLoad` answers `refuse` for. */
export const tooLarge = (bytes: number, drawn: number): GlbRefusal =>
  new GlbRefusal(
    'too-large',
    `${size(bytes)} and ${count(drawn)} triangles is too large. The limit is ${MAX_BYTES / MIB} MiB and ${count(MAX_TRIANGLES)} triangles.`,
  );

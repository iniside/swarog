import { Budget, type Buffers, refuseUri, type View } from './buffers.ts';
import { imageSize } from './image-header.ts';
import { index, type Json, objects, optionalIndex, optionalObject, present, Used, whole } from './json.ts';
import { MAX_IMAGE_PIXELS, MAX_IMAGE_SIDE, MAX_IMAGES, MAX_TEXTURES, MAX_TOTAL_PIXELS } from './limits.ts';
import { count, damaged, GlbRefusal, quoted, tooMany, unsupportedExtension } from './refusal.ts';

const TYPES = ['image/png', 'image/jpeg', 'image/webp'];
const EMBEDDED = /^data:(image\/(?:png|jpeg|webp));base64,/;

/** An image some texture draws. */
export interface ModelImage {
  /** Its place in the images the loader gets. */
  index: number;
  /** For the reader: its name in the file, or its number there. */
  name: string;
  /** As the file declares it; the bytes may be another of the three types. */
  mimeType: string;
  /** Its bytes in the binary chunk, or the Base64 text of a `data:` address. */
  source: { bufferView: number; offset: number; length: number } | { base64: string };
  /** How many copies of it the graphics card takes: one for each sampler, and for use as colours and as data. */
  copies: number;
}

/** The images and textures of a file; only those a material uses go to the loader. */
export class Images {
  readonly list: ModelImage[];
  readonly #json: Json[];
  readonly #textures: Json[];
  readonly #samplers: Json[];
  readonly #buffers: Buffers;
  readonly #copied: Budget;
  /** The settings each image is drawn with. */
  readonly #through = new Map<ModelImage, Set<string>>();
  readonly #usedSamplers = new Used((i) => cleanSampler(this.#samplers[i] as Json, `samplers[${i}]`));
  readonly #usedImages = new Used((i) => this.#take(i));
  readonly #usedTextures = new Used((i) => this.#texture(i));

  constructor(root: Json, buffers: Buffers, fileSize: number) {
    this.#buffers = buffers;
    this.#copied = new Budget(fileSize);
    this.list = this.#usedImages.list;
    this.#json = objects(root, 'images');
    if (this.#json.length > MAX_IMAGES) throw tooMany('images', this.#json.length, MAX_IMAGES);
    // An address of another file is refused on an image nothing uses too.
    this.#json.forEach((image, i) => imageSource(image, buffers.views, `images[${i}]`));
    this.#textures = objects(root, 'textures');
    if (this.#textures.length > MAX_TEXTURES) throw tooMany('textures', this.#textures.length, MAX_TEXTURES);
    this.#samplers = objects(root, 'samplers');
  }

  /** The number under which the loader finds the texture `value` names. `colour` says whether it holds colours or data. */
  use(value: unknown, colour: boolean, where: string): number {
    const at = this.#usedTextures.add(index(value, this.#textures.length, where));
    const { source, sampler } = this.#usedTextures.list[at] as { source: number; sampler?: number };
    const image = this.list[source] as ModelImage;
    const through = this.#through.get(image) ?? new Set();
    this.#through.set(image, through.add(JSON.stringify([colour, this.#usedSamplers.list[sampler ?? -1] ?? {}])));
    image.copies = through.size;
    return at;
  }

  json(): Json {
    return {
      images: this.list.map(({ mimeType, source }) =>
        'base64' in source
          ? { mimeType, uri: `data:${mimeType};base64,${source.base64}` }
          : { mimeType, bufferView: source.bufferView },
      ),
      samplers: this.#usedSamplers.list,
      textures: this.#usedTextures.list,
    };
  }

  #texture(i: number): Json {
    const where = `textures[${i}]`;
    const texture = this.#textures[i] as Json;
    const source = this.#usedImages.add(index(textureSource(texture, where), this.#json.length, `${where}.source`));
    const at = optionalIndex(texture.sampler, this.#samplers.length, `${where}.sampler`);
    const sampler = at === undefined ? undefined : this.#usedSamplers.add(at);
    return present({ source, sampler });
  }

  #take(i: number): ModelImage {
    const image = this.#json[i] as Json;
    const source = imageSource(image, this.#buffers.views, `images[${i}]`);
    const mimeType = 'base64' in source ? EMBEDDED.exec(image.uri as string)?.[1] : image.mimeType;
    if (mimeType !== undefined && typeof mimeType !== 'string') {
      throw damaged('bad-value', `images[${i}].mimeType`, 'is not a text');
    }
    if (mimeType === undefined || !TYPES.includes(mimeType)) {
      throw new GlbRefusal(
        'image-type',
        `This model has a texture of the type ${quoted(mimeType ?? 'unknown')}. The preview shows PNG, JPEG and WebP.`,
      );
    }
    // Every image is decoded from a copy of its own.
    this.#copied.add('base64' in source ? source.base64.length : source.length);
    if ('bufferView' in source) source.bufferView = this.#buffers.useView(source.bufferView);
    const name = typeof image.name === 'string' && image.name.trim() !== '' ? quoted(image.name) : `image ${i + 1}`;
    return { index: this.list.length, name, mimeType, source, copies: 0 };
  }
}

function cleanSampler(sampler: Json, where: string): Json {
  const clean: Json = {};
  for (const key of ['magFilter', 'minFilter', 'wrapS', 'wrapT']) {
    if (sampler[key] !== undefined) clean[key] = whole(sampler[key], `${where}.${key}`);
  }
  return clean;
}

function imageSource(image: Json, views: View[], where: string): ModelImage['source'] {
  const bufferView = optionalIndex(image.bufferView, views.length, `${where}.bufferView`);
  if (image.uri === undefined) {
    if (bufferView === undefined) throw damaged('bad-value', where, 'has no data');
    const { byteOffset, byteLength } = views[bufferView] as View;
    return { bufferView, offset: byteOffset, length: byteLength };
  }
  const embedded = typeof image.uri === 'string' ? EMBEDDED.exec(image.uri) : null;
  if (!embedded) throw refuseUri(image.uri, `${where}.uri`);
  if (bufferView !== undefined) throw damaged('bad-value', where, 'has its data in two places');
  return { base64: (image.uri as string).slice(embedded[0].length) };
}

/** The image of a texture: the WebP one where it has it, else the plain one, which is what a file offers beside an
 * image type the preview does not read. */
function textureSource(texture: Json, where: string): unknown {
  const extensions = optionalObject(texture.extensions, `${where}.extensions`);
  const webp = optionalObject(extensions?.EXT_texture_webp, `${where}.extensions.EXT_texture_webp`);
  if (webp !== undefined) return webp.source;
  const other = Object.keys(extensions ?? {})[0];
  if (texture.source === undefined && other !== undefined) throw unsupportedExtension(other);
  return texture.source;
}

/** The bytes of an image of a checked model; `bin` is its binary chunk. */
export function imageBytes(image: ModelImage, bin: Uint8Array): Uint8Array<ArrayBufferLike> {
  if ('offset' in image.source) {
    return bin.subarray(image.source.offset, image.source.offset + image.source.length);
  }
  try {
    return Uint8Array.from(atob(image.source.base64), (c) => c.charCodeAt(0));
  } catch {
    throw unreadable(image);
  }
}

const unreadable = (image: ModelImage): GlbRefusal =>
  new GlbRefusal('bad-image', `The file is damaged: its image ${image.index} cannot be read.`);

/** Reads the size of every image in use from its own header and holds it against the limits. Returns the pixels of all
 * the copies the graphics card takes. */
export function checkPixels(images: ModelImage[], bin: Uint8Array): number {
  let total = 0;
  for (const image of images) {
    const size = imageSize(imageBytes(image, bin));
    if (size === null) throw unreadable(image);
    const pixels = size.width * size.height;
    total += pixels * image.copies;
    if (size.width > MAX_IMAGE_SIDE || size.height > MAX_IMAGE_SIDE || pixels > MAX_IMAGE_PIXELS) {
      throw new GlbRefusal(
        'image-too-large',
        `This model has a texture of ${count(size.width)} x ${count(size.height)} pixels, too large for the preview.`,
      );
    }
    if (total > MAX_TOTAL_PIXELS) {
      throw new GlbRefusal(
        'image-too-large',
        `The textures of this model have more than ${count(MAX_TOTAL_PIXELS)} pixels together, too many for the preview.`,
      );
    }
  }
  return total;
}

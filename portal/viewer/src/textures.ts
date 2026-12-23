import { type Material, type Texture, type TextureSource, type WebGLRenderer } from 'three';
import { imageSize } from './image-header.ts';
import { imageBytes, type ModelImage } from './images.ts';
import { materialsOf, type Model } from './model.ts';

/** A texture the model is shown without. */
export interface MissingTexture {
  name: string;
  why: string;
}

/** The materials' places that show one image. */
type Use = { material: Record<string, unknown>; slot: string; texture: Texture };

/** Decodes the images of `model` one after another and hands each to the graphics card, so that no more than one of them
 * is unpacked in the tab's memory. An image that fails leaves its materials without it and is returned with the reason. */
export async function fillTextures(
  model: Model,
  images: ModelImage[],
  bin: Uint8Array,
  renderer: WebGLRenderer,
  signal: AbortSignal,
): Promise<MissingTexture[]> {
  const missing: MissingTexture[] = [];
  for (const [source, uses] of usesOf(model)) {
    signal.throwIfAborted();
    const image = images[model.images.get(source) ?? -1];
    if (!image) continue;
    let bitmap: ImageBitmap;
    try {
      bitmap = await decode(imageBytes(image, bin));
    } catch {
      for (const { material, slot } of uses) material[slot] = null;
      missing.push({ name: image.name, why: 'the browser cannot decode it' });
      continue;
    }
    try {
      signal.throwIfAborted();
      source.data = bitmap;
      for (const { texture } of uses) {
        texture.needsUpdate = true;
        renderer.initTexture(texture);
      }
      // Else the card's process holds the unpacked copies of all images at once.
      renderer.getContext().finish();
    } finally {
      bitmap.close();
    }
  }
  return missing;
}

/** As three.js's ImageBitmapLoader decodes, from the bytes and without an address. */
function decode(bytes: Uint8Array): Promise<ImageBitmap> {
  const blob = new Blob([bytes as Uint8Array<ArrayBuffer>], { type: imageSize(bytes)?.mimeType ?? '' });
  return createImageBitmap(blob, { premultiplyAlpha: 'none', colorSpaceConversion: 'none' });
}

export const texturesOf = (material: Material): [string, Texture][] =>
  Object.entries(material).filter((entry): entry is [string, Texture] => (entry[1] as Texture | null)?.isTexture === true);

function usesOf(model: Model): Map<TextureSource<unknown>, Use[]> {
  const uses = new Map<TextureSource<unknown>, Use[]>();
  for (const material of materialsOf(model.root)) {
    for (const [slot, texture] of texturesOf(material)) {
      const source = texture.source;
      const of = uses.get(source) ?? [];
      of.push({ material: material as unknown as Record<string, unknown>, slot, texture });
      uses.set(source, of);
    }
  }
  return uses;
}

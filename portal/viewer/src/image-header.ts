/** Parts a JPEG may have before its frame header; a hostile one has millions. */
const MAX_JPEG_STEPS = 10_000;

export interface ImageSize {
  mimeType: 'image/png' | 'image/jpeg' | 'image/webp';
  width: number;
  height: number;
}

/** The size a PNG, JPEG or WebP declares in its header; null for anything else, a cut header and an empty image. */
export function imageSize(bytes: Uint8Array): ImageSize | null {
  const data = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const size = png(data) ?? jpeg(data) ?? webp(data);
  return size && size.width > 0 && size.height > 0 ? size : null;
}

const tag = (data: DataView, at: number): string =>
  String.fromCharCode(data.getUint8(at), data.getUint8(at + 1), data.getUint8(at + 2), data.getUint8(at + 3));

function png(data: DataView): ImageSize | null {
  if (data.byteLength < 24 || data.getUint32(0) !== 0x89504e47 || data.getUint32(4) !== 0x0d0a1a0a) return null;
  if (tag(data, 12) !== 'IHDR') return null;
  return { mimeType: 'image/png', width: data.getUint32(16), height: data.getUint32(20) };
}

function jpeg(data: DataView): ImageSize | null {
  if (data.byteLength < 4 || data.getUint16(0) !== 0xffd8) return null;
  let at = 2;
  for (let step = 0; step < MAX_JPEG_STEPS && at + 9 <= data.byteLength; step++) {
    if (data.getUint8(at) !== 0xff) return null;
    const marker = data.getUint8(at + 1);
    if (marker === 0xff) {
      at += 1;
      continue;
    }
    // C4, C8 and CC lie among the frame headers but are none.
    if (marker >= 0xc0 && marker <= 0xcf && marker !== 0xc4 && marker !== 0xc8 && marker !== 0xcc) {
      return { mimeType: 'image/jpeg', height: data.getUint16(at + 5), width: data.getUint16(at + 7) };
    }
    // Image data, or its end, before any frame header.
    if (marker === 0xda || marker === 0xd9) return null;
    const length = data.getUint16(at + 2);
    if (length < 2) return null;
    at += 2 + length;
  }
  return null;
}

function webp(data: DataView): ImageSize | null {
  if (data.byteLength < 30 || tag(data, 0) !== 'RIFF' || tag(data, 8) !== 'WEBP') return null;
  const mimeType = 'image/webp';
  switch (tag(data, 12)) {
    case 'VP8 ':
      if (data.getUint8(23) !== 0x9d || data.getUint16(24) !== 0x012a) return null;
      return { mimeType, width: data.getUint16(26, true) & 0x3fff, height: data.getUint16(28, true) & 0x3fff };
    case 'VP8L': {
      if (data.getUint8(20) !== 0x2f) return null;
      const bits = data.getUint32(21, true);
      return { mimeType, width: (bits & 0x3fff) + 1, height: ((bits >>> 14) & 0x3fff) + 1 };
    }
    case 'VP8X':
      return {
        mimeType,
        width: (data.getUint32(24, true) & 0xffffff) + 1,
        height: data.getUint16(27, true) + data.getUint8(29) * 0x10000 + 1,
      };
    default:
      return null;
  }
}

import { crc32, deflateSync, inflateSync } from 'node:zlib';

export interface Pixels {
  width: number;
  height: number;
  /** Red, green and blue of each pixel, row by row. */
  rgb: Uint8Array;
}

const SIGNATURE = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);

function part(type: string, content: Uint8Array): Buffer {
  const body = Buffer.concat([Buffer.from(type, 'latin1'), content]);
  const out = Buffer.alloc(body.length + 8);
  out.writeUInt32BE(content.length, 0);
  body.copy(out, 4);
  out.writeUInt32BE(crc32(body), body.length + 4);
  return out;
}

/** A PNG whose pixel at `x`, `y` has the colour `at` gives. */
export function png(width: number, height: number, at: (x: number, y: number) => number[]): Uint8Array {
  const rows = Buffer.alloc(height * (1 + width * 3));
  for (let y = 0; y < height; y++) {
    for (let x = 0; x < width; x++) rows.set(at(x, y), y * (1 + width * 3) + 1 + x * 3);
  }
  return packed(width, height, 2, deflateSync(rows));
}

/** A PNG of one shade of grey, small as a file whatever its size. */
export const greyPng = (width: number, height: number): Uint8Array =>
  packed(width, height, 0, deflateSync(Buffer.alloc(height * (1 + width), Buffer.concat([Buffer.of(0), Buffer.alloc(width, 150)])), { level: 9 }));

export function packed(width: number, height: number, colourType: number, rows: Uint8Array): Uint8Array {
  const header = Buffer.alloc(13);
  header.writeUInt32BE(width, 0);
  header.writeUInt32BE(height, 4);
  header.set([8, colourType], 8);
  return Buffer.concat([SIGNATURE, part('IHDR', header), part('IDAT', rows), part('IEND', Buffer.alloc(0))]);
}

/** Reads a screenshot of Chrome: 8 bits a channel, with or without alpha, not interlaced. */
export function read(file: Buffer): Pixels {
  const width = file.readUInt32BE(16);
  const height = file.readUInt32BE(20);
  const channels = { 2: 3, 6: 4 }[file[25] as number];
  if (file[24] !== 8 || channels === undefined || file[28] !== 0) throw new Error('not a PNG this check reads');
  const data: Buffer[] = [];
  for (let at = 8; at < file.length; at += file.readUInt32BE(at) + 12) {
    if (file.toString('latin1', at + 4, at + 8) === 'IDAT') data.push(file.subarray(at + 8, at + 8 + file.readUInt32BE(at)));
  }
  const rows = inflateSync(Buffer.concat(data));
  const wide = width * channels;
  const out = new Uint8Array(wide * height);
  for (let y = 0; y < height; y++) {
    const filter = rows[y * (wide + 1)];
    for (let i = 0; i < wide; i++) {
      const left = i >= channels ? (out[y * wide + i - channels] as number) : 0;
      const above = y > 0 ? (out[(y - 1) * wide + i] as number) : 0;
      const corner = i >= channels && y > 0 ? (out[(y - 1) * wide + i - channels] as number) : 0;
      const guess = [0, left, above, (left + above) >> 1, paeth(left, above, corner)][filter as number] as number;
      out[y * wide + i] = (rows[y * (wide + 1) + 1 + i] as number) + guess;
    }
  }
  const rgb = new Uint8Array(width * height * 3);
  for (let i = 0; i < width * height; i++) rgb.set(out.subarray(i * channels, i * channels + 3), i * 3);
  return { width, height, rgb };
}

function paeth(left: number, above: number, corner: number): number {
  const [a, b, c] = [Math.abs(above - corner), Math.abs(left - corner), Math.abs(left + above - 2 * corner)];
  return a <= b && a <= c ? left : b <= c ? above : corner;
}

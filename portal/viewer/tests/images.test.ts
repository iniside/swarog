import assert from 'node:assert/strict';
import { test } from 'node:test';
import { checkGlb } from '../src/check.ts';
import { imageSize } from '../src/image-header.ts';
import { imageBytes } from '../src/images.ts';
import { MAX_IMAGE_SIDE, MAX_IMAGES, MAX_MATERIALS, MAX_TEXTURES } from '../src/limits.ts';
import { type Any, checked, glb, pngHeader, refused, square, textured } from './fixture.ts';

const base64 = (bytes: Uint8Array) => Buffer.from(bytes).toString('base64');
const bytes = (...parts: (string | number[])[]) =>
  Uint8Array.from(parts.flatMap((part) => (typeof part === 'string' ? [...Buffer.from(part, 'latin1')] : part)));

test('the headers of PNG, JPEG and WebP give their size', () => {
  const jpeg = (frame: number) =>
    bytes([0xff, 0xd8, 0xff, 0xe0, 0, 4, 1, 2, 0xff, 0xff, 0xc4, 0, 3, 0], [0xff, frame, 0, 17, 8, 1, 44, 2, 88, 3]);
  const riff = (kind: string, rest: number[]) => bytes('RIFF', [0, 0, 0, 0], 'WEBP', kind, [0, 0, 0, 0], rest);
  const known: [string, Uint8Array, number, number][] = [
    ['image/png', pngHeader(640, 480), 640, 480],
    ['image/png', pngHeader(0xffffffff, 1), 0xffffffff, 1],
    ['image/jpeg', jpeg(0xc0), 600, 300],
    ['image/jpeg', jpeg(0xc2), 600, 300],
    ['image/webp', riff('VP8 ', [0, 0, 0, 0x9d, 1, 0x2a, 0x80, 0x42, 0xe0, 0x41]), 640, 480],
    // 640 - 1 in the low 14 bits, 480 - 1 in the next.
    ['image/webp', riff('VP8L', [0x2f, 0x7f, 0xc2, 0x77, 0, 0, 0, 0, 0, 0]), 640, 480],
    ['image/webp', riff('VP8X', [0, 0, 0, 0, 0x7f, 2, 0, 0xdf, 1, 0]), 640, 480],
    ['image/webp', riff('VP8X', [0, 0, 0, 0, 255, 255, 255, 255, 255, 255]), 0x1000000, 0x1000000],
  ];
  for (const [mimeType, header, width, height] of known) {
    assert.deepEqual(imageSize(header), { mimeType, width, height });
    for (let length = 0; length < 23; length++) assert.equal(imageSize(header.slice(0, length)), null);
  }
  const unknown = [
    pngHeader(0, 5),
    bytes('GIF89a', Array.from({ length: 30 }, () => 1)),
    bytes('<svg xmlns="http://www.w3.org/2000/svg"/>'),
    riff('VP8 ', [0, 0, 0, 1, 2, 3, 0x80, 2, 0xe0, 1]),
    // A segment of length 0, which would never move on, and image data without a frame header.
    bytes([0xff, 0xd8, 0xff, 0xe0, 0, 0, 0, 0, 0, 0, 0, 0, 0]),
    bytes([0xff, 0xd8, 0xff, 0xda, 0, 4, 0, 0, 0xff, 0xc0, 0, 17, 8, 0, 1, 0, 1, 3]),
    new Uint8Array(1024 * 1024).fill(0xff, 2).fill(0xd8, 1, 2).fill(0xff, 0, 1),
  ];
  for (const header of unknown) assert.equal(imageSize(header), null);
});

test('an image comes from a view or from Base64 in the JSON', () => {
  const inView = checked(textured);
  const [image] = inView.report.images;
  assert.ok(image);
  assert.equal(image.mimeType, 'image/png');
  assert.deepEqual(imageBytes(image, inView.bin).slice(0, 33), pngHeader(8, 8));

  const embedded = checked((json, bin) => {
    textured(json, bin);
    json.images = [{ uri: `data:image/png;base64,${base64(pngHeader(9, 9))}` }];
  });
  assert.deepEqual(imageBytes(embedded.report.images[0] as Any, embedded.bin), pngHeader(9, 9));
});

test('an image from anywhere else is refused', () => {
  const uri = (address: unknown) => () =>
    checked((json, bin) => {
      textured(json, bin);
      json.images = [{ uri: address }];
    });
  for (const address of ['https://evil.example/a.png', '//evil.example/a.png', 'textures/a.png', '', 'blob:x', ' data:,']) {
    refused('external-file', uri(address));
  }
  for (const address of [
    'data:image/svg+xml;base64,AAAA',
    'data:image/png,AAAA',
    'DATA:image/png;base64,AAAA',
    'data:image/png;charset=x;base64,AAAA',
  ]) {
    refused('embedded-uri', uri(address));
  }
  refused('bad-image', uri('data:image/png;base64,***'));
  refused('bad-image', uri('data:image/png;base64,AAAA'));
  refused('bad-value', uri(5));
  // An address is refused on an image nothing draws too.
  refused('external-file', () => checked((json) => (json.images = [{ uri: 'a.png' }])));
  refused('bad-value', () => checked((json) => (json.images = [{ mimeType: 'image/png' }])));
  refused('bad-value', () =>
    checked((json, bin) => {
      textured(json, bin);
      json.images[0].uri = `data:image/png;base64,${base64(pngHeader(9, 9))}`;
    }),
  );
});

test('only PNG, JPEG and WebP are drawn, by what the file says and by the bytes', () => {
  const typed = (mimeType: unknown) => () =>
    checked((json, bin) => {
      textured(json, bin);
      json.images[0].mimeType = mimeType;
    });
  assert.ok(typed('image/jpeg')());
  refused('image-type', typed('image/svg+xml'), /"image\/svg\+xml"/);
  refused('image-type', typed('image/ktx2'));
  refused('image-type', typed(undefined));
  for (const odd of [{}, 5, null, [[]], { toString: 1, valueOf: 1 }]) refused('bad-value', typed(odd));
  refused('bad-image', () =>
    checked((json, bin) => {
      textured(json, bin);
      bin.fill(0, 60);
    }),
  );
});

test('the pixels are capped for one image and for all, through every sampler', () => {
  const sized = (width: number, height: number, samplers = 1) => () =>
    checked((json, bin) => {
      textured(json, bin, width, height);
      json.samplers = Array.from({ length: samplers }, (_, i) => ({ minFilter: 9984 + i }));
      json.textures = Array.from({ length: samplers * 2 }, (_, i) => ({ source: 0, sampler: i % samplers }));
      json.materials = json.textures.map((_: Any, i: number) => ({ normalTexture: { index: i } }));
      const [primitive] = json.meshes[0].primitives;
      json.meshes[0].primitives = json.textures.map((_: Any, i: number) => ({ ...primitive, material: i }));
    });
  assert.equal(sized(8192, 8192, 4)().report.images[0]?.copies, 4);
  refused('image-too-large', sized(8192, 8192, 5), /together/);
  refused('image-too-large', sized(8193, 8192));
  assert.ok(sized(MAX_IMAGE_SIDE, 1)());
  refused('image-too-large', sized(MAX_IMAGE_SIDE + 1, 1), /16,385 x 1 /);
  refused('image-too-large', sized(0xffffffff, 0xffffffff));
});

test('an image used for colours and for data is two copies', () => {
  const used = (material: Any) => () =>
    checked((json, bin) => {
      textured(json, bin, 8192, 8192);
      json.samplers = [{}, { minFilter: 9984 }, { minFilter: 9985 }];
      json.textures = json.samplers.map((_: Any, sampler: number) => ({ source: 0, sampler }));
      json.materials = [material];
    });
  const [a, b, c] = [{ index: 0 }, { index: 1 }, { index: 2 }];
  const copies = (material: Any) => used(material)().report.images[0]?.copies;
  assert.equal(copies({ normalTexture: a, occlusionTexture: a }), 1);
  assert.equal(copies({ emissiveTexture: a, pbrMetallicRoughness: { baseColorTexture: a } }), 1);
  assert.equal(copies({ normalTexture: a, emissiveTexture: a }), 2);
  const extensions = (name: string, field: string) => ({ normalTexture: a, extensions: { [name]: { [field]: a } } });
  assert.equal(copies(extensions('KHR_materials_sheen', 'sheenColorTexture')), 2);
  assert.equal(copies(extensions('KHR_materials_sheen', 'sheenRoughnessTexture')), 1);
  assert.equal(copies(extensions('KHR_materials_specular', 'specularColorTexture')), 2);
  assert.equal(copies(extensions('KHR_materials_specular', 'specularTexture')), 1);
  const both = { normalTexture: a, occlusionTexture: b, emissiveTexture: a, pbrMetallicRoughness: { baseColorTexture: b } };
  assert.equal(copies(both), 4);
  refused('image-too-large', used({ ...both, extensions: { EXT_materials_bump: { bumpTexture: c } } }), /together/);
});

test('images and textures are counted', () => {
  const many = (images: number, textures: number) => () =>
    checked((json, bin) => {
      textured(json, bin);
      json.images = Array.from({ length: images }, () => json.images[0]);
      json.textures = Array.from({ length: textures }, () => ({ source: 0 }));
    });
  assert.ok(many(MAX_IMAGES, MAX_TEXTURES)());
  refused('too-many', many(MAX_IMAGES + 1, 1), /images/);
  refused('too-many', many(1, MAX_TEXTURES + 1), /textures/);
});

test('a texture takes the WebP image, and the plain one beside a type the preview does not read', () => {
  const extended = (extensions: Any, source?: number) => () =>
    checked((json, bin) => {
      textured(json, bin);
      json.images.push({ bufferView: 2, mimeType: 'image/avif' });
      json.textures = [{ source, extensions }];
    });
  assert.equal(extended({ EXT_texture_webp: { source: 0 } })().report.images[0]?.index, 0);
  assert.equal(extended({ EXT_texture_avif: { source: 1 } }, 0)().report.images[0]?.mimeType, 'image/png');
  refused('extension', extended({ EXT_texture_avif: { source: 1 } }), /EXT_texture_avif/);
  assert.ok(extended({ KHR_texture_basisu: { source: 1 } }, 0)());
  refused('extension', extended({ KHR_texture_basisu: { source: 1 } }), /KHR_texture_basisu/);
  refused('bad-reference', extended({}, 2));
  refused('bad-value', extended({}));
});

test('a material names a texture that exists and a channel the shader has', () => {
  const material = (change: (json: Any, use: Any) => void) => () =>
    checked((json, bin) => {
      textured(json, bin);
      change(json, json.materials[0].pbrMetallicRoughness.baseColorTexture);
    });
  refused('bad-reference', material((_, use) => (use.index = 1)));
  refused('bad-reference', material((json) => (json.materials[0].normalTexture = { index: 1 })));
  refused(
    'bad-reference',
    material((json) => (json.materials[0].extensions = { KHR_materials_sheen: { sheenColorTexture: { index: 1 } } })),
  );
  refused('bad-reference', material((json) => (json.textures[0].sampler = 0)));
  assert.ok(material((_, use) => (use.texCoord = 3))());
  refused('bad-value', material((_, use) => (use.texCoord = 4)));
  refused('bad-value', material((_, use) => (use.texCoord = '0; }')));
  refused(
    'bad-value',
    material((_, use) => (use.extensions = { KHR_texture_transform: { texCoord: '0; }' } })),
  );
  assert.ok(material((json) => (json.materials[0].extensions = { VENDOR_x: true }))());
});

test('images over the same bytes and materials are counted', () => {
  const using = (images: number, materials: number, bytes: number) => () => {
    const { json } = square();
    const bin = new Uint8Array(60 + bytes);
    textured(json, bin);
    json.buffers[0].byteLength = bin.length;
    json.bufferViews[2].byteLength = bytes;
    json.images = Array.from({ length: images }, () => json.images[0]);
    json.textures = json.images.map((_: Any, source: number) => ({ source }));
    json.materials = Array.from({ length: materials }, (_, i) => ({ normalTexture: { index: i % images } }));
    const [primitive] = json.meshes[0].primitives;
    json.meshes[0].primitives = json.materials.map((_: Any, material: number) => ({ ...primitive, material }));
    return checkGlb(glb(json, bin));
  };
  const mib = 1024 * 1024;
  assert.ok(using(66, 66, mib)());
  refused('too-much-data', using(67, 67, mib));
  assert.ok(using(1, MAX_MATERIALS, 64)());
  refused('too-many', using(1, MAX_MATERIALS + 1, 64), /materials/);
});

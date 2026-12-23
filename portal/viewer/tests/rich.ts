import { type Any, pngHeader } from './fixture.ts';

/** Stands in every field the preview does not use. */
export const LEAK = 'must not reach the loader';

/** A model with all the preview knows and much it does not: skin, morph targets, copies, lights, interleaved and sparse
 * vertices, every material extension, animations, cameras, names and extras. */
export function rich(): { json: Any; bin: Uint8Array } {
  const bin = new Uint8Array(1024);
  new Float32Array(bin.buffer).set(Array.from({ length: 128 }, (_, i) => (i * 7) % 11));
  new Uint16Array(bin.buffer, 512, 6).set([0, 1, 2, 0, 2, 3]);
  bin.set(pngHeader(16, 16), 528);
  bin.set(pngHeader(32, 8), 576);
  bin.set([0, 1, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0], 640);
  const extra = { name: LEAK, extras: { note: LEAK }, extensions: { VENDOR_any: { note: LEAK } } };
  const texture = (index: number, more: Any = {}) => ({ index, ...more });
  const attributes = {
    POSITION: 0,
    NORMAL: 1,
    TANGENT: 2,
    TEXCOORD_0: 3,
    TEXCOORD_1: 3,
    COLOR_0: 4,
    JOINTS_0: 5,
    WEIGHTS_0: 2,
    _VENDOR: 1,
  };
  const targets = [{ POSITION: 1, NORMAL: 1, TANGENT: 1 }, { POSITION: 7 }];
  const json: Any = {
    asset: { version: '2.0', generator: LEAK, copyright: LEAK },
    ...extra,
    extensionsUsed: ['KHR_materials_unlit', 'KHR_texture_transform', 'KHR_lights_punctual', 'VENDOR_any'],
    extensionsRequired: ['KHR_texture_transform'],
    extensions: {
      KHR_lights_punctual: {
        lights: [
          { ...extra, type: 'spot', color: [1, 0.5, 0], intensity: 3, range: 9, spot: { outerConeAngle: 0.5 } },
          { type: 'directional' },
        ],
      },
      VENDOR_any: { note: LEAK },
    },
    scene: 1,
    scenes: [{ nodes: [7], ...extra }, { nodes: [0, 5, 6], ...extra }],
    nodes: [
      { ...extra, children: [1, 2, 3], translation: [1, 2, 3], rotation: [0, 0, 0, 1], scale: [2, 2, 2] },
      { ...extra, mesh: 0, skin: 0, weights: [0.25, 0.5] },
      { mesh: 1, camera: 0, extensions: { KHR_lights_punctual: { light: 0 } } },
      { mesh: 1, matrix: [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 5, 0, 0, 1] },
      { translation: [0, 1, 0] },
      { mesh: 2, extensions: { EXT_mesh_gpu_instancing: { attributes: { TRANSLATION: 1, _ID: 1 } } } },
      { extensions: { KHR_lights_punctual: { light: 1 } }, children: [4] },
      { mesh: 3 },
    ],
    skins: [{ ...extra, joints: [4, 1], inverseBindMatrices: 6, skeleton: 0 }],
    cameras: [{ ...extra, type: 'perspective', perspective: { yfov: 1, znear: 0.1 } }],
    meshes: [
      { ...extra, weights: [0.5, 0], primitives: [{ ...extra, attributes, indices: 8, material: 0, targets }] },
      {
        primitives: [
          { attributes: { POSITION: 7, NORMAL: 1 }, material: 1 },
          { attributes: { POSITION: 0 }, mode: 0, material: 2 },
          { attributes: { POSITION: 0, TEXCOORD_0: 3 }, mode: 3, material: 1 },
        ],
      },
      { primitives: [{ attributes: { POSITION: 0 }, indices: 8, mode: 5 }, { attributes: { POSITION: 9, NORMAL: 10 } }] },
      { primitives: [{ attributes: { POSITION: 0 }, material: 3, extras: LEAK }] },
    ],
    accessors: [
      { ...extra, bufferView: 0, componentType: 5126, type: 'VEC3', count: 4, min: [0, 0, 0], max: [9, 9, 9] },
      { bufferView: 0, byteOffset: 48, componentType: 5126, type: 'VEC3', count: 4 },
      { bufferView: 0, byteOffset: 96, componentType: 5126, type: 'VEC4', count: 4 },
      { bufferView: 0, byteOffset: 160, componentType: 5126, type: 'VEC2', count: 4 },
      { bufferView: 0, byteOffset: 192, componentType: 5121, type: 'VEC3', count: 4, normalized: true },
      { bufferView: 4, componentType: 5121, type: 'VEC4', count: 4 },
      { bufferView: 0, byteOffset: 256, componentType: 5126, type: 'MAT4', count: 2 },
      {
        componentType: 5126,
        type: 'VEC3',
        count: 4,
        sparse: {
          count: 1,
          indices: { bufferView: 4, componentType: 5121, extras: LEAK },
          values: { bufferView: 0, byteOffset: 36 },
        },
      },
      { bufferView: 1, componentType: 5123, type: 'SCALAR', count: 6 },
      { bufferView: 5, componentType: 5126, type: 'VEC3', count: 4 },
      { bufferView: 5, byteOffset: 12, componentType: 5126, type: 'VEC3', count: 4 },
    ],
    bufferViews: [
      { ...extra, buffer: 0, byteLength: 512 },
      { buffer: 0, byteOffset: 512, byteLength: 12 },
      { buffer: 0, byteOffset: 528, byteLength: 33 },
      { buffer: 0, byteOffset: 576, byteLength: 33 },
      { buffer: 0, byteOffset: 640, byteLength: 16 },
      { buffer: 0, byteOffset: 0, byteLength: 96, byteStride: 24 },
    ],
    buffers: [{ ...extra, byteLength: 1024 }],
    images: [
      { ...extra, bufferView: 2, mimeType: 'image/png' },
      { bufferView: 3, mimeType: 'image/webp' },
      { uri: `data:image/png;base64,${Buffer.from(pngHeader(4, 4)).toString('base64')}` },
    ],
    samplers: [{ ...extra, magFilter: 9728, wrapS: 33071 }],
    textures: [
      { ...extra, source: 0 },
      { source: 0, sampler: 0, extensions: { EXT_texture_webp: { source: 1 } } },
      { source: 2 },
    ],
    materials: [
      {
        ...extra,
        pbrMetallicRoughness: {
          baseColorFactor: [1, 0, 0.5, 0.75],
          baseColorTexture: texture(0, {
            extensions: { KHR_texture_transform: { offset: [0.5, 0], scale: [2, 3], rotation: 1, texCoord: 1 } },
          }),
          metallicFactor: 0.25,
          roughnessFactor: 0.125,
          metallicRoughnessTexture: texture(1),
        },
        normalTexture: texture(2, { scale: 0.5, texCoord: 1 }),
        occlusionTexture: texture(0, { strength: 0.25 }),
        emissiveFactor: [0, 1, 0],
        emissiveTexture: texture(0),
        alphaMode: 'MASK',
        alphaCutoff: 0.25,
        doubleSided: true,
        extensions: {
          EXT_materials_bump: { bumpFactor: 0.5, bumpTexture: texture(0) },
          KHR_materials_anisotropy: { anisotropyStrength: 0.5, anisotropyRotation: 1, anisotropyTexture: texture(1) },
          KHR_materials_clearcoat: {
            clearcoatFactor: 0.5,
            clearcoatTexture: texture(0),
            clearcoatRoughnessFactor: 0.25,
            clearcoatRoughnessTexture: texture(1),
            clearcoatNormalTexture: texture(2, { scale: 2 }),
          },
          KHR_materials_diffuse_roughness: { diffuseRoughnessFactor: 0.5, diffuseRoughnessTexture: texture(0) },
          KHR_materials_dispersion: { dispersion: 0.5 },
          KHR_materials_emissive_strength: { emissiveStrength: 4 },
          KHR_materials_ior: { ior: 1.25 },
          KHR_materials_iridescence: {
            iridescenceFactor: 0.5,
            iridescenceTexture: texture(0),
            iridescenceIor: 1.5,
            iridescenceThicknessMinimum: 50,
            iridescenceThicknessMaximum: 500,
            iridescenceThicknessTexture: texture(1),
          },
          KHR_materials_sheen: {
            sheenColorFactor: [0, 0, 1],
            sheenColorTexture: texture(0),
            sheenRoughnessFactor: 0.5,
            sheenRoughnessTexture: texture(1),
          },
          KHR_materials_specular: {
            specularFactor: 0.5,
            specularTexture: texture(0),
            specularColorFactor: [1, 0, 0],
            specularColorTexture: texture(1),
          },
          KHR_materials_transmission: { transmissionFactor: 0.5, transmissionTexture: texture(0) },
          KHR_materials_volume: {
            thicknessFactor: 0.5,
            thicknessTexture: texture(0),
            attenuationDistance: 2,
            attenuationColor: [0, 1, 1],
          },
          VENDOR_any: { note: LEAK },
        },
      },
      { alphaMode: 'BLEND', pbrMetallicRoughness: { baseColorTexture: texture(2) } },
      { extensions: { KHR_materials_unlit: {} }, pbrMetallicRoughness: { baseColorFactor: [0, 1, 0, 1] } },
      { emissiveFactor: [1, 1, 1] },
    ],
    animations: [
      {
        ...extra,
        // The loader takes these numbers for places in `parameters`.
        parameters: [3, 1],
        samplers: [{ input: 0, output: 1 }],
        channels: [{ sampler: 0, target: { node: 0, path: 'translation' } }],
      },
    ],
  };
  return { json, bin };
}

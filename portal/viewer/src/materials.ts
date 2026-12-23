import type { Images } from './images.ts';
import { index, type Json, numbers, object, objects, optionalNumber, optionalObject, present, Used, wholeOr } from './json.ts';
import { MAX_MATERIALS } from './limits.ts';
import { damaged, tooMany } from './refusal.ts';

/** A number, a list of so many numbers, or a texture with the number fields it carries itself. */
type Field = 'number' | 2 | 3 | 4 | string[];
type Fields = Record<string, Field>;

const PBR: Fields = {
  baseColorFactor: 4,
  baseColorTexture: [],
  metallicFactor: 'number',
  roughnessFactor: 'number',
  metallicRoughnessTexture: [],
};
const MATERIAL: Fields = {
  normalTexture: ['scale'],
  occlusionTexture: ['strength'],
  emissiveFactor: 3,
  emissiveTexture: [],
  alphaCutoff: 'number',
};
const TRANSFORM: Fields = { offset: 2, rotation: 'number', scale: 2 };
const TRANSFORM_NAME = 'KHR_texture_transform';
const UNLIT = 'KHR_materials_unlit';

/** The textures that hold colours; the graphics card keeps them apart from data. */
const COLOURS = ['baseColorTexture', 'emissiveTexture', 'sheenColorTexture', 'specularColorTexture'];

/** The material extensions of GLTFLoader and all it reads of each. */
const EXTENSIONS: Record<string, Fields> = {
  EXT_materials_bump: { bumpFactor: 'number', bumpTexture: [] },
  KHR_materials_anisotropy: { anisotropyStrength: 'number', anisotropyRotation: 'number', anisotropyTexture: [] },
  KHR_materials_clearcoat: {
    clearcoatFactor: 'number',
    clearcoatTexture: [],
    clearcoatRoughnessFactor: 'number',
    clearcoatRoughnessTexture: [],
    clearcoatNormalTexture: ['scale'],
  },
  KHR_materials_diffuse_roughness: { diffuseRoughnessFactor: 'number', diffuseRoughnessTexture: [] },
  KHR_materials_dispersion: { dispersion: 'number' },
  KHR_materials_emissive_strength: { emissiveStrength: 'number' },
  KHR_materials_ior: { ior: 'number' },
  KHR_materials_iridescence: {
    iridescenceFactor: 'number',
    iridescenceTexture: [],
    iridescenceIor: 'number',
    iridescenceThicknessMinimum: 'number',
    iridescenceThicknessMaximum: 'number',
    iridescenceThicknessTexture: [],
  },
  KHR_materials_sheen: {
    sheenColorFactor: 3,
    sheenColorTexture: [],
    sheenRoughnessFactor: 'number',
    sheenRoughnessTexture: [],
  },
  KHR_materials_specular: {
    specularFactor: 'number',
    specularTexture: [],
    specularColorFactor: 3,
    specularColorTexture: [],
  },
  KHR_materials_transmission: { transmissionFactor: 'number', transmissionTexture: [] },
  [UNLIT]: {},
  KHR_materials_volume: {
    thicknessFactor: 'number',
    thicknessTexture: [],
    attenuationDistance: 'number',
    attenuationColor: 3,
  },
};

/** Texture channels three.js has a name for. */
const MAX_TEXTURE_CHANNEL = 3;

/** Extensions of a material or a texture's use that a file may require. */
export const MATERIAL_EXTENSIONS = [...Object.keys(EXTENSIONS), TRANSFORM_NAME];

/** The materials of a file; only those a mesh uses go to the loader. */
export class Materials {
  /** The extensions the loader acts on only when the file declares them. */
  readonly declared = new Set<string>();
  readonly #json: Json[];
  readonly #images: Images;
  readonly #used = new Used((i) => this.#material(this.#json[i] as Json, `materials[${i}]`));

  constructor(root: Json, images: Images) {
    this.#json = objects(root, 'materials');
    this.#images = images;
  }

  /** The number under which the loader finds the material `value` names. */
  use(value: unknown, where: string): number {
    const at = this.#used.add(index(value, this.#json.length, where));
    if (at >= MAX_MATERIALS) throw tooMany('materials', at + 1, MAX_MATERIALS);
    return at;
  }

  json(): Json {
    return { materials: this.#used.list };
  }

  #material(material: Json, where: string): Json {
    const { alphaMode, doubleSided } = material;
    if (alphaMode !== undefined && alphaMode !== 'OPAQUE' && alphaMode !== 'MASK' && alphaMode !== 'BLEND') {
      throw damaged('bad-value', `${where}.alphaMode`, 'is unknown');
    }
    if (doubleSided !== undefined && typeof doubleSided !== 'boolean') {
      throw damaged('bad-value', `${where}.doubleSided`, 'is neither true nor false');
    }
    const pbr = optionalObject(material.pbrMetallicRoughness, `${where}.pbrMetallicRoughness`);
    const given = optionalObject(material.extensions, `${where}.extensions`) ?? {};
    const extensions: Json = {};
    for (const [name, fields] of Object.entries(EXTENSIONS)) {
      const extension = optionalObject(given[name], `${where}.extensions.${name}`);
      if (extension === undefined) continue;
      extensions[name] = this.#fields(extension, fields, `${where}.extensions.${name}`);
      if (name === UNLIT) this.declared.add(name);
    }
    return {
      ...this.#fields(material, MATERIAL, where),
      ...present({
        alphaMode,
        doubleSided,
        pbrMetallicRoughness: pbr && this.#fields(pbr, PBR, `${where}.pbrMetallicRoughness`),
        extensions: Object.keys(extensions).length > 0 ? extensions : undefined,
      }),
    };
  }

  #fields(owner: Json, fields: Fields, where: string): Json {
    const clean: Json = {};
    for (const [name, field] of Object.entries(fields)) {
      const value = owner[name];
      if (value === undefined) continue;
      const at = `${where}.${name}`;
      if (field === 'number') clean[name] = optionalNumber(value, at);
      else if (typeof field === 'number') clean[name] = numbers(value, field, at);
      else clean[name] = this.#texture(object(value, at), field, COLOURS.includes(name), at);
    }
    return clean;
  }

  #texture(use: Json, own: string[], colour: boolean, where: string): Json {
    const clean: Json = { index: this.#images.use(use.index, colour, `${where}.index`), ...channel(use, where) };
    for (const name of own) {
      const value = optionalNumber(use[name], `${where}.${name}`);
      if (value !== undefined) clean[name] = value;
    }
    const at = `${where}.extensions.${TRANSFORM_NAME}`;
    const moved = optionalObject(optionalObject(use.extensions, `${where}.extensions`)?.[TRANSFORM_NAME], at);
    if (moved !== undefined) {
      this.declared.add(TRANSFORM_NAME);
      clean.extensions = { [TRANSFORM_NAME]: { ...this.#fields(moved, TRANSFORM, at), ...channel(moved, at) } };
    }
    return clean;
  }
}

/** three.js writes this number into the text of its shader. */
function channel(use: Json, where: string): Json {
  if (use.texCoord === undefined) return {};
  const texCoord = wholeOr(use.texCoord, 0, `${where}.texCoord`);
  if (texCoord > MAX_TEXTURE_CHANNEL) {
    throw damaged('bad-value', `${where}.texCoord`, `is above ${MAX_TEXTURE_CHANNEL}`);
  }
  return { texCoord };
}

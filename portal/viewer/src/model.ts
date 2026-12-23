import {
  Box3,
  type BufferAttribute,
  type BufferGeometry,
  type InstancedMesh,
  type InterleavedBufferAttribute,
  type Light,
  LoadingManager,
  type Material,
  Matrix4,
  Mesh,
  type Object3D,
  type PointLight,
  type SkinnedMesh,
  Sphere,
  Texture,
  TextureSource,
  Vector3,
} from 'three';
import { GLTFLoader } from 'three/examples/jsm/loaders/GLTFLoader.js';
import { GlbRefusal } from './refusal.ts';

export interface Model {
  root: Object3D;
  /** What is drawn, in the coordinates of the file. */
  bounds: Box3;
  /** The image of the checked file each texture waits for: the loader decodes none. */
  images: Map<TextureSource<unknown>, number>;
}

/** Builds the scene of a file `checkGlb` let through. Its textures have no pixels yet. */
export async function parseModel(glb: ArrayBuffer): Promise<Model> {
  const manager = new LoadingManager();
  manager.setURLModifier((url) => {
    throw new Error(`the preview fetches nothing: ${url.slice(0, 80)}`);
  });
  const images = new Map<TextureSource<unknown>, number>();
  const sources: TextureSource<unknown>[] = [];
  const loader = new GLTFLoader(manager);
  loader.register((parser) => {
    // The loader's own makes a blob: address, which the page's policy blocks; the settings it puts on the texture stay.
    parser.loadImageSource = async (index: number) => {
      const source = (sources[index] ??= new TextureSource(null));
      images.set(source, index);
      const texture = new Texture();
      texture.source = source;
      return texture;
    };
    return { name: 'portal-images' };
  });
  let root: Object3D;
  try {
    root = (await loader.parseAsync(glb, '')).scene;
  } catch {
    throw new GlbRefusal('cannot-draw', 'The preview could not build this model.');
  }
  withoutEmptySkins(root);
  const bounds = measure(root);
  expose(root, bounds);
  return { root, bounds, images };
}

/** The loader gives every use of a mesh a skin once one node has it; without its skeleton nothing of it would show. */
function withoutEmptySkins(root: Object3D): void {
  const bare: SkinnedMesh[] = [];
  root.traverse((object) => {
    const mesh = object as SkinnedMesh;
    if (mesh.isSkinnedMesh && !mesh.skeleton) bare.push(mesh);
  });
  for (const mesh of bare) {
    const plain = new Mesh().copy(mesh as Mesh, false);
    plain.add(...mesh.children);
    mesh.parent?.add(plain);
    mesh.removeFromParent();
  }
}

/** Something three.js draws. */
export type Drawn = Mesh & Partial<Pick<SkinnedMesh | InstancedMesh, 'boundingBox' | 'boundingSphere'>>;

export function drawnIn(root: Object3D): Drawn[] {
  const drawn: Drawn[] = [];
  root.traverse((object) => {
    if ((object as Mesh).geometry) drawn.push(object as Drawn);
  });
  return drawn;
}

export const materialsOf = (root: Object3D): Set<Material> =>
  new Set(drawnIn(root).flatMap((object) => object.material));

/** The bounds of the vertices themselves: those the file states may be wrong. Skins count where their joints stand. */
function measure(root: Object3D): Box3 {
  root.updateMatrixWorld(true);
  const all = new Box3();
  const measured = new Map<BufferGeometry, Box3>();
  for (const object of drawnIn(root)) {
    const { geometry } = object;
    let box = measured.get(geometry) ?? boxOfGeometry(geometry);
    measured.set(geometry, box);
    geometry.boundingSphere = sphereOf(box);
    const own = object as Mesh as SkinnedMesh & InstancedMesh;
    if (own.isSkinnedMesh || own.isInstancedMesh) {
      box = own.isSkinnedMesh ? boxOfSkin(own) : boxOfCopies(own, box);
      own.boundingSphere = sphereOf(box);
    }
    // Everything is in view when the first picture is drawn, and three.js would measure a skin again to leave it out.
    object.frustumCulled = false;
    unite(all, box.clone().applyMatrix4(object.matrixWorld));
  }
  if (all.isEmpty()) {
    throw new GlbRefusal('nothing-to-draw', 'The file is damaged: no part of the model has a place in space.');
  }
  return all;
}

/** The box around `count` points, without those that are not finite: a file may keep some that nothing draws. */
function boxOf(count: number, place: (i: number, into: Vector3) => void): Box3 {
  const box = new Box3();
  const point = new Vector3();
  for (let i = 0; i < count; i++) {
    place(i, point);
    if (Number.isFinite(point.x + point.y + point.z)) box.expandByPoint(point);
  }
  return box;
}

const boxOfAttribute = (attribute: Placed): Box3 =>
  boxOf(attribute.count, (i, into) => into.fromBufferAttribute(attribute, i));

/** With every morph target as far as it can move the vertices. */
function boxOfGeometry(geometry: BufferGeometry): Box3 {
  const still = boxOfAttribute(geometry.attributes.position as Placed);
  const box = still.clone();
  for (const target of geometry.morphAttributes.position ?? []) {
    const moves = boxOfAttribute(target);
    unite(box, new Box3(moves.min.add(still.min), moves.max.add(still.max)));
  }
  return box;
}

function boxOfSkin(mesh: SkinnedMesh): Box3 {
  try {
    return boxOf((mesh.geometry.attributes.position as Placed).count, (i, into) => mesh.getVertexPosition(i, into));
  } catch {
    throw new GlbRefusal('bad-value', 'The file is damaged: a vertex follows a joint its skin does not have.');
  }
}

function boxOfCopies(mesh: InstancedMesh, one: Box3): Box3 {
  const box = new Box3();
  const place = new Matrix4();
  for (let i = 0; i < mesh.count; i++) {
    mesh.getMatrixAt(i, place);
    unite(box, one.clone().applyMatrix4(place));
  }
  return box;
}

function unite(box: Box3, other: Box3): void {
  if ([...other.min, ...other.max].every(Number.isFinite)) box.union(other);
}

const sphereOf = (box: Box3): Sphere => box.getBoundingSphere(new Sphere());

/** Dims the lights of the file together, so that the strongest gives a white surface at the model's bounds its full
 * brightness and no more: files give lamps in units a camera would be exposed for. Weaker lights stay as they are. */
function expose(root: Object3D, bounds: Box3): void {
  const { radius } = sphereOf(bounds);
  const lights: Light[] = [];
  let strongest = 0;
  root.traverse((object) => {
    const light = object as Light & Partial<PointLight>;
    if (!light.isLight) return;
    lights.push(light);
    const away = bounds.distanceToPoint(new Vector3().setFromMatrixPosition(light.matrixWorld));
    // A point or spot light has a `distance` it reaches, or 0. Inside the model it is taken as a radius away.
    if (light.distance && away > light.distance) return;
    const falloff = light.distance === undefined ? 1 : Math.max(away, radius) ** 2 || 1;
    strongest = Math.max(strongest, (light.intensity * Math.max(...light.color.toArray())) / falloff);
  });
  if (strongest > Math.PI) for (const light of lights) light.intensity *= Math.PI / strongest;
}

type Placed = BufferAttribute | InterleavedBufferAttribute;

/** Lets go of the vertices once the graphics card has them. */
export function releaseAfterUpload(root: Object3D): void {
  const release = function (this: { array: unknown }): void {
    this.array = null;
  };
  // Interleaved attributes share the array of one buffer, a morph target perhaps with what it moves.
  const holder = (attribute: Placed) => ('data' in attribute ? attribute.data : attribute);
  const geometries = drawnIn(root).map((object) => object.geometry);
  // Morph targets are read once more, into a texture.
  const kept = new Set(geometries.flatMap(({ morphAttributes }) => Object.values(morphAttributes).flat().map(holder)));
  for (const { attributes, index } of geometries) {
    for (const attribute of [...Object.values(attributes), ...(index ? [index] : [])]) {
      const held = holder(attribute as Placed);
      if (!kept.has(held)) held.onUpload(release);
    }
  }
}

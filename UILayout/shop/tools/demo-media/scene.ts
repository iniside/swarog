// Draws the fake ERP's demo products from the design system's procedural models.
import {
  ACESFilmicToneMapping, Box3, DirectionalLight, DoubleSide, Group, HemisphereLight, Mesh, MeshStandardMaterial,
  PerspectiveCamera, PMREMGenerator, Scene, SRGBColorSpace, Vector3, WebGLRenderer,
} from 'three';
import { RoomEnvironment } from 'three/examples/jsm/environments/RoomEnvironment.js';
import { GLTFExporter } from 'three/examples/jsm/exporters/GLTFExporter.js';
import { readPalette } from '../../../shop-design-system/src/three/palette';
import type { FinishId, WoodId } from '../../../shop-design-system/src/three/palette';
import { buildParts } from '../../../shop-design-system/src/three/procedural';
import type { Role, Silhouette } from '../../../shop-design-system/src/three/procedural';
import '../../../shop-design-system/tokens.css';

const SIZE = 640;
const FIT = 2.6;

interface Item { file: string; shape: Silhouette; wood?: WoodId; finish?: FinishId; scale?: number }

const items: Item[] = [
  { file: 'chef-oak-satin', shape: 'knife', wood: 'oak', finish: 'satin' },
  { file: 'chef-oak-forge', shape: 'knife', wood: 'oak', finish: 'forge' },
  { file: 'chef-walnut-satin', shape: 'knife', wood: 'walnut', finish: 'satin' },
  { file: 'chef-walnut-forge', shape: 'knife', wood: 'walnut', finish: 'forge' },
  { file: 'pan-24', shape: 'pan', scale: 0.78 },
  { file: 'pan-28', shape: 'pan', scale: 0.89 },
  { file: 'pan-32', shape: 'pan', scale: 1 },
  { file: 'hatchet-oak', shape: 'axe', wood: 'oak' },
  { file: 'hatchet-walnut', shape: 'axe', wood: 'walnut' },
  { file: 'hatchet-ash', shape: 'axe', wood: 'ash' },
  { file: 'poker', shape: 'tool' },
];

/** The item whose 3D model is written. */
const MODEL = 'chef-oak-satin';

/** Pitch, yaw and roll of each picture of a product. */
const views: Record<Silhouette, [number, number, number][]> = {
  knife: [[0.25, -0.35, 0.45], [1.1, 0.3, 0.2]],
  pan: [[0.75, -0.5, 0], [1.35, 0.15, 0]],
  axe: [[0.1, -0.45, -0.5], [0.35, 0.9, -0.2]],
  tool: [[0.1, -0.3, -0.75], [0.5, 0.8, -0.4]],
  hook: [[0.2, -0.3, 0]],
  candle: [[0.2, -0.3, 0]],
  bottle: [[0.2, -0.3, 0]],
};

const palette = readPalette(document.documentElement);

function model({ shape, wood = 'oak', finish = 'satin' }: Item): Group {
  const material = (role: Role) => {
    const look = {
      steel: { color: palette.steel[finish], metalness: 1, roughness: finish === 'forge' ? 0.72 : 0.3 },
      wood: { color: palette.wood[wood], metalness: 0, roughness: 0.78 },
      iron: { color: palette.iron, metalness: 0.75, roughness: 0.62 },
      wax: { color: palette.wax, metalness: 0, roughness: 0.9 },
      glass: { color: palette.glass, metalness: 0.1, roughness: 0.08 },
      label: { color: palette.wax, metalness: 0, roughness: 0.95 },
      flame: { color: palette.accent, metalness: 0, roughness: 1 },
    }[role];
    const made = new MeshStandardMaterial({ ...look, side: DoubleSide });
    made.name = role;
    return made;
  };
  const group = new Group();
  for (const part of buildParts(shape)) {
    const mesh = new Mesh(part.geometry, material(part.role));
    mesh.name = part.role;
    if (part.position) mesh.position.set(...part.position);
    if (part.rotation) mesh.rotation.set(...part.rotation);
    group.add(mesh);
  }
  return group;
}

const renderer = new WebGLRenderer({ antialias: true, alpha: true, preserveDrawingBuffer: true });
renderer.outputColorSpace = SRGBColorSpace;
// The tone mapping the storefront's viewer draws with.
renderer.toneMapping = ACESFilmicToneMapping;
renderer.setSize(SIZE, SIZE);
document.body.append(renderer.domElement);

const scene = new Scene();
scene.environment = new PMREMGenerator(renderer).fromScene(new RoomEnvironment(), 0.04).texture;
scene.environmentIntensity = 0.32;
scene.add(new HemisphereLight(palette.text, palette.ground, 0.4));
for (const [position, color, intensity] of [
  [[-3.2, -0.8, 2.4], palette.key, 3.1],
  [[2.5, 3, 2], palette.text, 0.7],
  [[0.5, 1.5, -3], palette.accent, 1.4],
] as const) {
  const light = new DirectionalLight(color, intensity);
  light.position.set(...position);
  scene.add(light);
}
const camera = new PerspectiveCamera(32, 1, 0.1, 50);
camera.position.set(0, 0.35, 5.4);
camera.lookAt(0, 0, 0);

function picture(item: Item, [pitch, yaw, roll]: [number, number, number]): string {
  const object = model(item);
  const turned = new Group();
  turned.add(object);
  turned.rotation.set(pitch, yaw, roll);
  turned.updateMatrixWorld(true);
  const box = new Box3().setFromObject(turned, true);
  const size = box.getSize(new Vector3());
  const framed = new Group();
  framed.add(turned);
  framed.scale.setScalar((FIT / Math.max(size.x, size.y, size.z)) * (item.scale ?? 1));
  framed.position.copy(box.getCenter(new Vector3()).multiplyScalar(-framed.scale.x));
  scene.add(framed);
  renderer.render(scene, camera);
  scene.remove(framed);
  return renderer.domElement.toDataURL('image/webp', 0.82);
}

async function renderAll(): Promise<Record<string, string>> {
  const out: Record<string, string> = {};
  for (const item of items) {
    views[item.shape].forEach((view, i) => {
      out[`${item.file}-${i + 1}.webp`] = picture(item, view);
    });
  }
  const glb = (await new GLTFExporter().parseAsync(model(items.find((i) => i.file === MODEL)!), { binary: true })) as ArrayBuffer;
  out[`${MODEL}.glb`] = await new Promise((done) => {
    const reader = new FileReader();
    reader.onload = () => done(reader.result as string);
    reader.readAsDataURL(new Blob([glb]));
  });
  return out;
}

Object.assign(window, { renderAll });

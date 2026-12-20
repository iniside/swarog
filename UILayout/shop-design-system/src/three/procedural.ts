import {
  BoxGeometry,
  ConeGeometry,
  CylinderGeometry,
  ExtrudeGeometry,
  LatheGeometry,
  Shape as Profile,
  TorusGeometry,
  Vector2,
} from 'three';
import type { BufferGeometry } from 'three';

export type Silhouette = 'knife' | 'pan' | 'axe' | 'tool' | 'hook' | 'candle' | 'bottle';
export type Role = 'steel' | 'wood' | 'iron' | 'wax' | 'glass' | 'label' | 'flame';
export type EngravingPlace = 'body' | 'handle';

type Vec3 = [number, number, number];

export interface Part {
  role: Role;
  geometry: BufferGeometry;
  position?: Vec3;
  rotation?: Vec3;
}

export interface Anchor {
  position: Vec3;
  rotation: Vec3;
  size: [number, number];
}

function extrude(points: [number, number][], depth: number): BufferGeometry {
  const profile = new Profile(points.map(([x, y]) => new Vector2(x, y)));
  const geometry = new ExtrudeGeometry(profile, { depth, bevelEnabled: true, bevelThickness: depth * 0.25, bevelSize: 0.008, bevelSegments: 2, curveSegments: 6 });
  geometry.translate(0, 0, -depth / 2);
  return geometry;
}

export function bladeProfile(): [number, number][] {
  const points: [number, number][] = [[0, 0.05]];
  for (let i = 0; i <= 14; i++) {
    const t = i / 14;
    points.push([t * 2.1, -0.4 + 0.42 * t ** 3]);
  }
  return points;
}

function knife(): Part[] {
  return [
    { role: 'steel', geometry: extrude(bladeProfile(), 0.018) },
    { role: 'steel', geometry: new BoxGeometry(0.1, 0.22, 0.08), position: [-0.05, -0.04, 0] },
    { role: 'wood', geometry: new BoxGeometry(0.95, 0.18, 0.1, 1, 1, 1), position: [-0.575, -0.04, 0] },
  ];
}

function pan(): Part[] {
  const body = [
    new Vector2(0, -0.11),
    new Vector2(0.78, -0.11),
    new Vector2(0.9, -0.06),
    new Vector2(1.0, 0.11),
    new Vector2(0.97, 0.11),
    new Vector2(0.87, -0.04),
    new Vector2(0.76, -0.08),
    new Vector2(0, -0.08),
  ];
  return [
    { role: 'steel', geometry: new LatheGeometry(body, 48) },
    { role: 'iron', geometry: new BoxGeometry(1.3, 0.05, 0.12), position: [1.6, 0.16, 0], rotation: [0, 0, 0.22] },
    { role: 'iron', geometry: new CylinderGeometry(0.03, 0.03, 0.06, 12), position: [0.98, 0.04, 0.035], rotation: [Math.PI / 2, 0, 0] },
    { role: 'iron', geometry: new CylinderGeometry(0.03, 0.03, 0.06, 12), position: [0.98, 0.04, -0.035], rotation: [Math.PI / 2, 0, 0] },
  ];
}

function axe(): Part[] {
  const head: [number, number][] = [
    [-0.18, 0.3],
    [0.15, 0.25],
    [0.85, 0.0],
    [0.95, 0.4],
    [0.85, 0.8],
    [0.15, 0.55],
    [-0.18, 0.5],
  ];
  return [
    { role: 'steel', geometry: extrude(head, 0.14) },
    { role: 'wood', geometry: new CylinderGeometry(0.06, 0.075, 2.1, 20), position: [0, -0.45, 0] },
  ];
}

function tool(): Part[] {
  return [
    { role: 'iron', geometry: new CylinderGeometry(0.035, 0.035, 2.6, 16) },
    { role: 'iron', geometry: new TorusGeometry(0.12, 0.025, 12, 32), position: [0, 1.42, 0] },
    { role: 'iron', geometry: new TorusGeometry(0.16, 0.03, 12, 24, Math.PI), position: [0.16, -1.3, 0], rotation: [0, 0, Math.PI] },
    { role: 'iron', geometry: new CylinderGeometry(0.05, 0.05, 0.3, 4), position: [0, 0.9, 0], rotation: [0, Math.PI / 4, 0] },
  ];
}

function hook(): Part[] {
  const parts: Part[] = [{ role: 'iron', geometry: new BoxGeometry(2.6, 0.18, 0.05), position: [0, 0.4, 0] }];
  for (let i = 0; i < 5; i++) {
    const x = -1.04 + i * 0.52;
    parts.push({ role: 'iron', geometry: new CylinderGeometry(0.025, 0.025, 0.55, 10), position: [x, 0.12, 0.06] });
    parts.push({ role: 'iron', geometry: new TorusGeometry(0.09, 0.025, 10, 20, Math.PI), position: [x + 0.09, -0.15, 0.06], rotation: [0, 0, Math.PI] });
  }
  for (const x of [-1.2, 1.2]) parts.push({ role: 'steel', geometry: new CylinderGeometry(0.035, 0.035, 0.02, 12), position: [x, 0.4, 0.03], rotation: [Math.PI / 2, 0, 0] });
  return parts;
}

function candle(): Part[] {
  return [
    { role: 'iron', geometry: new CylinderGeometry(0.7, 0.72, 0.1, 6), position: [0, -0.62, 0], rotation: [0, Math.PI / 6, 0] },
    { role: 'iron', geometry: new CylinderGeometry(0.06, 0.1, 0.25, 4), position: [0, -0.46, 0], rotation: [0, Math.PI / 4, 0] },
    { role: 'iron', geometry: new CylinderGeometry(0.17, 0.13, 0.22, 16, 1, true), position: [0, -0.25, 0] },
    { role: 'wax', geometry: new CylinderGeometry(0.11, 0.11, 1.2, 24), position: [0, 0.35, 0] },
    { role: 'flame', geometry: new ConeGeometry(0.05, 0.18, 16), position: [0, 1.06, 0] },
  ];
}

function bottle(): Part[] {
  const body = [
    new Vector2(0, -0.7),
    new Vector2(0.42, -0.7),
    new Vector2(0.45, -0.62),
    new Vector2(0.45, 0.25),
    new Vector2(0.32, 0.42),
    new Vector2(0.13, 0.5),
    new Vector2(0.13, 0.72),
    new Vector2(0, 0.72),
  ];
  return [
    { role: 'glass', geometry: new LatheGeometry(body, 40) },
    { role: 'label', geometry: new CylinderGeometry(0.455, 0.455, 0.5, 40, 1, true), position: [0, -0.2, 0] },
    { role: 'wood', geometry: new CylinderGeometry(0.15, 0.15, 0.22, 24), position: [0, 0.8, 0] },
  ];
}

const builders: Record<Silhouette, () => Part[]> = { knife, pan, axe, tool, hook, candle, bottle };

export function buildParts(shape: Silhouette): Part[] {
  return builders[shape]();
}

export const anchors: Record<Silhouette, Partial<Record<EngravingPlace, Anchor>>> = {
  knife: {
    body: { position: [0.62, -0.12, 0.0165], rotation: [0, 0, 0], size: [0.7, 0.175] },
    handle: { position: [-0.58, -0.04, 0.052], rotation: [0, 0, 0], size: [0.7, 0.175] },
  },
  pan: {
    body: { position: [0, -0.075, 0], rotation: [-Math.PI / 2, 0, 0], size: [0.9, 0.225] },
    handle: { position: [1.62, 0.165, 0.061], rotation: [0, 0, 0.22], size: [0.9, 0.12] },
  },
  axe: {
    body: { position: [0.5, 0.4, 0.108], rotation: [0, 0, 0], size: [0.5, 0.125] },
    handle: { position: [0, -0.7, 0.073], rotation: [0, 0, Math.PI / 2], size: [0.9, 0.12] },
  },
  tool: { body: { position: [0, 0.9, 0.052], rotation: [0, 0, Math.PI / 2], size: [0.4, 0.1] } },
  hook: { body: { position: [0, 0.4, 0.026], rotation: [0, 0, 0], size: [1.2, 0.15] } },
  candle: { body: { position: [0, -0.62, 0.63], rotation: [0, 0, 0], size: [0.6, 0.1] } },
  bottle: { body: { position: [0, -0.2, 0.46], rotation: [0, 0, 0], size: [0.6, 0.15] } },
};

// Writes chef-knife.gltf next to this file: three named meshes (blade, bolster, handle) in one embedded buffer.
// Run: node make-chef-knife.mjs
import { writeFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';

const out = fileURLToPath(new URL('./chef-knife.gltf', import.meta.url));

function bladeProfile() {
  const points = [[0, 0.05]];
  const steps = 14;
  for (let i = 0; i <= steps; i++) {
    const t = i / steps;
    points.push([t * 2.1, -0.4 + 0.42 * t ** 3]);
  }
  return points;
}

function prism(profile, halfDepth) {
  const positions = [];
  const normals = [];
  const indices = [];
  const add = (p, n) => {
    positions.push(...p);
    normals.push(...n);
    return positions.length / 3 - 1;
  };
  for (const z of [halfDepth, -halfDepth]) {
    const n = [0, 0, Math.sign(z)];
    const base = positions.length / 3;
    profile.forEach(([x, y]) => add([x, y, z], n));
    for (let i = 1; i < profile.length - 1; i++) {
      if (z > 0) indices.push(base, base + i, base + i + 1);
      else indices.push(base, base + i + 1, base + i);
    }
  }
  for (let i = 0; i < profile.length; i++) {
    const [x0, y0] = profile[i];
    const [x1, y1] = profile[(i + 1) % profile.length];
    const len = Math.hypot(x1 - x0, y1 - y0) || 1;
    const n = [(y1 - y0) / len, -(x1 - x0) / len, 0];
    const a = add([x0, y0, halfDepth], n);
    const b = add([x1, y1, halfDepth], n);
    const c = add([x1, y1, -halfDepth], n);
    const d = add([x0, y0, -halfDepth], n);
    indices.push(a, d, c, a, c, b);
  }
  return { positions, normals, indices };
}

function box([x0, y0, z0], [x1, y1, z1]) {
  const positions = [];
  const normals = [];
  const indices = [];
  const faces = [
    [[1, 0, 0], [[x1, y0, z0], [x1, y1, z0], [x1, y1, z1], [x1, y0, z1]]],
    [[-1, 0, 0], [[x0, y0, z1], [x0, y1, z1], [x0, y1, z0], [x0, y0, z0]]],
    [[0, 1, 0], [[x0, y1, z0], [x0, y1, z1], [x1, y1, z1], [x1, y1, z0]]],
    [[0, -1, 0], [[x0, y0, z1], [x0, y0, z0], [x1, y0, z0], [x1, y0, z1]]],
    [[0, 0, 1], [[x0, y0, z1], [x1, y0, z1], [x1, y1, z1], [x0, y1, z1]]],
    [[0, 0, -1], [[x1, y0, z0], [x0, y0, z0], [x0, y1, z0], [x1, y1, z0]]],
  ];
  for (const [n, quad] of faces) {
    const base = positions.length / 3;
    for (const p of quad) {
      positions.push(...p);
      normals.push(...n);
    }
    indices.push(base, base + 1, base + 2, base, base + 2, base + 3);
  }
  return { positions, normals, indices };
}

const parts = [
  { name: 'blade', material: 0, geometry: prism(bladeProfile(), 0.012) },
  { name: 'bolster', material: 0, geometry: box([-0.1, -0.15, -0.04], [0, 0.07, 0.04]) },
  { name: 'handle', material: 1, geometry: box([-1.05, -0.13, -0.05], [-0.1, 0.05, 0.05]) },
];

const chunks = [];
const bufferViews = [];
const accessors = [];
let offset = 0;

function push(array, target) {
  const bytes = Buffer.from(array.buffer);
  const padded = Buffer.concat([bytes, Buffer.alloc((4 - (bytes.length % 4)) % 4)]);
  bufferViews.push({ buffer: 0, byteOffset: offset, byteLength: bytes.length, target });
  chunks.push(padded);
  offset += padded.length;
  return bufferViews.length - 1;
}

const meshes = parts.map((part) => {
  const { positions, normals, indices } = part.geometry;
  const min = [Infinity, Infinity, Infinity];
  const max = [-Infinity, -Infinity, -Infinity];
  for (let i = 0; i < positions.length; i += 3) {
    for (let k = 0; k < 3; k++) {
      min[k] = Math.min(min[k], positions[i + k]);
      max[k] = Math.max(max[k], positions[i + k]);
    }
  }
  const pos = accessors.push({ bufferView: push(new Float32Array(positions), 34962), componentType: 5126, count: positions.length / 3, type: 'VEC3', min, max }) - 1;
  const nor = accessors.push({ bufferView: push(new Float32Array(normals), 34962), componentType: 5126, count: normals.length / 3, type: 'VEC3' }) - 1;
  const idx = accessors.push({ bufferView: push(new Uint16Array(indices), 34963), componentType: 5123, count: indices.length, type: 'SCALAR' }) - 1;
  return { name: part.name, primitives: [{ attributes: { POSITION: pos, NORMAL: nor }, indices: idx, material: part.material }] };
});

const buffer = Buffer.concat(chunks);
const gltf = {
  asset: { version: '2.0', generator: 'KOVAN make-chef-knife.mjs' },
  scene: 0,
  scenes: [{ name: 'chef-knife', nodes: [0, 1, 2] }],
  nodes: parts.map((part, mesh) => ({ name: part.name, mesh })),
  meshes,
  materials: [
    { name: 'steel', pbrMetallicRoughness: { baseColorFactor: [0.7, 0.7, 0.7, 1], metallicFactor: 1, roughnessFactor: 0.35 } },
    { name: 'wood', pbrMetallicRoughness: { baseColorFactor: [0.4, 0.4, 0.4, 1], metallicFactor: 0, roughnessFactor: 0.8 } },
  ],
  buffers: [{ byteLength: buffer.length, uri: `data:application/octet-stream;base64,${buffer.toString('base64')}` }],
  bufferViews,
  accessors,
};

writeFileSync(out, JSON.stringify(gltf));
console.log(`wrote ${out} (${buffer.length} bytes of geometry)`);

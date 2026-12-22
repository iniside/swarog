import { Component, Suspense, createContext, useCallback, useContext, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import type { ReactNode } from 'react';
import { Canvas, useFrame, useLoader, useThree } from '@react-three/fiber';
import { Box3, DoubleSide, Matrix4, Mesh, MeshBasicMaterial, MeshStandardMaterial, PMREMGenerator, Texture, Vector3 } from 'three';
import type { Group, Object3D } from 'three';
import { GLTFLoader } from 'three/examples/jsm/loaders/GLTFLoader.js';
import { RoomEnvironment } from 'three/examples/jsm/environments/RoomEnvironment.js';
import { useEngravingTexture } from './engraving';
import type { EngravingFont } from './engraving';
import type { FinishId, Palette, WoodId } from './palette';
import { anchors, buildParts } from './procedural';
import type { EngravingPlace, Role, Silhouette } from './procedural';

export interface SceneProps {
  /** Absent for a model of its own materials. */
  shape?: Silhouette;
  modelUrl?: string;
  /** `modelUrl` keeps its materials, and nothing stands in for it. */
  own?: boolean;
  onReady?: () => void;
  wood: WoodId;
  finish: FinishId;
  engraving: string;
  engravingFont: EngravingFont;
  engravingPlace: EngravingPlace;
  yaw: number;
  pitch: number;
  zoom: number;
  still: boolean;
  spin: boolean;
  resetKey: number;
  palette: Palette;
  host: HTMLElement | null;
  onFail: () => void;
}

const FIT_SIZE = 2.6;

type Materials = Record<Role, MeshStandardMaterial>;

export function localBox(root: Object3D): Box3 {
  root.updateWorldMatrix(true, true);
  const toLocal = new Matrix4().copy(root.matrixWorld).invert();
  const box = new Box3();
  const part = new Box3();
  const transform = new Matrix4();
  root.traverse((node) => {
    if (!(node instanceof Mesh)) return;
    const geometry = node.geometry;
    if (!geometry.boundingBox) geometry.computeBoundingBox();
    if (!geometry.boundingBox) return;
    transform.multiplyMatrices(toLocal, node.matrixWorld);
    part.copy(geometry.boundingBox).applyMatrix4(transform);
    box.union(part);
  });
  return box;
}

type FitFn = (root: Object3D) => void;

const FitContext = createContext<FitFn>(() => {});

function FitFrame({ children, overlay }: { children: ReactNode; overlay: ReactNode }) {
  const outer = useRef<Group>(null);
  const inner = useRef<Group>(null);
  const invalidate = useThree((s) => s.invalidate);
  const fit = useCallback<FitFn>(
    (root) => {
      const wrap = outer.current;
      const offset = inner.current;
      if (!wrap || !offset) return;
      const box = localBox(root);
      if (box.isEmpty()) return;
      root.updateMatrix();
      box.applyMatrix4(root.matrix);
      const size = box.getSize(new Vector3());
      const center = box.getCenter(new Vector3());
      offset.position.copy(center.multiplyScalar(-1));
      wrap.scale.setScalar(FIT_SIZE / Math.max(size.x, size.y, size.z, 0.001));
      invalidate();
    },
    [invalidate],
  );
  return (
    <FitContext.Provider value={fit}>
      <group ref={outer}>
        <group ref={inner}>
          {children}
          {overlay}
        </group>
      </group>
    </FitContext.Provider>
  );
}

function useMaterials(): Materials {
  return useMemo(
    () => ({
      steel: new MeshStandardMaterial({ metalness: 1, roughness: 0.32 }),
      wood: new MeshStandardMaterial({ metalness: 0, roughness: 0.78 }),
      iron: new MeshStandardMaterial({ metalness: 0.75, roughness: 0.62 }),
      wax: new MeshStandardMaterial({ metalness: 0, roughness: 0.9 }),
      glass: new MeshStandardMaterial({ metalness: 0.1, roughness: 0.08, transparent: true, opacity: 0.82 }),
      label: new MeshStandardMaterial({ metalness: 0, roughness: 0.95, side: DoubleSide }),
      flame: new MeshStandardMaterial({ metalness: 0, roughness: 1, emissiveIntensity: 2.2 }),
    }),
    [],
  );
}

function MaterialDriver({ materials, palette, wood, finish, still }: { materials: Materials; palette: Palette; wood: WoodId; finish: FinishId; still: boolean }) {
  const invalidate = useThree((s) => s.invalidate);
  const targets = useMemo(
    () => ({
      steel: palette.steel[finish],
      wood: palette.wood[wood],
      iron: palette.iron,
      wax: palette.wax,
      glass: palette.glass,
      label: palette.wax,
      flame: palette.accent,
    }),
    [palette, wood, finish],
  );
  const roughness = finish === 'forge' ? 0.72 : 0.3;
  useEffect(() => {
    materials.flame.emissive.copy(palette.accent);
    invalidate();
  }, [materials, palette, wood, finish, invalidate]);
  useFrame((_, delta) => {
    const k = still ? 1 : 1 - Math.exp(-delta * 7);
    let moving = false;
    for (const role of Object.keys(targets) as Role[]) {
      const material = materials[role];
      const target = targets[role];
      material.color.lerp(target, k);
      if (Math.abs(material.color.r - target.r) + Math.abs(material.color.g - target.g) + Math.abs(material.color.b - target.b) > 0.002) moving = true;
    }
    materials.steel.roughness += (roughness - materials.steel.roughness) * k;
    if (Math.abs(materials.steel.roughness - roughness) > 0.002) moving = true;
    if (moving) invalidate();
  });
  return null;
}

function Procedural({ shape, materials }: { shape: Silhouette; materials: Materials }) {
  const parts = useMemo(() => buildParts(shape), [shape]);
  const root = useRef<Group>(null);
  const fit = useContext(FitContext);
  useEffect(() => () => parts.forEach((part) => part.geometry.dispose()), [parts]);
  useLayoutEffect(() => {
    if (root.current) fit(root.current);
  }, [parts, fit]);
  return (
    <group ref={root}>
      {parts.map((part, index) => (
        <mesh key={index} geometry={part.geometry} material={materials[part.role]} position={part.position} rotation={part.rotation} />
      ))}
    </group>
  );
}

function Gltf({ url, materials }: { url: string; materials: Materials }) {
  const gltf = useLoader(GLTFLoader, url);
  const fit = useContext(FitContext);
  const scene = useMemo(() => {
    const copy = gltf.scene.clone(true);
    copy.traverse((node: Object3D) => {
      if (node instanceof Mesh) node.material = /handle|wood/i.test(node.name) ? materials.wood : materials.steel;
    });
    return copy;
  }, [gltf, materials]);
  useLayoutEffect(() => {
    fit(scene);
  }, [scene, fit]);
  return <primitive object={scene} />;
}

function dispose(root: Object3D) {
  root.traverse((node) => {
    if (!(node instanceof Mesh)) return;
    node.geometry.dispose();
    for (const material of [node.material].flat()) {
      for (const value of Object.values(material)) {
        if (!(value instanceof Texture)) continue;
        value.dispose();
        if (typeof ImageBitmap !== 'undefined' && value.image instanceof ImageBitmap) value.image.close();
      }
      material.dispose();
    }
  });
}

/** Loaded past the loader's cache, so leaving the view frees it. */
function OwnModel({ url, onReady, onFail }: { url: string; onReady: () => void; onFail: () => void }) {
  const [model, setModel] = useState<Object3D | null>(null);
  const fit = useContext(FitContext);
  const report = useRef({ onReady, onFail });
  report.current = { onReady, onFail };
  useEffect(() => {
    let live = true;
    let loaded: Object3D | undefined;
    new GLTFLoader().load(
      url,
      (gltf) => {
        if (!live) return dispose(gltf.scene);
        loaded = gltf.scene;
        setModel(gltf.scene);
        report.current.onReady();
      },
      undefined,
      () => {
        if (live) report.current.onFail();
      },
    );
    return () => {
      live = false;
      if (loaded) dispose(loaded);
    };
  }, [url]);
  useLayoutEffect(() => {
    if (model) fit(model);
  }, [model, fit]);
  return model ? <primitive object={model} /> : null;
}

class Guard extends Component<{ fallback: ReactNode; onFail?: () => void; children: ReactNode }, { failed: boolean }> {
  state = { failed: false };
  static getDerivedStateFromError() {
    return { failed: true };
  }
  componentDidCatch() {
    this.props.onFail?.();
  }
  render() {
    return this.state.failed ? this.props.fallback : this.props.children;
  }
}

function Engraving({ shape, place, text, font, palette, host }: { shape: Silhouette; place: EngravingPlace; text: string; font: EngravingFont; palette: Palette; host: HTMLElement | null }) {
  const anchor = anchors[shape][place] ?? anchors[shape].body;
  const ink = useMemo(() => (place === 'handle' ? palette.ground : palette.ground.clone().lerp(palette.muted, 0.15)), [place, palette]);
  const texture = useEngravingTexture(text, font, ink, host);
  const material = useMemo(() => new MeshBasicMaterial({ transparent: true, depthWrite: false, polygonOffset: true, polygonOffsetFactor: -2, side: DoubleSide }), []);
  const invalidate = useThree((s) => s.invalidate);
  useEffect(() => () => material.dispose(), [material]);
  useEffect(() => {
    material.map = texture;
    material.needsUpdate = true;
    invalidate();
  }, [material, texture, invalidate]);
  if (!texture || !anchor) return null;
  return (
    <mesh position={anchor.position} rotation={anchor.rotation} material={material}>
      <planeGeometry args={anchor.size} />
    </mesh>
  );
}

function Rig({ yaw, pitch, zoom, still, spin, resetKey, children }: { yaw: number; pitch: number; zoom: number; still: boolean; spin: boolean; resetKey: number; children: ReactNode }) {
  const group = useRef<Group>(null);
  const camera = useThree((s) => s.camera);
  const invalidate = useThree((s) => s.invalidate);
  const current = useRef({ yaw, pitch, zoom, drift: 0 });
  useEffect(() => invalidate(), [yaw, pitch, zoom, spin, invalidate]);
  useEffect(() => {
    const c = current.current;
    c.yaw -= c.drift;
    c.drift = 0;
    invalidate();
  }, [resetKey, invalidate]);
  useFrame((_, delta) => {
    const c = current.current;
    const k = still ? 1 : 1 - Math.exp(-delta * 9);
    if (spin && !still) c.drift += delta * 0.18;
    c.yaw += (yaw + c.drift - c.yaw) * k;
    c.pitch += (pitch - c.pitch) * k;
    c.zoom += (zoom - c.zoom) * k;
    if (group.current) group.current.rotation.set(c.pitch, c.yaw, 0);
    camera.position.set(0, 0.35, c.zoom);
    camera.lookAt(0, 0, 0);
    const settled = Math.abs(yaw + c.drift - c.yaw) + Math.abs(pitch - c.pitch) + Math.abs(zoom - c.zoom) < 0.0005;
    if (!settled || (spin && !still)) invalidate();
  });
  return <group ref={group}>{children}</group>;
}

function Lights({ palette }: { palette: Palette }) {
  const gl = useThree((s) => s.gl);
  const scene = useThree((s) => s.scene);
  useEffect(() => {
    const generator = new PMREMGenerator(gl);
    const room = new RoomEnvironment();
    const target = generator.fromScene(room, 0.04);
    scene.environment = target.texture;
    scene.environmentIntensity = 0.32;
    return () => {
      scene.environment = null;
      target.dispose();
      generator.dispose();
      room.clear();
    };
  }, [gl, scene]);
  return (
    <>
      <hemisphereLight args={[palette.text, palette.ground, 0.4]} />
      <directionalLight position={[-3.2, -0.8, 2.4]} color={palette.key} intensity={3.1} />
      <directionalLight position={[2.5, 3, 2]} color={palette.text} intensity={0.7} />
      <directionalLight position={[0.5, 1.5, -3]} color={palette.accent} intensity={1.4} />
      <mesh position={[0, -1.55, 0]} rotation={[-Math.PI / 2, 0, 0]}>
        <circleGeometry args={[1.5, 48]} />
        <meshBasicMaterial color={palette.accent} transparent opacity={0.09} depthWrite={false} />
      </mesh>
    </>
  );
}

export default function Scene(props: SceneProps) {
  const { shape, modelUrl, own, palette, still, onFail, onReady = () => {} } = props;
  const materials = useMaterials();
  useEffect(() => () => Object.values(materials).forEach((m) => m.dispose()), [materials]);
  const procedural = shape ? <Procedural shape={shape} materials={materials} /> : null;
  const overlay = shape ? (
    <Engraving shape={shape} place={props.engravingPlace} text={props.engraving} font={props.engravingFont} palette={palette} host={props.host} />
  ) : null;
  return (
    <Canvas
      frameloop="demand"
      dpr={[1, 2]}
      camera={{ position: [0, 0.35, props.zoom], fov: 32, near: 0.1, far: 50 }}
      gl={{ antialias: true, alpha: true, powerPreference: 'low-power' }}
      aria-hidden="true"
      onCreated={own ? ({ gl }) => gl.domElement.addEventListener('webglcontextlost', onFail) : undefined}
    >
      <Lights palette={palette} />
      <MaterialDriver materials={materials} palette={palette} wood={props.wood} finish={props.finish} still={still} />
      <Rig yaw={props.yaw} pitch={props.pitch} zoom={props.zoom} still={still} spin={props.spin} resetKey={props.resetKey}>
        <FitFrame overlay={overlay}>
          {own && modelUrl ? (
            <OwnModel key={modelUrl} url={modelUrl} onReady={onReady} onFail={onFail} />
          ) : modelUrl ? (
            <Guard key={modelUrl} fallback={procedural} onFail={onFail}>
              <Suspense fallback={procedural}>
                <Gltf url={modelUrl} materials={materials} />
              </Suspense>
            </Guard>
          ) : (
            procedural
          )}
        </FitFrame>
      </Rig>
    </Canvas>
  );
}

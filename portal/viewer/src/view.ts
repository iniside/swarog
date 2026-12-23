import {
  type Box3,
  type InstancedMesh,
  NeutralToneMapping,
  PerspectiveCamera,
  PMREMGenerator,
  Scene,
  type SkinnedMesh,
  Sphere,
  Vector3,
  WebGLRenderer,
  type WebGLRenderTarget,
} from 'three';
import { OrbitControls } from 'three/examples/jsm/controls/OrbitControls.js';
import { RoomEnvironment } from 'three/examples/jsm/environments/RoomEnvironment.js';
import type { CheckedGlb } from './check.ts';
import { MAX_CANVAS_PIXELS, MAX_PIXEL_RATIO } from './limits.ts';
import { drawnIn, materialsOf, type Model, parseModel, releaseAfterUpload } from './model.ts';
import { GlbRefusal } from './refusal.ts';
import { fillTextures, type MissingTexture, texturesOf } from './textures.ts';

/** From the front, the right and a little above. */
const DIRECTION = new Vector3(0.6, 0.45, 1).normalize();
const FIELD_OF_VIEW = 35;
/** Room between the model and the edge of the picture. */
const MARGIN = 1.08;
const KEY_TURN = Math.PI / 24;
const KEY_ZOOM = 0.88;

const TURNS: Record<string, [left: number, up: number]> = {
  ArrowLeft: [KEY_TURN, 0],
  ArrowRight: [-KEY_TURN, 0],
  ArrowUp: [0, KEY_TURN],
  ArrowDown: [0, -KEY_TURN],
};

export function hasWebGl(): boolean {
  const gl = document.createElement('canvas').getContext('webgl2');
  gl?.getExtension('WEBGL_lose_context')?.loseContext();
  return gl !== null;
}

/** One model on one canvas. It draws when something changed and never by a clock. */
export class View {
  readonly canvas = document.createElement('canvas');
  missing: MissingTexture[] = [];
  readonly #onFail: (error: unknown) => void;
  readonly #ended = new AbortController();
  readonly #scene = new Scene();
  readonly #camera = new PerspectiveCamera(FIELD_OF_VIEW);
  readonly #sphere: Sphere;
  readonly #model: Model;
  readonly #renderer: WebGLRenderer;
  #room: WebGLRenderTarget | undefined;
  #controls: OrbitControls | undefined;
  /** The reader has turned or moved the model, so a new size of the page keeps their view. */
  #moved = false;
  #frame = 0;
  #pixels: MediaQueryList | undefined;

  /** Puts a checked file on the graphics card. `onFail` hears of what goes wrong after that. */
  static async open(glb: CheckedGlb, signal: AbortSignal, onFail: (error: unknown) => void): Promise<View> {
    const model = await parseModel(glb.model);
    signal.throwIfAborted();
    const view = new View(model, onFail);
    try {
      view.#light();
      view.missing = await fillTextures(model, glb.report.images, glb.bin, view.#renderer, signal);
      signal.throwIfAborted();
      return view;
    } catch (error) {
      view.dispose();
      throw error;
    }
  }

  private constructor(model: Model, onFail: (error: unknown) => void) {
    this.#model = model;
    this.#onFail = onFail;
    this.#sphere = model.bounds.getBoundingSphere(new Sphere());
    // One point alone has no size to fill the picture with.
    this.#sphere.radius ||= 1;
    try {
      this.#renderer = new WebGLRenderer({ canvas: this.canvas, antialias: true, alpha: true });
    } catch {
      throw noWebGl();
    }
    this.#renderer.toneMapping = NeutralToneMapping;
    this.#renderer.debug.onShaderError = () => {
      throw cannotDraw();
    };
    this.canvas.addEventListener(
      'webglcontextlost',
      () => this.#fail(new GlbRefusal('context-lost', 'The graphics context was lost.')),
      { signal: this.#ended.signal },
    );
    releaseAfterUpload(model.root);
    this.#scene.add(model.root);
  }

  /** The same neutral room around every model, for its materials to reflect. */
  #light(): void {
    const generator = new PMREMGenerator(this.#renderer);
    const room = new RoomEnvironment();
    this.#room = generator.fromScene(room, 0.04);
    room.dispose();
    generator.dispose();
    this.#scene.environment = this.#room.texture;
  }

  /** Draws the first picture into `region`, which is in the page, and answers the reader's mouse, touch and keys there. */
  start(region: HTMLElement): void {
    const { signal } = this.#ended;
    const controls = new OrbitControls(this.#camera, region);
    this.#controls = controls;
    controls.minDistance = this.#sphere.radius / 50;
    controls.addEventListener('change', this.#changed);
    controls.addEventListener('start', () => {
      this.#moved = true;
      region.style.cursor = 'grabbing';
    });
    controls.addEventListener('end', () => {
      region.style.cursor = 'grab';
    });
    region.addEventListener('keydown', (event) => this.#key(event), { signal });
    this.#watchPixels();
    const observer = new ResizeObserver(() => {
      if (this.#moved) this.#changed();
      else this.reset();
    });
    observer.observe(region);
    signal.addEventListener('abort', () => observer.disconnect());
    this.reset();
    this.#draw();
    const gl = this.#renderer.getContext();
    for (let error = gl.getError(); error !== gl.NO_ERROR && error !== gl.CONTEXT_LOST_WEBGL; error = gl.getError()) {
      if (error === gl.OUT_OF_MEMORY) {
        return this.#fail(new GlbRefusal('no-memory', 'The graphics card has not enough memory for this model.'));
      }
    }
  }

  /** The size of a pixel changes with the zoom of the page and the screen the window is on. */
  #watchPixels(): void {
    this.#pixels = window.matchMedia(`(resolution: ${window.devicePixelRatio}dppx)`);
    const changed = (): void => {
      this.#watchPixels();
      this.#changed();
    };
    this.#pixels.addEventListener('change', changed, { once: true, signal: this.#ended.signal });
  }

  /** The view the model was first shown in. */
  reset(): void {
    const controls = this.#controls as OrbitControls;
    const { center, radius } = this.#sphere;
    this.#moved = false;
    this.#camera.aspect = this.#size().aspect;
    const distance = fit(this.#model.bounds, center, this.#camera) || radius * 4;
    controls.target.copy(center);
    controls.maxDistance = Math.max(distance, radius) * 10;
    this.#camera.position.copy(center).addScaledVector(DIRECTION, distance);
    controls.update();
    this.#changed();
  }

  dispose(): void {
    if (this.#ended.signal.aborted) return;
    this.#ended.abort();
    cancelAnimationFrame(this.#frame);
    this.#controls?.dispose();
    for (const material of materialsOf(this.#model.root)) {
      for (const [, texture] of texturesOf(material)) texture.dispose();
      material.dispose();
    }
    for (const object of drawnIn(this.#model.root)) {
      object.geometry.dispose();
      (object as unknown as SkinnedMesh).skeleton?.dispose();
      if ((object as unknown as InstancedMesh).isInstancedMesh) (object as unknown as InstancedMesh).dispose();
    }
    this.#room?.dispose();
    this.#renderer.dispose();
    this.#renderer.forceContextLoss();
    this.canvas.remove();
  }

  readonly #changed = (): void => {
    if (this.#ended.signal.aborted) return;
    this.#frame ||= requestAnimationFrame(() => this.#draw());
  };

  #draw(): void {
    cancelAnimationFrame(this.#frame);
    this.#frame = 0;
    if (this.#ended.signal.aborted) return;
    try {
      const { width, height, ratio, aspect } = this.#size();
      if (width === 0 || height === 0) return;
      // Setting a size empties the canvas, so only a new one is set, and right before drawing.
      if (this.canvas.width !== Math.floor(width * ratio) || this.canvas.height !== Math.floor(height * ratio)) {
        this.#renderer.setPixelRatio(ratio);
        this.#renderer.setSize(width, height, false);
      }
      const { center, radius } = this.#sphere;
      const distance = this.#camera.position.distanceTo(center);
      this.#camera.aspect = aspect;
      this.#camera.near = Math.max(distance - radius * 1.01, radius / 1000);
      this.#camera.far = distance + radius * 1.01;
      this.#camera.updateProjectionMatrix();
      this.#renderer.render(this.#scene, this.#camera);
    } catch (error) {
      this.#fail(error instanceof GlbRefusal ? error : cannotDraw());
    }
  }

  #size(): { width: number; height: number; ratio: number; aspect: number } {
    const { clientWidth: width = 0, clientHeight: height = 0 } = this.canvas;
    const most = Math.sqrt(MAX_CANVAS_PIXELS / Math.max(1, width * height));
    const ratio = Math.min(window.devicePixelRatio, MAX_PIXEL_RATIO, most);
    return { width, height, ratio, aspect: width > 0 && height > 0 ? width / height : 1 };
  }

  #key(event: KeyboardEvent): void {
    if (event.ctrlKey || event.metaKey || event.altKey) return;
    const controls = this.#controls as OrbitControls;
    const turn = TURNS[event.key];
    if (turn) {
      controls.rotateLeft(turn[0]);
      controls.rotateUp(turn[1]);
    } else if (event.key === '+' || event.key === '=') controls.dollyIn(KEY_ZOOM);
    else if (event.key === '-' || event.key === '_') controls.dollyOut(KEY_ZOOM);
    else return;
    this.#moved = true;
    event.preventDefault();
  }

  #fail(error: unknown): void {
    if (this.#ended.signal.aborted) return;
    this.dispose();
    this.#onFail(error);
  }
}

export const noWebGl = (): GlbRefusal =>
  new GlbRefusal('no-webgl', 'This browser cannot draw 3D (no WebGL).');

const cannotDraw = (): GlbRefusal => new GlbRefusal('cannot-draw', 'The graphics card could not draw this model.');

/** How far from `center` along `DIRECTION` the camera sees all corners of `box`. */
function fit(box: Box3, center: Vector3, camera: PerspectiveCamera): number {
  const upwards = Math.tan((camera.fov * Math.PI) / 360) / MARGIN;
  const sideways = upwards * camera.aspect;
  const right = new Vector3(0, 1, 0).cross(DIRECTION).normalize();
  const up = DIRECTION.clone().cross(right);
  const corner = new Vector3();
  let distance = 0;
  for (const x of [box.min.x, box.max.x]) {
    for (const y of [box.min.y, box.max.y]) {
      for (const z of [box.min.z, box.max.z]) {
        corner.set(x, y, z).sub(center);
        const across = Math.max(Math.abs(corner.dot(right)) / sideways, Math.abs(corner.dot(up)) / upwards);
        distance = Math.max(distance, corner.dot(DIRECTION) + across);
      }
    }
  }
  return distance;
}

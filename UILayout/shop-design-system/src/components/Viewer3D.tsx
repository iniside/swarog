import { Component, Suspense, lazy, useCallback, useEffect, useId, useRef, useState } from 'react';
import type { KeyboardEvent, PointerEvent, ReactNode } from 'react';
import { useReducedMotion } from 'motion/react';
import { cx } from '../lib/cx';
import { Icon } from '../icons';
import type { IconName } from '../icons';
import { Badge, Skeleton } from './Feedback';
import { ImageSlot } from './Product';
import { usePalette } from '../three/palette';
import type { Silhouette } from '../three/procedural';

const Scene = lazy(() => import('../three/Scene'));

export interface Viewer3DLabels {
  badge: string;
  hint: string;
  reset: string;
  unavailable: string;
  zoomIn: string;
  zoomOut: string;
}

/**
 * Either the procedural model of `shape`, painted in `wood` and `finish`, or with `stand` a real
 * model that keeps its own materials: `stand` is what is drawn while it loads and when it cannot.
 */
export type Viewer3DProps = Viewer3DLook &
  ({ shape: Silhouette; model?: string; stand?: never } | { model: string; stand: (state: 'loading' | 'failed') => ReactNode; shape?: never });

interface Viewer3DLook {
  alt: string;
  wood?: 'oak' | 'walnut' | 'ash';
  finish?: 'satin' | 'forge';
  engraving?: string;
  engravingFont?: 'block' | 'serif' | 'mono';
  engravingPlace?: 'body' | 'handle';
  ratio?: 'square' | 'portrait' | 'wide';
  spin?: boolean;
  labels: Viewer3DLabels;
  className?: string;
}

const ratios = { square: 'aspect-square', portrait: 'aspect-3/4', wide: 'aspect-video' } as const;

const POSE = { yaw: -0.55, pitch: 0.2, zoom: 5.6 };
const ZOOM_MIN = 3.4;
const ZOOM_MAX = 8;
const PITCH_MIN = -0.7;
const PITCH_MAX = 1.1;
const ZOOM_STEP = 0.6;

const clamp = (value: number, min: number, max: number) => Math.min(max, Math.max(min, value));

function hasWebGL(): boolean {
  if (typeof document === 'undefined') return false;
  try {
    const canvas = document.createElement('canvas');
    const gl = canvas.getContext('webgl2') ?? canvas.getContext('webgl');
    // A browser holds few contexts at once.
    gl?.getExtension('WEBGL_lose_context')?.loseContext();
    return Boolean(gl);
  } catch {
    return false;
  }
}

class SceneBoundary extends Component<{ fallback: ReactNode; children: ReactNode }, { failed: boolean }> {
  state = { failed: false };
  static getDerivedStateFromError() {
    return { failed: true };
  }
  render() {
    return this.state.failed ? this.props.fallback : this.props.children;
  }
}

function ControlButton({ icon, label, onClick, disabled }: { icon: IconName; label: string; onClick: () => void; disabled?: boolean }) {
  return (
    <button
      type="button"
      aria-label={label}
      title={label}
      onClick={onClick}
      disabled={disabled}
      className="focus-ring inline-flex min-h-11 min-w-11 items-center justify-center rounded-pill border-hairline border-line bg-surface text-text shadow-1 transition motion-strike duration-quick hover:border-accent hover:text-accent disabled:opacity-40 disabled:hover:border-line disabled:hover:text-text"
    >
      <Icon name={icon} size="sm" />
    </button>
  );
}

export function Viewer3D({
  shape,
  alt,
  model,
  stand,
  wood = 'walnut',
  finish = 'satin',
  engraving = '',
  engravingFont = 'block',
  engravingPlace = 'body',
  ratio = 'square',
  spin = false,
  labels,
  className,
}: Viewer3DProps): ReactNode {
  const reduced = useReducedMotion() ?? false;
  const [webgl] = useState(hasWebGL);
  const [modelFailed, setModelFailed] = useState(false);
  const [modelReady, setModelReady] = useState(false);
  const [pose, setPose] = useState(POSE);
  const [resetKey, setResetKey] = useState(0);
  const [dragging, setDragging] = useState(false);
  const frame = useRef<HTMLDivElement>(null);
  const [host, setHost] = useState<HTMLDivElement | null>(null);
  const palette = usePalette(frame);
  const hintId = useId();
  const zoomRef = useRef(pose.zoom);
  zoomRef.current = pose.zoom;
  const pointers = useRef(new Map<number, { x: number; y: number }>());
  const pinch = useRef<{ distance: number; zoom: number } | null>(null);

  useEffect(() => {
    setModelFailed(false);
    setModelReady(false);
  }, [model]);

  const setFrame = useCallback((node: HTMLDivElement | null) => {
    frame.current = node;
    setHost(node);
  }, []);

  const zoomBy = useCallback((delta: number) => {
    setPose((p) => ({ ...p, zoom: clamp(p.zoom + delta, ZOOM_MIN, ZOOM_MAX) }));
  }, []);

  const reset = useCallback(() => {
    setPose(POSE);
    setResetKey((k) => k + 1);
  }, []);

  useEffect(() => {
    const node = host;
    if (!node) return;
    const onWheel = (event: WheelEvent) => {
      if (event.deltaY === 0) return;
      const current = zoomRef.current;
      const zoomingIn = event.deltaY < 0;
      if ((zoomingIn && current <= ZOOM_MIN) || (!zoomingIn && current >= ZOOM_MAX)) return;
      event.preventDefault();
      const step = clamp(event.deltaY * 0.006, -ZOOM_STEP, ZOOM_STEP);
      const next = clamp(current + step, ZOOM_MIN, ZOOM_MAX);
      zoomRef.current = next;
      setPose((p) => ({ ...p, zoom: next }));
    };
    node.addEventListener('wheel', onWheel, { passive: false });
    return () => node.removeEventListener('wheel', onWheel);
  }, [host]);

  const pinchDistance = () => {
    const [a, b] = [...pointers.current.values()];
    return a && b ? Math.hypot(a.x - b.x, a.y - b.y) : 0;
  };

  const onPointerDown = (event: PointerEvent<HTMLDivElement>) => {
    if (event.pointerType === 'mouse' && event.button !== 0) return;
    event.currentTarget.setPointerCapture(event.pointerId);
    pointers.current.set(event.pointerId, { x: event.clientX, y: event.clientY });
    if (pointers.current.size === 2) pinch.current = { distance: pinchDistance(), zoom: zoomRef.current };
    setDragging(true);
  };

  const onPointerMove = (event: PointerEvent<HTMLDivElement>) => {
    const last = pointers.current.get(event.pointerId);
    if (!last) return;
    const point = { x: event.clientX, y: event.clientY };
    pointers.current.set(event.pointerId, point);
    if (pointers.current.size >= 2 && pinch.current) {
      const distance = pinchDistance();
      if (distance > 0 && pinch.current.distance > 0) {
        const next = clamp(pinch.current.zoom * (pinch.current.distance / distance), ZOOM_MIN, ZOOM_MAX);
        setPose((p) => ({ ...p, zoom: next }));
      }
      return;
    }
    const dx = point.x - last.x;
    const dy = point.y - last.y;
    setPose((p) => ({ ...p, yaw: p.yaw + dx * 0.01, pitch: clamp(p.pitch + dy * 0.008, PITCH_MIN, PITCH_MAX) }));
  };

  const onPointerEnd = (event: PointerEvent<HTMLDivElement>) => {
    pointers.current.delete(event.pointerId);
    if (pointers.current.size < 2) pinch.current = null;
    if (pointers.current.size === 0) setDragging(false);
  };

  const onKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    const turn = event.shiftKey ? 0.5 : 0.2;
    switch (event.key) {
      case 'ArrowLeft':
        setPose((p) => ({ ...p, yaw: p.yaw - turn }));
        break;
      case 'ArrowRight':
        setPose((p) => ({ ...p, yaw: p.yaw + turn }));
        break;
      case 'ArrowUp':
        setPose((p) => ({ ...p, pitch: clamp(p.pitch - turn, PITCH_MIN, PITCH_MAX) }));
        break;
      case 'ArrowDown':
        setPose((p) => ({ ...p, pitch: clamp(p.pitch + turn, PITCH_MIN, PITCH_MAX) }));
        break;
      case '+':
      case '=':
        zoomBy(-ZOOM_STEP);
        break;
      case '-':
      case '_':
        zoomBy(ZOOM_STEP);
        break;
      case 'Home':
      case '0':
        reset();
        break;
      default:
        return;
    }
    event.preventDefault();
  };

  const fallback = stand ? stand('failed') : <ImageSlot shape={shape} ratio={ratio} alt={alt} caption={labels.unavailable} className={className} />;
  if (!webgl || (stand && modelFailed)) return fallback;

  const skeleton = <Skeleton className="absolute inset-0 rounded-none" />;

  return (
    <SceneBoundary fallback={fallback}>
      <div className={cx('relative w-full', ratios[ratio], className)}>
        <div
          ref={setFrame}
          role="application"
          aria-roledescription={labels.badge}
          aria-label={alt}
          aria-describedby={hintId}
          tabIndex={0}
          onKeyDown={onKeyDown}
          onPointerDown={onPointerDown}
          onPointerMove={onPointerMove}
          onPointerUp={onPointerEnd}
          onPointerCancel={onPointerEnd}
          className={cx(
            'focus-ring absolute inset-0 touch-pan-y select-none overflow-hidden rounded-skin border-skin border-line bg-raised',
            dragging ? 'cursor-grabbing' : 'cursor-grab',
          )}
        >
          <span aria-hidden="true" className="pointer-events-none absolute inset-x-1/4 bottom-0 h-1/2 rounded-pill bg-accent opacity-10 blur-3xl" />
          {palette ? (
            <Suspense fallback={skeleton}>
              <Scene
                shape={shape}
                own={stand !== undefined}
                modelUrl={model && !modelFailed ? model : undefined}
                wood={wood}
                finish={finish}
                engraving={engraving}
                engravingFont={engravingFont}
                engravingPlace={engravingPlace}
                yaw={pose.yaw}
                pitch={pose.pitch}
                zoom={pose.zoom}
                still={reduced}
                spin={spin && !reduced && !dragging}
                resetKey={resetKey}
                palette={palette}
                host={host}
                onFail={() => setModelFailed(true)}
                onReady={() => setModelReady(true)}
              />
            </Suspense>
          ) : (
            skeleton
          )}
        </div>
        {stand && !modelReady ? <div className="pointer-events-none absolute inset-0">{stand('loading')}</div> : null}
        <div className="pointer-events-none absolute left-3 top-3 flex max-w-3/4 flex-col items-start gap-1">
          <Badge tone="neutral">{labels.badge}</Badge>
          <p id={hintId} className="type-caption text-muted">
            {labels.hint}
          </p>
        </div>
        <div className="absolute bottom-3 right-3 flex gap-2">
          <ControlButton icon="minus" label={labels.zoomOut} onClick={() => zoomBy(ZOOM_STEP)} disabled={pose.zoom >= ZOOM_MAX} />
          <ControlButton icon="plus" label={labels.zoomIn} onClick={() => zoomBy(-ZOOM_STEP)} disabled={pose.zoom <= ZOOM_MIN} />
          <ControlButton icon="undo" label={labels.reset} onClick={reset} />
        </div>
      </div>
    </SceneBoundary>
  );
}

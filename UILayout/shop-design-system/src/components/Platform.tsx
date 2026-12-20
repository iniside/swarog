import { useEffect, useId, useMemo, useState } from 'react';
import type { ReactNode } from 'react';
import { motion, useReducedMotion } from 'motion/react';
import { ArrowLeftRight } from 'lucide-react';
import { cx } from '../lib/cx';
import { Icon } from '../icons';
import { Badge } from './Feedback';

export interface HoodEvent {
  id: string;
  at: string;
  name: string;
  plain: string;
  source: string;
  destination: string;
  path: string[];
  payload?: unknown;
  proposed?: boolean;
}

function SystemChip({ children }: { children: ReactNode }) {
  return <span className="inline-flex items-center rounded-pill border-hairline border-line bg-raised px-2 type-caption font-semibold">{children}</span>;
}

export function EventCard({
  event,
  active = false,
  proposedLabel,
  payloadLabel,
  onSelect,
  systemLabel,
}: {
  event: HoodEvent;
  active?: boolean;
  proposedLabel: string;
  payloadLabel: string;
  onSelect?: () => void;
  systemLabel?: (id: string) => string;
}) {
  const [open, setOpen] = useState(false);
  const payloadId = `${useId().replace(/[^a-zA-Z0-9_-]/g, '')}-payload`;
  const name = (id: string) => (systemLabel ? systemLabel(id) : id);
  return (
    <li className={cx('flex flex-col gap-2 rounded-skin border-skin bg-surface p-3 transition motion-cool', active ? 'border-accent shadow-glow' : 'border-line')}>
      <div className="flex flex-wrap items-center gap-2">
        <time className="type-mono text-muted">{event.at}</time>
        {event.proposed ? <Badge tone="warning">{proposedLabel}</Badge> : null}
      </div>
      <button type="button" onClick={onSelect} className="focus-ring rounded-sm text-left font-semibold">
        {event.plain}
      </button>
      <div className="flex flex-wrap items-center gap-2">
        <span className="inline-flex items-center gap-1">
          <SystemChip>{name(event.source)}</SystemChip>
          <Icon name="arrowRight" size="xs" className={active ? 'text-accent' : 'text-muted'} />
          <SystemChip>{name(event.destination)}</SystemChip>
        </span>
        <span className="type-mono break-all text-muted">{event.name}</span>
      </div>
      {event.payload !== undefined ? (
        <>
          <button
            type="button"
            aria-expanded={open}
            aria-controls={payloadId}
            onClick={() => setOpen((v) => !v)}
            className="focus-ring inline-flex min-h-11 items-center gap-1 self-start rounded-sm type-caption text-accent"
          >
            <Icon name="chevronDown" size="sm" className={cx('transition motion-strike', open ? 'rotate-180' : 'rotate-0')} />
            {payloadLabel}
          </button>
          {open ? (
            <pre id={payloadId} tabIndex={0} className="focus-ring type-mono max-h-64 overflow-auto rounded-sm border-hairline border-line bg-ground p-2 text-muted">
              {JSON.stringify(event.payload, null, 2)}
            </pre>
          ) : null}
        </>
      ) : null}
    </li>
  );
}

export interface DiagramSystem {
  id: string;
  label: string;
  role: string;
}

interface Point {
  x: number;
  y: number;
}

interface Edge {
  a: string;
  b: string;
  ctrl?: Point;
}

const VIEW_W = 320;
const VIEW_H = 200;
const NODE_W = 92;
const NODE_H = 44;

const FIXED: Record<string, Point> = {
  shop: { x: 56, y: 100 },
  swarog: { x: 160, y: 100 },
  odoo: { x: 264, y: 40 },
  stripe: { x: 264, y: 160 },
};

const FIXED_EDGES: Edge[] = [
  { a: 'shop', b: 'swarog' },
  { a: 'swarog', b: 'odoo' },
  { a: 'swarog', b: 'stripe' },
  { a: 'shop', b: 'odoo', ctrl: { x: 90, y: 30 } },
  { a: 'shop', b: 'stripe', ctrl: { x: 90, y: 170 } },
];

interface Layout {
  pos: Record<string, Point>;
  edges: Edge[];
  nodeW: number;
}

function layout(systems: DiagramSystem[]): Layout {
  const fixed = systems.every((s) => FIXED[s.id] !== undefined);
  if (fixed) {
    const present = new Set(systems.map((s) => s.id));
    const pos: Record<string, Point> = {};
    for (const s of systems) pos[s.id] = FIXED[s.id];
    return { pos, edges: FIXED_EDGES.filter((e) => present.has(e.a) && present.has(e.b)), nodeW: NODE_W };
  }
  const n = Math.max(systems.length, 1);
  const pos: Record<string, Point> = {};
  systems.forEach((s, i) => {
    pos[s.id] = { x: (VIEW_W * (i + 0.5)) / n, y: VIEW_H / 2 };
  });
  const edges = systems.slice(1).map((s, i) => ({ a: systems[i].id, b: s.id }));
  return { pos, edges, nodeW: Math.min(NODE_W, VIEW_W / n - 8) };
}

function quad(p0: Point, c: Point, p1: Point, t: number): Point {
  const u = 1 - t;
  return { x: u * u * p0.x + 2 * u * t * c.x + t * t * p1.x, y: u * u * p0.y + 2 * u * t * c.y + t * t * p1.y };
}

function segmentLength(p0: Point, p1: Point, c?: Point): number {
  if (!c) return Math.hypot(p1.x - p0.x, p1.y - p0.y);
  let total = 0;
  let prev = p0;
  for (let i = 1; i <= 24; i += 1) {
    const next = quad(p0, c, p1, i / 24);
    total += Math.hypot(next.x - prev.x, next.y - prev.y);
    prev = next;
  }
  return total;
}

function edgeD(p0: Point, p1: Point, c?: Point): string {
  return c ? `M ${p0.x} ${p0.y} Q ${c.x} ${c.y} ${p1.x} ${p1.y}` : `M ${p0.x} ${p0.y} L ${p1.x} ${p1.y}`;
}

function route(path: string[], lay: Layout): { d: string; length: number } | null {
  const stops = path.filter((id, i) => lay.pos[id] !== undefined && id !== path[i - 1]);
  if (stops.length < 2) return null;
  let d = `M ${lay.pos[stops[0]].x} ${lay.pos[stops[0]].y}`;
  let length = 0;
  for (let i = 1; i < stops.length; i += 1) {
    const from = stops[i - 1];
    const to = stops[i];
    const edge = lay.edges.find((e) => (e.a === from && e.b === to) || (e.a === to && e.b === from));
    const p0 = lay.pos[from];
    const p1 = lay.pos[to];
    const c = edge?.ctrl;
    d += c ? ` Q ${c.x} ${c.y} ${p1.x} ${p1.y}` : ` L ${p1.x} ${p1.y}`;
    length += segmentLength(p0, p1, c);
  }
  return { d, length };
}

export function SystemDiagram({
  systems,
  activePath,
  label,
  className,
  activeKey,
  caption,
}: {
  systems: DiagramSystem[];
  activePath: string[];
  label: string;
  className?: string;
  activeKey?: string;
  caption?: string;
}) {
  const reduce = useReducedMotion() ?? false;
  const uid = useId().replace(/[^a-zA-Z0-9_-]/g, '');
  const glowId = `${uid}-glow`;
  const softId = `${uid}-soft`;
  const pathSig = activePath.join('>');
  const key = activeKey ?? pathSig;
  const lay = useMemo(() => layout(systems), [systems]);
  const trace = useMemo(() => route(pathSig === '' ? [] : pathSig.split('>'), lay), [pathSig, lay]);
  const [hotKey, setHotKey] = useState<string | null>(null);

  useEffect(() => {
    if (pathSig === '') return;
    setHotKey(key);
    const timer = setTimeout(() => setHotKey(null), 900);
    return () => clearTimeout(timer);
  }, [key, pathSig]);

  const onPath = new Set(activePath);
  const byId = new Map(systems.map((s) => [s.id, s.label]));
  const spoken = activePath.map((id) => byId.get(id) ?? id).join(' → ');
  const ariaLabel = spoken ? `${label}: ${spoken}` : label;
  const pulse = 14;

  return (
    <figure className={cx('flex flex-col gap-2', className)}>
      <svg viewBox={`0 0 ${VIEW_W} ${VIEW_H}`} role="img" aria-label={ariaLabel} className="block h-auto w-full overflow-visible">
        <defs>
          <filter id={glowId} x="-50%" y="-50%" width="200%" height="200%">
            <feGaussianBlur stdDeviation="3" result="blur" />
            <feMerge>
              <feMergeNode in="blur" />
              <feMergeNode in="SourceGraphic" />
            </feMerge>
          </filter>
          <filter id={softId} x="-40%" y="-60%" width="180%" height="220%">
            <feGaussianBlur stdDeviation="7" />
          </filter>
        </defs>

        {lay.edges.map((e) => (
          <path
            key={`${e.a}-${e.b}`}
            d={edgeD(lay.pos[e.a], lay.pos[e.b], e.ctrl)}
            fill="none"
            strokeWidth={1.25}
            strokeDasharray={e.ctrl ? '3 4' : undefined}
            className="stroke-line"
          />
        ))}

        {trace ? (
          reduce ? (
            <path d={trace.d} fill="none" strokeWidth={2.5} strokeLinecap="round" strokeLinejoin="round" className="stroke-accent" />
          ) : (
            <g key={key}>
              <motion.path
                d={trace.d}
                fill="none"
                strokeWidth={2.5}
                strokeLinecap="round"
                strokeLinejoin="round"
                className="stroke-accent"
                initial={{ pathLength: 0, opacity: 1 }}
                animate={{ pathLength: 1, opacity: [1, 1, 0.4] }}
                transition={{ pathLength: { duration: 0.8, ease: [0.22, 1, 0.36, 1] }, opacity: { duration: 3.2, times: [0, 0.3, 1], ease: 'easeOut' } }}
              />
              <motion.path
                d={trace.d}
                fill="none"
                strokeWidth={5}
                strokeLinecap="round"
                className="stroke-accent"
                filter={`url(#${glowId})`}
                strokeDasharray={`${pulse} ${trace.length + pulse}`}
                initial={{ strokeDashoffset: pulse, opacity: 1 }}
                animate={{ strokeDashoffset: -trace.length, opacity: [1, 1, 0] }}
                transition={{ duration: 1.1, delay: 0.15, ease: 'easeInOut', opacity: { duration: 1.25, delay: 0.15, times: [0, 0.85, 1] } }}
              />
            </g>
          )
        ) : null}

        {systems.map((s) => {
          const p = lay.pos[s.id];
          const w = lay.nodeW;
          const inPath = onPath.has(s.id);
          const hot = inPath && (reduce || hotKey === key);
          const x = p.x - w / 2;
          const y = p.y - NODE_H / 2;
          return (
            <g key={s.id}>
              <rect
                x={x - 2}
                y={y - 2}
                width={w + 4}
                height={NODE_H + 4}
                rx={12}
                filter={`url(#${softId})`}
                className={cx('fill-accent transition', hot ? 'opacity-60 motion-strike' : 'opacity-0 motion-cool')}
              />
              <rect
                x={x}
                y={y}
                width={w}
                height={NODE_H}
                rx={10}
                strokeWidth={hot ? 2 : 1.25}
                className={cx('fill-surface transition', hot ? 'stroke-accent motion-strike' : inPath ? 'stroke-accent motion-cool' : 'stroke-line motion-cool')}
              />
              {inPath ? <circle cx={x + w - 9} cy={y + 9} r={2.5} className="fill-accent" /> : null}
              <text x={p.x} y={p.y - 3} textAnchor="middle" fontSize={11.5} fontWeight={600} className={cx('transition', hot ? 'fill-accent motion-strike' : 'fill-text motion-cool')}>
                {s.label}
              </text>
              <text x={p.x} y={p.y + 11} textAnchor="middle" fontSize={8.5} className="fill-muted">
                {s.role}
              </text>
            </g>
          );
        })}
      </svg>
      {caption ? <figcaption className="type-caption text-muted">{caption}</figcaption> : null}
    </figure>
  );
}

export function HoodMarker({ label, children, on, className }: { label: string; children: ReactNode; on: boolean; className?: string }) {
  if (!on) return <>{children}</>;
  return (
    <div className={cx('relative rounded-skin outline-dashed outline-hairline outline-offset-focus-offset outline-accent', className)}>
      <span className="type-mono absolute -top-3 left-2 z-sticky bg-ground px-1 text-accent">{label}</span>
      {children}
    </div>
  );
}

export type DiffKind = 'added' | 'removed' | 'changed';

export function DiffRow({ kind, label, before, after, kindLabel }: { kind: DiffKind; label: string; before?: string; after?: string; kindLabel: string }) {
  const tone = kind === 'added' ? 'text-success' : kind === 'removed' ? 'text-danger' : 'text-warning';
  return (
    <li className="flex items-baseline gap-3 border-b border-line py-2 type-small">
      <span aria-hidden="true" className={cx('inline-flex w-4 shrink-0 self-center', tone)}>
        {kind === 'added' ? (
          <Icon name="plus" size="sm" />
        ) : kind === 'removed' ? (
          <Icon name="minus" size="sm" />
        ) : (
          <ArrowLeftRight aria-hidden="true" focusable={false} strokeWidth={1.75} className="size-4 shrink-0" />
        )}
      </span>
      <span className="sr-only">{kindLabel}</span>
      <span className="flex-1">{label}</span>
      <span className="tabular-nums text-muted">
        {before ? <s>{before}</s> : null} {after}
      </span>
    </li>
  );
}

export function AgentMessage({ from, name, children, actions, className }: { from: 'agent' | 'user'; name: string; children: ReactNode; actions?: ReactNode; className?: string }) {
  return (
    <div className={cx('flex flex-col gap-2', from === 'user' ? 'items-end' : 'items-start', className)}>
      <span className="type-caption text-muted">{name}</span>
      <div className={cx('max-w-prose rounded-skin border-skin p-3', from === 'user' ? 'border-line bg-raised' : 'border-accent bg-surface')}>{children}</div>
      {actions ? <div className="flex flex-wrap gap-2">{actions}</div> : null}
    </div>
  );
}

export function AgentSuggestion({ title, reason, actions, className }: { title: string; reason: string; actions: ReactNode; className?: string }) {
  return (
    <aside className={cx('flex flex-col gap-3 rounded-skin border-skin border-accent bg-surface p-4', className)}>
      <div className="flex flex-col gap-1">
        <p className="font-semibold">{title}</p>
        <p className="type-small text-muted">{reason}</p>
      </div>
      <div className="flex flex-wrap gap-2">{actions}</div>
    </aside>
  );
}

export function SourceCitation({ source, passage, score, scoreLabel, onOpen, className }: { source: string; passage: string; score?: number; scoreLabel?: string; onOpen?: () => void; className?: string }) {
  return (
    <figure className={cx('flex flex-col gap-1 border-l-strong border-accent pl-3', className)}>
      <blockquote className="type-small">
        <mark className="bg-transparent text-text underline decoration-accent decoration-2 underline-offset-4">{passage}</mark>
      </blockquote>
      <figcaption className="flex flex-wrap items-center gap-2 type-caption text-muted">
        {onOpen ? (
          <button type="button" onClick={onOpen} className="focus-ring min-h-9 rounded-sm text-accent underline">
            {source}
          </button>
        ) : (
          source
        )}
        {score !== undefined ? (
          <span className="type-mono">
            {scoreLabel} {score.toFixed(2)}
          </span>
        ) : null}
      </figcaption>
    </figure>
  );
}

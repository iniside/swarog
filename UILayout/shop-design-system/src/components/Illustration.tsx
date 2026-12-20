import type { ReactNode } from 'react';
import { cx } from '../lib/cx';

export type IllustrationScene = 'empty-cart' | 'no-results' | 'no-orders' | 'error' | 'offline' | 'empty-list';

const accentLine = 'stroke-accent';
const accentDot = 'fill-accent stroke-none';

const scenes: Record<IllustrationScene, ReactNode> = {
  'empty-cart': (
    <>
      <path d="M20 124 H180" />
      <path d="M36 80 C48 80 56 78 62 78 H150 V90 H136 C128 90 124 94 124 100 V108 H136 V120 H68 V108 H80 V100 C80 94 76 90 68 90 C56 90 44 86 36 80 Z" />
      <path d="M118 12 H162" />
      <path d="M140 12 V38 C140 48 128 48 128 40" />
      <circle cx="100" cy="74" r="2.5" className={accentDot} />
    </>
  ),
  'no-results': (
    <>
      <path d="M36 124 L100 78 L140 30 L150 32" />
      <path d="M60 132 L100 78 L158 54 L156 64" />
      <circle cx="100" cy="78" r="4" />
      <circle cx="152" cy="44" r="7" strokeDasharray="3 4" className={accentLine} />
    </>
  ),
  'no-orders': (
    <>
      <path d="M30 92 H170 M30 100 H170" />
      <path d="M42 100 V130 M158 100 V130 M42 118 H158" />
      <rect x="76" y="52" width="48" height="40" rx="2" />
      <path d="M76 62 H124" />
      <path d="M84 74 H94 M84 80 H90" />
      <path d="M100 52 V92" className={accentLine} />
    </>
  ),
  error: (
    <>
      <path d="M20 110 H180" />
      <rect x="24" y="64" width="44" height="16" rx="4" />
      <circle cx="36" cy="72" r="2" />
      <circle cx="56" cy="72" r="2" />
      <path d="M68 60 V84" />
      <path d="M68 62 H150 C164 62 176 68 182 76 C170 82 150 84 132 84 H68" />
      <path d="M120 62 L114 70 L122 74 L116 84" className={accentLine} />
    </>
  ),
  offline: (
    <>
      <path d="M40 120 H160" />
      <path d="M50 120 V80 C50 52 72 36 100 36 C128 36 150 52 150 80 V120" />
      <path d="M80 120 V98 C80 88 88 82 100 82 C112 82 120 88 120 98 V120" />
      <path d="M118 40 V18 H132 V48" />
      <path d="M125 13 C121 10 129 7 125 3" strokeDasharray="2 3" />
      <path d="M60 70 H74 M126 70 H140 M70 56 H84 M116 56 H130" />
      <circle cx="100" cy="113" r="3" className={accentDot} />
    </>
  ),
  'empty-list': (
    <>
      <path d="M30 30 H170" />
      <circle cx="40" cy="30" r="3" />
      <circle cx="160" cy="30" r="3" />
      <path d="M70 30 V60 C70 72 56 72 56 62" />
      <path d="M130 30 V60 C130 72 116 72 116 62" />
      <path d="M100 30 V60 C100 72 86 72 86 62" className={accentLine} />
      <path d="M20 124 H180" strokeDasharray="4 6" />
    </>
  ),
};

export function Illustration({ scene, className }: { scene: IllustrationScene; className?: string }) {
  return (
    <svg viewBox="0 0 200 140" className={cx('h-auto w-48', className)} aria-hidden="true" focusable="false">
      <g strokeWidth={2} strokeLinecap="round" strokeLinejoin="round" className="fill-none stroke-muted">
        {scenes[scene]}
      </g>
    </svg>
  );
}

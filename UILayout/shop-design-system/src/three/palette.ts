import { useEffect, useState } from 'react';
import type { RefObject } from 'react';
import { Color } from 'three';

export type WoodId = 'oak' | 'walnut' | 'ash';
export type FinishId = 'satin' | 'forge';

export interface Palette {
  ground: Color;
  surface: Color;
  text: Color;
  muted: Color;
  accent: Color;
  warm: Color;
  key: Color;
  wood: Record<WoodId, Color>;
  steel: Record<FinishId, Color>;
  iron: Color;
  wax: Color;
  glass: Color;
}

function token(style: CSSStyleDeclaration, name: string, fallback: Color): Color {
  const raw = style.getPropertyValue(`--ds-color-${name}`).trim();
  if (!raw) return fallback.clone();
  try {
    return new Color().setStyle(raw);
  } catch {
    return fallback.clone();
  }
}

function tone(base: Color, hueShift: number, saturation: number, lightness: number): Color {
  const hsl = { h: 0, s: 0, l: 0 };
  base.getHSL(hsl);
  return new Color().setHSL((hsl.h + hueShift + 1) % 1, Math.min(1, hsl.s * saturation), lightness);
}

export function readPalette(element: Element): Palette {
  const style = getComputedStyle(element);
  const grey = new Color().setScalar(0.5);
  const ground = token(style, 'ground', grey);
  const surface = token(style, 'surface', grey);
  const text = token(style, 'text', grey);
  const muted = token(style, 'muted', grey);
  const accent = token(style, 'accent', grey);
  const warm = token(style, 'warning', grey);
  const neutral = muted.clone().lerp(text, 0.35);
  const steelHsl = { h: 0, s: 0, l: 0 };
  neutral.getHSL(steelHsl);
  return {
    ground,
    surface,
    text,
    muted,
    accent,
    warm,
    key: warm.clone().lerp(accent, 0.25).lerp(text, 0.2),
    wood: {
      oak: tone(warm, -0.02, 0.55, 0.13),
      walnut: tone(warm, -0.035, 0.5, 0.2),
      ash: tone(warm, 0.005, 0.38, 0.58),
    },
    steel: {
      satin: new Color().setHSL(steelHsl.h, Math.min(0.06, steelHsl.s), 0.66),
      forge: new Color().setHSL(steelHsl.h, Math.min(0.08, steelHsl.s), 0.12),
    },
    iron: new Color().setHSL(steelHsl.h, Math.min(0.06, steelHsl.s), 0.16),
    wax: tone(warm, 0, 0.25, 0.86),
    glass: tone(warm, 0, 0.9, 0.32),
  };
}

export function usePalette(ref: RefObject<HTMLElement | null>): Palette | null {
  const [palette, setPalette] = useState<Palette | null>(null);
  useEffect(() => {
    const node = ref.current;
    if (!node) return;
    const read = () => setPalette(readPalette(node));
    read();
    const observer = new MutationObserver(read);
    const options = { attributes: true, attributeFilter: ['data-skin', 'data-mode'] };
    observer.observe(document.documentElement, options);
    const scoped = node.parentElement?.closest('[data-skin]');
    if (scoped && scoped !== document.documentElement) observer.observe(scoped, options);
    return () => observer.disconnect();
  }, [ref]);
  return palette;
}

import { useEffect, useMemo } from 'react';
import { CanvasTexture, SRGBColorSpace } from 'three';
import type { Color } from 'three';

export type EngravingFont = 'block' | 'serif' | 'mono';

const families: Record<EngravingFont, string> = {
  block: 'var(--ds-font-display)',
  serif: 'serif',
  mono: 'var(--ds-font-mono)',
};

function resolveFamily(font: EngravingFont, element: Element | null): string {
  if (font === 'serif') return 'Georgia, "Times New Roman", serif';
  if (!element) return 'sans-serif';
  const name = font === 'block' ? '--ds-font-display' : '--ds-font-mono';
  return getComputedStyle(element).getPropertyValue(name).trim() || families[font];
}

export function useEngravingTexture(text: string, font: EngravingFont, ink: Color, element: Element | null): CanvasTexture | null {
  const texture = useMemo(() => {
    const value = text.trim();
    if (!value || typeof document === 'undefined') return null;
    const canvas = document.createElement('canvas');
    canvas.width = 1024;
    canvas.height = 256;
    const context = canvas.getContext('2d');
    if (!context) return null;
    const family = resolveFamily(font, element);
    let size = 170;
    context.font = `600 ${size}px ${family}`;
    while (size > 40 && context.measureText(value).width > canvas.width * 0.92) {
      size -= 8;
      context.font = `600 ${size}px ${family}`;
    }
    context.textAlign = 'center';
    context.textBaseline = 'middle';
    context.fillStyle = ink.getStyle();
    context.globalAlpha = 0.9;
    context.fillText(value, canvas.width / 2, canvas.height / 2);
    const result = new CanvasTexture(canvas);
    result.colorSpace = SRGBColorSpace;
    result.anisotropy = 4;
    return result;
  }, [text, font, ink, element]);
  useEffect(() => () => texture?.dispose(), [texture]);
  return texture;
}

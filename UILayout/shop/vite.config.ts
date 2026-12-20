import { fileURLToPath } from 'node:url';
import tailwindcss from '@tailwindcss/vite';
import react from '@vitejs/plugin-react';
import { defineConfig } from 'vitest/config';

const designSystem = fileURLToPath(new URL('../shop-design-system', import.meta.url));

export default defineConfig({
  base: './',
  plugins: [react(), tailwindcss()],
  resolve: {
    alias: { '@kovan/ds': `${designSystem}/src` },
    // The design system folder has no node_modules: its imports of these packages resolve to this app's copies.
    dedupe: [
      'react',
      'react-dom',
      'motion',
      'three',
      '@react-three/fiber',
      '@react-three/drei',
      'lucide-react',
      '@testing-library/react',
      '@fontsource-variable/instrument-sans',
      '@fontsource-variable/bricolage-grotesque',
      '@fontsource-variable/jetbrains-mono',
      '@fontsource/barlow-condensed',
    ],
  },
  server: {
    fs: { allow: ['.', designSystem] },
  },
  test: {
    environment: 'jsdom',
    include: [
      'tests/**/*.test.{ts,tsx}',
      'src/**/*.test.{ts,tsx}',
      '../shop-design-system/src/**/*.test.{ts,tsx}',
    ],
  },
});

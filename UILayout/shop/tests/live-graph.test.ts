// @vitest-environment node
import { resolve } from 'node:path';
import { build } from 'vite';
import type { Plugin } from 'vite';
import { expect, test } from 'vitest';

const app = resolve(import.meta.dirname, '..');

// Mock data, mock state and the two PLN-only modules.
const forbidden = /\/src\/(api\/mock\/|demo\/|state\/cart\.ts|i18n\/index\.ts|features\/price\.ts)/;

test('the live build loads no mock module and no PLN-only money', async () => {
  const modules: string[] = [];
  /** What the page fetches before anything is asked for: the entry and its static imports. */
  const atStart: string[] = [];
  const collect: Plugin = {
    name: 'collect-modules',
    generateBundle(_options, bundle) {
      const chunks = Object.values(bundle).filter((file) => file.type === 'chunk');
      const wanted = chunks.filter((chunk) => chunk.isEntry);
      for (const chunk of wanted) {
        atStart.push(...chunk.moduleIds.map((id) => id.replaceAll('\\', '/')));
        wanted.push(...chunks.filter((other) => chunk.imports.includes(other.fileName) && !wanted.includes(other)));
      }
    },
    buildEnd() {
      // Every module the entry reaches, before anything is shaken out of the bundle.
      modules.push(...[...this.getModuleIds()].map((id) => id.replaceAll('\\', '/')));
    },
  };
  await build({ root: app, configFile: resolve(app, 'vite.live.config.ts'), logLevel: 'silent', plugins: [collect], build: { write: false } });

  expect(modules.some((id) => id.endsWith('/src/live/Listing.tsx'))).toBe(true);
  expect(modules.filter((id) => forbidden.test(id))).toEqual([]);
  expect(atStart.some((id) => id.endsWith('/src/live/Gallery.tsx'))).toBe(true);
  expect(atStart.filter((id) => /\/node_modules\/(three|@react-three)\//.test(id))).toEqual([]);
}, 120_000);

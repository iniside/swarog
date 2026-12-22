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
  const collect: Plugin = {
    name: 'collect-modules',
    buildEnd() {
      // Every module the entry reaches, before anything is shaken out of the bundle.
      modules.push(...[...this.getModuleIds()].map((id) => id.replaceAll('\\', '/')));
    },
  };
  await build({ root: app, configFile: resolve(app, 'vite.live.config.ts'), logLevel: 'silent', plugins: [collect], build: { write: false } });

  expect(modules.some((id) => id.endsWith('/src/live/Listing.tsx'))).toBe(true);
  expect(modules.filter((id) => forbidden.test(id))).toEqual([]);
}, 120_000);

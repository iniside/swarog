// The live build: its own entry (live.html), written to dist-live/ for the server's /kovan/.
import { rename } from 'node:fs/promises';
import { resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { defineConfig, mergeConfig } from 'vite';
import type { Plugin } from 'vite';
import base from './vite.config.ts';

const entry = fileURLToPath(new URL('./live.html', import.meta.url));
const gateway = process.env.GATEWAY_URL ?? 'http://127.0.0.1:8080';

function liveEntry(): Plugin {
  return {
    name: 'kovan-live-entry',
    // The server's directory index is index.html.
    async writeBundle({ dir }) {
      await rename(resolve(dir!, 'live.html'), resolve(dir!, 'index.html'));
    },
    // In development the server does not answer /config.json, so the dev server does.
    configureServer(server) {
      server.middlewares.use('/config.json', (_request, response) => {
        response.setHeader('Content-Type', 'application/json');
        response.end(JSON.stringify({ api_key: process.env.SHOP_APP_API_KEY ?? 'dev-key-storefront' }));
      });
    },
  };
}

export default mergeConfig(
  base,
  defineConfig({
    plugins: [liveEntry()],
    build: { outDir: 'dist-live', emptyOutDir: true, rolldownOptions: { input: entry } },
    server: { open: '/live.html', proxy: { '/store': gateway, '/accounts': gateway, '/companies': gateway, '/shipping': gateway, '/opinions': gateway, '/wishes': gateway, '/payments': gateway, '/loyalty': gateway } },
  }),
);

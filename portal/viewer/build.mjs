// Builds built/viewer.js, one script the portal embeds. The first line holds the hashes portal/src/viewer_tests.rs
// computes again without Node; change the recipe in both places.
import { createHash } from 'node:crypto';
import { copyFile, mkdir, readdir, readFile, writeFile } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import { build } from 'vite';

const root = fileURLToPath(new URL('.', import.meta.url));

const sources = (await readdir(`${root}src`, { recursive: true, withFileTypes: true }))
  .filter((entry) => entry.isFile() && !entry.name.startsWith('.'))
  .map((entry) => `${entry.parentPath}/${entry.name}`.replaceAll('\\', '/').slice(root.length));
const inputs = ['build.mjs', 'package-lock.json', 'package.json', 'tsconfig.json', ...sources].sort();

const unix = (text) => text.replaceAll('\r\n', '\n');
const sha256 = (text) => createHash('sha256').update(text).digest('hex');

let recipe = '';
for (const path of inputs) recipe += `${path} ${sha256(unix(await readFile(root + path, 'utf8')))}\n`;

const result = await build({
  root,
  configFile: false,
  envDir: false,
  logLevel: 'warn',
  build: {
    write: false,
    target: 'es2022',
    lib: { entry: 'src/index.ts', formats: ['es'] },
    rolldownOptions: { output: { codeSplitting: false, minify: true } },
  },
});
const outputs = [result].flat().flatMap((bundle) => bundle.output);
if (outputs.length !== 1) throw new Error(`expected one file, got ${outputs.map((file) => file.fileName)}`);
const code = `${unix(outputs[0].code).trimEnd()}\n`;

await mkdir(`${root}built`, { recursive: true });
await writeFile(
  `${root}built/viewer.js`,
  `/*! sources ${sha256(recipe)} code ${sha256(code)} licence viewer.LICENSE.txt */\n${code}`,
);
await copyFile(`${root}node_modules/three/LICENSE`, `${root}built/viewer.LICENSE.txt`);
console.log(`built/viewer.js: ${code.length} characters from ${inputs.length} files`);

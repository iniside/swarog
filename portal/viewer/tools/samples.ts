// Checks the .glb files under the given folders and prints a line for each, read only:
//   npm run samples -- [--full] <folder or file>...
// Without --full it reads only what the page reads before it loads a model. With it three.js loads each file that is not
// too large twice, from its own JSON and from the one the check writes, and both must show the same. Exits 1 when a file
// is refused or shows something else.
import { type FileHandle, open, readdir, readFile, stat } from 'node:fs/promises';
import { checkGlb } from '../src/check.ts';
import { readGlbHeader } from '../src/read-header.ts';
import { GlbRefusal } from '../src/refusal.ts';
import { load, picture, trianglesOf } from '../tests/loaded.ts';

/** Answers a range from a file on disk like the portal's media route. */
const fromDisk = (handle: FileHandle, size: number): typeof fetch => async (_, init) => {
  const range = new Headers(init?.headers).get('Range') ?? '';
  const [, first, last] = /^bytes=(\d+)-(\d+)$/.exec(range) ?? [];
  const start = Number(first);
  const length = Math.max(0, Math.min(Number(last) + 1, size) - start);
  const { buffer } = await handle.read(new Uint8Array(length), 0, length, start);
  return new Response(buffer, { status: 206, headers: { 'Content-Range': `bytes ${start}-${start + length - 1}/${size}` } });
};

const args = process.argv.slice(2);
const full = args.includes('--full');
const files: string[] = [];
for (const path of args.filter((arg) => arg !== '--full')) {
  if ((await stat(path)).isFile()) files.push(path);
  else for (const name of await readdir(path, { recursive: true })) files.push(`${path}/${name}`);
}

let refused = 0;
let seen = 0;
for (const path of files.filter((name) => /\.glb$/i.test(name))) {
  seen += 1;
  const handle = await open(path);
  try {
    const header = await readGlbHeader(path, { fetch: fromDisk(handle, (await handle.stat()).size) });
    const { triangles, nodes, drawCalls, lights, images, animated } = header.report;
    if (full) {
      const before = header.decision === 'refuse' ? undefined : picture(await load((await readFile(path)).buffer));
      const { model } = checkGlb((await readFile(path)).buffer);
      if (before) {
        const after = await load(model);
        if (picture(after).join() !== before.join() || trianglesOf(after) !== triangles) {
          refused += 1;
          console.log(`DIFFERENT  ${path}`);
        }
      }
    }
    const facts = `${header.bytes} bytes, ${triangles} triangles, ${nodes} nodes, ${drawCalls} draws, ${lights} lights, ${images.length} images`;
    console.log(`${header.decision}  ${path}: ${facts}${animated ? ', animated' : ''}`);
  } catch (error) {
    if (!(error instanceof GlbRefusal)) throw error;
    refused += 1;
    console.log(`REFUSED ${error.code}  ${path}: ${error.text}`);
  } finally {
    await handle.close();
  }
}
console.log(`${seen} files, ${refused} refused`);
process.exitCode = refused > 0 || seen === 0 ? 1 : 0;

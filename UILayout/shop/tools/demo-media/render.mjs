// Writes the fake ERP's demo pictures and 3D model: node tools/demo-media/render.mjs
// Needs Chrome (CHROME overrides its path). The files are renders of our own procedural models.
import { spawn } from 'node:child_process';
import { existsSync } from 'node:fs';
import { mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { createServer } from 'vite';

const shop = fileURLToPath(new URL('../..', import.meta.url));
const out = path.resolve(shop, '../../modules/erp/demo-media');
const chrome = process.env.CHROME ?? 'C:/Program Files/Google/Chrome/Application/chrome.exe';

const server = await createServer({
  configFile: path.join(shop, 'vite.config.ts'),
  root: shop,
  server: { port: 0, host: '127.0.0.1' },
  logLevel: 'warn',
});
await server.listen();
const url = `http://127.0.0.1:${server.httpServer.address().port}/tools/demo-media/index.html`;

const profile = await mkdtemp(path.join(tmpdir(), 'demo-media-'));
const browser = spawn(chrome, [
  '--headless=new', '--use-angle=swiftshader', '--enable-unsafe-swiftshader', '--no-first-run',
  '--remote-debugging-port=0', `--user-data-dir=${profile}`, url,
], { stdio: 'ignore' });

const sleep = (ms) => new Promise((done) => setTimeout(done, ms));
let socket;
try {
  const portFile = path.join(profile, 'DevToolsActivePort');
  for (let i = 0; !existsSync(portFile); i++) {
    if (i > 100) throw new Error('Chrome did not start');
    await sleep(100);
  }
  await sleep(200);
  const port = (await readFile(portFile, 'utf8')).split('\n')[0];
  let target;
  for (let i = 0; !target; i++) {
    if (i > 100) throw new Error('the page did not open');
    await sleep(100);
    const list = await (await fetch(`http://127.0.0.1:${port}/json`)).json();
    target = list.find((t) => t.type === 'page' && t.url === url);
  }
  socket = new WebSocket(target.webSocketDebuggerUrl);
  await new Promise((done, fail) => {
    socket.onopen = done;
    socket.onerror = fail;
  });
  let id = 0;
  const waiting = new Map();
  socket.onmessage = ({ data }) => {
    const message = JSON.parse(data);
    waiting.get(message.id)?.(message);
  };
  const evaluate = async (expression) => {
    const reply = await new Promise((done) => {
      waiting.set(++id, done);
      socket.send(JSON.stringify({ id, method: 'Runtime.evaluate', params: { expression, awaitPromise: true, returnByValue: true } }));
    });
    if (reply.result?.exceptionDetails) throw new Error(reply.result.exceptionDetails.exception?.description);
    return reply.result.result.value;
  };
  for (let i = 0; (await evaluate('typeof window.renderAll')) !== 'function'; i++) {
    if (i > 300) throw new Error('the page did not load');
    await sleep(100);
  }
  const files = await evaluate('window.renderAll()');
  await rm(out, { recursive: true, force: true });
  await mkdir(out, { recursive: true });
  for (const [name, dataUrl] of Object.entries(files)) {
    const bytes = Buffer.from(dataUrl.slice(dataUrl.indexOf(',') + 1), 'base64');
    await writeFile(path.join(out, name), bytes);
    console.log(name, bytes.length);
  }
  socket.send(JSON.stringify({ id: ++id, method: 'Browser.close' }));
  await new Promise((done) => browser.once('exit', done));
} finally {
  socket?.close();
  browser.kill();
  await server.close();
  await rm(profile, { recursive: true, force: true }).catch(() => {});
}

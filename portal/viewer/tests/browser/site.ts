import { createReadStream } from 'node:fs';
import { readFile, stat } from 'node:fs/promises';
import { createServer, type IncomingMessage, type Server, type ServerResponse } from 'node:http';
import type { AddressInfo } from 'node:net';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('../../../../', import.meta.url));

/** The policy the portal sends, read out of its code. */
export async function portalPolicy(): Promise<string> {
  const code = await readFile(`${root}portal/src/main.rs`, 'utf8');
  const [, parts] = /const CONTENT_SECURITY_POLICY: &str = concat!\(([^;]*(?:;[^;]*)*?)\);\r?\n/.exec(code) ?? [];
  const policy = [...(parts ?? '').matchAll(/"([^"]*)"/g)].map(([, text]) => text).join('');
  if (!policy.startsWith("default-src 'self'; script-src 'self';")) {
    throw new Error(`portal/src/main.rs has no page policy this check can read: ${policy}`);
  }
  return policy;
}

/** How the media address of a file answers. */
export interface Media {
  /** The bytes, or the path of a file on disk. */
  file: Uint8Array | string;
  /** Of a request for the whole file: the connection breaks, or stays open and sends nothing more, after so many bytes. */
  breaksAt?: number;
  hangsAt?: number;
  /** Of a request for the whole file, when it differs from the one its parts have. */
  wholeTag?: string;
}

const TYPES: Record<string, string> = { css: 'text/css', js: 'application/javascript', woff2: 'font/woff2' };

/** A server with the portal's page around the viewer: its policy, styles, theme script and the built viewer. */
export class Site {
  readonly media = new Map<string, Media>();
  /** Requests for a whole file whose connection ended before the file did. */
  ended = 0;
  readonly #server: Server;
  readonly #policy: string;

  private constructor(policy: string) {
    this.#policy = policy;
    this.#server = createServer((request, response) => {
      this.#answer(request, response).catch(() => response.writeHead(404).end());
    });
  }

  static async start(): Promise<Site> {
    const site = new Site(await portalPolicy());
    await new Promise<void>((done) => site.#server.listen(0, '127.0.0.1', done));
    return site;
  }

  get origin(): string {
    return `http://127.0.0.1:${(this.#server.address() as AddressInfo).port}`;
  }

  /** The address of the page of `name`. */
  add(name: string, media: Media): string {
    this.media.set(name, media);
    return `${this.origin}/page/${name}`;
  }

  async stop(): Promise<void> {
    this.#server.closeAllConnections();
    await new Promise((done) => this.#server.close(done));
  }

  async #answer(request: IncomingMessage, response: ServerResponse): Promise<void> {
    const [, kind, name = ''] = /^\/(\w+)\/([\w./-]*)/.exec(request.url ?? '') ?? [];
    response.setHeader('Content-Security-Policy', this.#policy);
    if (kind === 'media') return this.#media(request, response, this.media.get(name) as Media);
    if (kind === 'page') return void response.setHeader('Content-Type', 'text/html').end(page(name));
    if (kind !== 'assets' || name.includes('..')) return void response.writeHead(404).end();
    const path =
      name === 'viewer.js'
        ? 'portal/viewer/built/viewer.js'
        : name === 'boot.js'
          ? 'UILayout/portal/assets/boot.js'
          : `UILayout/design-system/${name === 'bundle.css' ? 'components/' : ''}${name}`;
    const body = await readFile(root + path);
    response.setHeader('Content-Type', TYPES[name.split('.').at(-1) as string] ?? 'text/plain').end(body);
  }

  async #media(request: IncomingMessage, response: ServerResponse, media: Media): Promise<void> {
    const size = typeof media.file === 'string' ? (await stat(media.file)).size : media.file.length;
    const range = /^bytes=(\d+)-(\d+)$/.exec(request.headers.range ?? '');
    const start = Number(range?.[1] ?? 0);
    const end = Math.min(Number(range?.[2] ?? size - 1), size - 1) + 1;
    response.setHeader('ETag', (!range && media.wholeTag) || '"one"');
    response.setHeader('Cache-Control', 'private, no-cache');
    response.setHeader('Content-Length', end - start);
    if (range) response.setHeader('Content-Range', `bytes ${start}-${end - 1}/${size}`);
    response.writeHead(range ? 206 : 200);
    if (typeof media.file === 'string') return void createReadStream(media.file, { start, end: end - 1 }).pipe(response);
    const stopsAt = range ? undefined : (media.breaksAt ?? media.hangsAt);
    if (stopsAt === undefined) return void response.end(media.file.subarray(start, end));
    response.on('close', () => {
      this.ended += 1;
    });
    response.write(media.file.subarray(0, stopsAt), () => {
      if (media.breaksAt !== undefined) response.destroy();
    });
  }
}

/** The file page as far as the viewer sees it, with the box it takes the place of. */
const page = (name: string): string => `<!doctype html>
<html lang="en"><head><meta charset="utf-8"><title>${name}</title>
<link rel="stylesheet" href="/assets/fonts.css"><link rel="stylesheet" href="/assets/tokens.css"><link rel="stylesheet" href="/assets/bundle.css">
<style>html, body { margin: 0; color: var(--text); font-family: var(--font-sans); } .small { font-size: 12px; }</style>
<script src="/assets/boot.js"></script><script type="module" src="/assets/viewer.js"></script></head>
<body><div class="panel" style="margin: 16px"><div class="asset model">
<div class="asset-prev" data-glb-viewer data-src="/media/${name}" data-download="/download/${name}" data-name="${name}"><span class="kind">glb</span><div style="position: absolute; left: 12px; right: 12px; bottom: 10px; display: flex; gap: 8px; align-items: flex-end; flex-wrap: wrap"><span class="cap" style="position: static">No preview. The 3D preview needs JavaScript.</span><a class="btn sm" href="/download/${name}" style="margin-left: auto">Download</a></div></div>
<div class="asset-info"><div class="mono">${name}</div></div></div></div></body></html>`;

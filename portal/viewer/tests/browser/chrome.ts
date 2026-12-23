import { type ChildProcess, spawn } from 'node:child_process';
import { existsSync } from 'node:fs';
import { mkdtemp, readFile, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import type { Any } from '../fixture.ts';

const PROGRAM = process.env.CHROME ?? 'C:/Program Files/Google/Chrome/Application/chrome.exe';
/** Draws without a graphics card, the same everywhere. */
const SOFTWARE = ['--use-angle=swiftshader', '--enable-unsafe-swiftshader'];

const REPLY_MS = 60_000;

export const sleep = (ms: number): Promise<void> => new Promise((done) => setTimeout(done, ms).unref());

export async function until<T>(what: string, look: () => Promise<T | undefined | false>, ms = 20_000): Promise<T> {
  for (const end = Date.now() + ms; Date.now() < end; await sleep(25)) {
    const found = await look();
    if (found) return found;
  }
  throw new Error(`waited ${ms} ms for ${what}`);
}

/** One DevTools connection. */
class Devtools {
  readonly events: { method: string; params: Any }[] = [];
  readonly #socket: WebSocket;
  readonly #waiting = new Map<number, (message: Any) => void>();
  /** A reply may never come from a tab that is going away. */
  readonly #gone: Promise<Any>;
  #id = 0;

  constructor(socket: WebSocket) {
    this.#socket = socket;
    this.#gone = new Promise((done) => {
      socket.onclose = () => done({ error: { message: 'the connection closed' } });
    });
    socket.onmessage = ({ data }) => {
      const message = JSON.parse(data as string);
      if (message.id === undefined) this.events.push(message);
      else this.#waiting.get(message.id)?.(message);
    };
  }

  static async open(url: string): Promise<Devtools> {
    const socket = new WebSocket(url);
    await new Promise((done, fail) => {
      socket.onopen = done;
      socket.onerror = fail;
    });
    return new Devtools(socket);
  }

  async send(method: string, params: Any = {}): Promise<Any> {
    const id = ++this.#id;
    const answer = new Promise<Any>((done) => {
      this.#waiting.set(id, done);
      this.#socket.send(JSON.stringify({ id, method, params }));
    });
    const late = sleep(REPLY_MS).then(() => ({ error: { message: `no answer in ${REPLY_MS} ms` } }));
    const reply = await Promise.race([answer, this.#gone, late]);
    this.#waiting.delete(id);
    if (reply.error) throw new Error(`${method}: ${reply.error.message}`);
    return reply.result;
  }

  close(): void {
    this.#socket.close();
  }
}

export class Page {
  readonly devtools: Devtools;

  constructor(devtools: Devtools) {
    this.devtools = devtools;
  }

  async evaluate<T>(expression: string): Promise<T> {
    const { result, exceptionDetails } = await this.devtools.send('Runtime.evaluate', {
      expression,
      awaitPromise: true,
      returnByValue: true,
      userGesture: true,
    });
    if (exceptionDetails) throw new Error(exceptionDetails.exception?.description ?? exceptionDetails.text);
    return result.value;
  }

  /** Every address the page asked for since it was opened. */
  requests(): string[] {
    return this.devtools.events
      .filter(({ method }) => method === 'Network.requestWillBeSent')
      .map(({ params }) => params.request.url);
  }

  async screenshot(clip?: { x: number; y: number; width: number; height: number }): Promise<Buffer> {
    const { data } = await this.devtools.send('Page.captureScreenshot', clip ? { clip: { ...clip, scale: 1 } } : {});
    return Buffer.from(data, 'base64');
  }

  async close(): Promise<void> {
    await this.devtools.send('Page.close').catch(() => undefined);
    this.devtools.close();
  }
}

export class Chrome {
  readonly browser: Devtools;
  readonly #process: ChildProcess;
  readonly #profile: string;
  readonly #port: string;

  private constructor(process: ChildProcess, profile: string, port: string, browser: Devtools) {
    this.#process = process;
    this.#profile = profile;
    this.#port = port;
    this.browser = browser;
  }

  static async start(flags: string[] = SOFTWARE): Promise<Chrome> {
    if (!existsSync(PROGRAM)) throw new Error(`no Chrome at ${PROGRAM}: set CHROME to its path`);
    const profile = await mkdtemp(join(tmpdir(), 'portal-viewer-'));
    const child = spawn(
      PROGRAM,
      ['--headless=new', '--no-first-run', '--remote-debugging-port=0', `--user-data-dir=${profile}`, ...flags, 'about:blank'],
      { stdio: 'ignore' },
    );
    try {
      const [port, path] = await until('Chrome to start', async () => {
        const lines = (await readFile(join(profile, 'DevToolsActivePort'), 'utf8').catch(() => '')).split('\n');
        return lines.length > 1 && (lines as [string, string]);
      });
      return new Chrome(child, profile, port, await Devtools.open(`ws://127.0.0.1:${port}${path}`));
    } catch (error) {
      const gone = new Promise((done) => child.once('exit', done));
      if (child.kill()) await gone;
      await rm(profile, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 }).catch(() => undefined);
      throw error;
    }
  }

  /** A new tab on `url`; `before` runs in it ahead of the page's own scripts. */
  async open(url: string, before = ''): Promise<Page> {
    const { webSocketDebuggerUrl } = await this.#tab();
    const page = new Page(await Devtools.open(webSocketDebuggerUrl));
    for (const domain of ['Page', 'Network', 'Runtime']) await page.devtools.send(`${domain}.enable`);
    await page.devtools.send('Page.addScriptToEvaluateOnNewDocument', { source: before });
    await page.devtools.send('Page.navigate', { url });
    // A tab behind another one draws no frames.
    await page.devtools.send('Page.bringToFront');
    return page;
  }

  async #tab(): Promise<Any> {
    const reply = await fetch(`http://127.0.0.1:${this.#port}/json/new?about:blank`, { method: 'PUT' });
    return reply.json();
  }

  async stop(): Promise<void> {
    const gone = new Promise((done) => this.#process.once('exit', done));
    await this.browser.send('Browser.close').catch(() => this.#process.kill());
    await gone;
    this.browser.close();
    await rm(this.#profile, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 }).catch(() => undefined);
  }
}

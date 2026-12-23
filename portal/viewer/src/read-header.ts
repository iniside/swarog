import { checkModel, type ModelReport } from './check.ts';
import { frontLength, parseFront } from './container.ts';
import { decideLoad, FRONT_BYTES, type LoadDecision } from './limits.ts';
import { GlbRefusal } from './refusal.ts';

/** Requests one part of the front may take when the server answers with less than asked. */
const MAX_REQUESTS = 8;

export interface GlbHeader {
  /** Of the whole file. */
  bytes: number;
  /** The version of the file that was checked; null when the server names none. */
  etag: string | null;
  report: ModelReport;
  decision: LoadDecision;
}

interface FileVersion {
  bytes: number;
  etag: string | null;
}

/** Reads the front of the GLB at `url` by range and checks everything but its images' pixels, which lie in the part
 * not read. Asks no other address. Throws a `GlbRefusal`, or the signal's reason once `signal` is aborted. */
export async function readGlbHeader(
  url: string,
  options: { signal?: AbortSignal; fetch?: typeof fetch } = {},
): Promise<GlbHeader> {
  const reader = new FrontReader(url, options.signal, options.fetch ?? globalThis.fetch.bind(globalThis));
  let front = await reader.read(FRONT_BYTES);
  const { bytes, etag } = reader.version as FileVersion;
  const needed = frontLength(front, bytes);
  if (needed > front.length) front = await reader.read(needed);
  const { json, bin } = parseFront(front, bytes);
  const { report } = checkModel(json, bin, bytes);
  return { bytes, etag, report, decision: decideLoad(bytes, report.drawn) };
}

/** Grows the part read from the start of one file, all of it from one version of the file. */
class FrontReader {
  version: FileVersion | undefined;
  #have: Uint8Array = new Uint8Array();
  readonly #url: string;
  readonly #signal: AbortSignal | undefined;
  readonly #fetch: typeof fetch;

  constructor(url: string, signal: AbortSignal | undefined, fetcher: typeof fetch) {
    this.#url = url;
    this.#signal = signal;
    this.#fetch = fetcher;
  }

  /** The first `length` bytes, or the whole file when it is shorter. `length` is a checked number. */
  async read(length: number): Promise<Uint8Array> {
    const into = new Uint8Array(length);
    into.set(this.#have);
    let filled = this.#have.length;
    const end = () => Math.min(length, this.version?.bytes ?? length);
    for (let request = 1; filled < end(); request++) {
      const got = await this.#request(into, filled, length);
      filled += got;
      if (filled < end() && (got === 0 || request === MAX_REQUESTS)) {
        throw new GlbRefusal('short-answer', 'The server sent less of the file than it said. Try again.');
      }
    }
    this.#have = into.subarray(0, filled);
    return this.#have;
  }

  /** One request for `into[from..to]`; returns how many bytes it brought. */
  async #request(into: Uint8Array, from: number, to: number): Promise<number> {
    const headers: Record<string, string> = { Range: `bytes=${from}-${to - 1}` };
    let response: Response;
    try {
      response = await this.#fetch(this.#url, { headers, redirect: 'error', signal: this.#signal ?? null });
    } catch (error) {
      throw this.#failure(error);
    }
    try {
      const skip = this.#accept(response, from);
      return await this.#fill(response, into.subarray(from, to), skip);
    } finally {
      // A server that ignores the range is sending the whole file.
      await response.body?.cancel().catch(() => undefined);
    }
  }

  /** Checks the answer's status, version and place; returns how many bytes of its body come before `from`. */
  #accept(response: Response, from: number): number {
    if (response.status !== 200 && response.status !== 206) {
      throw new GlbRefusal('http-status', `The server answered with status ${response.status} for this file.`);
    }
    let start = 0;
    let bytes: number | undefined;
    if (response.status === 206) {
      const range = /^bytes (\d{1,15})-\d{1,15}\/(\d{1,15})$/.exec(response.headers.get('Content-Range') ?? '');
      start = Number(range?.[1] ?? -1);
      bytes = range ? Number(range[2]) : undefined;
    } else if (/^\d{1,15}$/.test(response.headers.get('Content-Length') ?? '')) {
      bytes = Number(response.headers.get('Content-Length'));
    }
    const encoding = response.headers.get('Content-Encoding') ?? 'identity';
    if (bytes === undefined || encoding !== 'identity' || (start !== from && start !== 0)) {
      throw new GlbRefusal('bad-answer', 'The server did not say which part of the file it sent.');
    }
    const etag = response.headers.get('ETag');
    this.version ??= { bytes, etag };
    if (this.version.bytes !== bytes || this.version.etag !== etag) {
      throw new GlbRefusal('changed', 'The file changed while it was being read. Reload the page.');
    }
    return from - start;
  }

  async #fill(response: Response, into: Uint8Array, skip: number): Promise<number> {
    const reader = response.body?.getReader();
    if (!reader) return 0;
    let filled = 0;
    try {
      while (filled < into.length) {
        const { done, value } = await reader.read();
        if (done) break;
        const part = value.subarray(Math.min(skip, value.length), skip + into.length - filled);
        skip = Math.max(0, skip - value.length);
        into.set(part, filled);
        filled += part.length;
      }
    } catch (error) {
      throw this.#failure(error);
    } finally {
      await reader.cancel().catch(() => undefined);
      reader.releaseLock();
    }
    return filled;
  }

  #failure(error: unknown): unknown {
    if (this.#signal?.aborted) return this.#signal.reason ?? error;
    return new GlbRefusal('network', 'The file could not be read from the server. Check the connection and try again.');
  }
}

import { ask, type FileVersion, misplaced, sameVersion, unread, version } from './answer.ts';
import { checkModel, type ModelReport } from './check.ts';
import { frontLength, parseFront } from './container.ts';
import { decideLoad, FRONT_BYTES, type LoadDecision } from './limits.ts';
import { GlbRefusal } from './refusal.ts';

/** Requests one part of the front may take when the server answers with less than asked. */
const MAX_REQUESTS = 8;

export interface GlbHeader extends FileVersion {
  report: ModelReport;
  decision: LoadDecision;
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
    const response = await ask(this.#url, this.#fetch, this.#signal, { Range: `bytes=${from}-${to - 1}` });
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
    const { start, ...found } = version(response);
    if (start !== from && start !== 0) throw misplaced();
    this.version ??= found;
    sameVersion(this.version, found);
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
      throw this.#signal?.aborted ? (this.#signal.reason ?? error) : unread();
    } finally {
      await reader.cancel().catch(() => undefined);
      reader.releaseLock();
    }
    return filled;
  }
}

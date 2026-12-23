import { ask, type FileVersion, misplaced, sameVersion, version } from './answer.ts';
import { GlbRefusal } from './refusal.ts';

const brokeOff = (code: 'network' | 'short-answer'): GlbRefusal => new GlbRefusal(code, 'The download broke off.');

/** The whole file at `url`, in one buffer of the size its header was checked with. Refuses any other version of it. */
export async function downloadGlb(
  url: string,
  expected: FileVersion,
  options: { signal?: AbortSignal; fetch?: typeof fetch; onProgress?: (bytes: number) => void } = {},
): Promise<ArrayBuffer> {
  const { signal } = options;
  const response = await ask(url, options.fetch ?? globalThis.fetch.bind(globalThis), signal);
  const reader = response.body?.getReader();
  try {
    const { start, ...found } = version(response);
    if (start !== 0) throw misplaced();
    sameVersion(expected, found);
    const file = allocate(expected.bytes);
    let filled = 0;
    while (reader) {
      const { done, value } = await reader.read().catch((error: unknown) => {
        throw signal?.aborted ? (signal.reason ?? error) : brokeOff('network');
      });
      if (done) break;
      if (filled + value.length > file.length) throw misplaced();
      file.set(value, filled);
      filled += value.length;
      options.onProgress?.(filled);
    }
    if (filled < file.length) throw brokeOff('short-answer');
    return file.buffer;
  } finally {
    await reader?.cancel().catch(() => undefined);
  }
}

function allocate(bytes: number): Uint8Array<ArrayBuffer> {
  try {
    return new Uint8Array(bytes);
  } catch {
    throw new GlbRefusal('no-memory', 'The browser has not enough memory for this file.');
  }
}

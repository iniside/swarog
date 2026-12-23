import { GlbRefusal } from './refusal.ts';

/** One version of a file on the server. */
export interface FileVersion {
  /** Of the whole file. */
  bytes: number;
  /** Null when the server names none. */
  etag: string | null;
}

/** The request for a file, or a part of it, from its own address alone. */
export async function ask(
  url: string,
  fetcher: typeof fetch,
  signal: AbortSignal | undefined,
  headers: Record<string, string> = {},
): Promise<Response> {
  try {
    return await fetcher(url, { headers, redirect: 'error', signal: signal ?? null });
  } catch (error) {
    throw signal?.aborted ? (signal.reason ?? error) : unread();
  }
}

export const unread = (): GlbRefusal =>
  new GlbRefusal('network', 'The file could not be read from the server. Check the connection and try again.');

/** What an answer brings: which version of the file, and where in it the body starts. */
export function version(response: Response): FileVersion & { start: number } {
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
  if (bytes === undefined || start < 0 || encoding !== 'identity') throw misplaced();
  return { start, bytes, etag: response.headers.get('ETag') };
}

export const misplaced = (): GlbRefusal =>
  new GlbRefusal('bad-answer', 'The server did not say which part of the file it sent.');

export function sameVersion(one: FileVersion, other: FileVersion): void {
  if (one.bytes !== other.bytes || one.etag !== other.etag) {
    throw new GlbRefusal('changed', 'The file changed while it was being read.');
  }
}

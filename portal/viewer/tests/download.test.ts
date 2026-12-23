import assert from 'node:assert/strict';
import { test } from 'node:test';
import { downloadGlb } from '../src/download.ts';
import type { RefusalCode } from '../src/refusal.ts';
import { isRefusal } from './fixture.ts';

const FILE = Uint8Array.from({ length: 1000 }, (_, i) => i);
const EXPECTED = { bytes: 1000, etag: '"a"' };

/** A server that sends `parts` for a file it calls `tag` and `length` long. */
function server(parts: Uint8Array[], { tag = '"a"', length = 1000, status = 200, breaks = false } = {}): typeof fetch {
  return async (_, init) => {
    const left = [...parts];
    const body = new ReadableStream<Uint8Array>({
      pull(controller) {
        if (init?.signal?.aborted) return controller.error(init.signal.reason);
        const part = left.shift();
        if (part) controller.enqueue(part);
        else if (breaks) controller.error(new TypeError('network error'));
        else controller.close();
      },
    });
    return new Response(body, { status, headers: { ETag: tag, 'Content-Length': String(length) } });
  };
}

const halves = [FILE.subarray(0, 500), FILE.subarray(500)];

test('the file arrives whole and reports its progress', async () => {
  const seen: number[] = [];
  const file = await downloadGlb('/a.glb', EXPECTED, { fetch: server(halves), onProgress: (bytes) => seen.push(bytes) });
  assert.deepEqual(new Uint8Array(file), FILE);
  assert.deepEqual(seen, [500, 1000]);
});

test('another version, a short or long answer and a lost connection are refused', async () => {
  const cases: [string, RefusalCode, typeof fetch][] = [
    ['another tag', 'changed', server(halves, { tag: '"b"' })],
    ['another length', 'changed', server(halves, { length: 999 })],
    ['less than it said', 'short-answer', server(halves.slice(1))],
    ['more than it said', 'bad-answer', server([...halves, FILE])],
    ['a lost connection', 'network', server(halves.slice(1), { breaks: true })],
    ['no file', 'http-status', server([], { status: 404 })],
  ];
  for (const [name, code, fetch] of cases) {
    await assert.rejects(downloadGlb('/a.glb', EXPECTED, { fetch }), (error) => isRefusal(error, code), name);
  }
});

test('an aborted download ends with the reason of the signal', async () => {
  const work = new AbortController();
  const stopped = downloadGlb('/a.glb', EXPECTED, {
    fetch: server(halves),
    signal: work.signal,
    onProgress: () => work.abort('left'),
  });
  await assert.rejects(stopped, (reason) => reason === 'left');
});

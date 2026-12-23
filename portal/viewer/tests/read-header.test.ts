import assert from 'node:assert/strict';
import { createServer, type IncomingMessage, type ServerResponse } from 'node:http';
import type { AddressInfo } from 'node:net';
import { after, before, beforeEach, test } from 'node:test';
import { FRONT_BYTES } from '../src/limits.ts';
import { readGlbHeader } from '../src/read-header.ts';
import type { RefusalCode } from '../src/refusal.ts';
import { glb, isRefusal, square } from './fixture.ts';

type Answer = (request: IncomingMessage, response: ServerResponse) => void;

let answer: Answer;
/** The `Range` of every request since the test began. */
let asked: (string | undefined)[] = [];
let url: string;

const server = createServer((request, response) => {
  asked.push(request.headers.range);
  answer(request, response);
});

before(async () => {
  await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', resolve));
  url = `http://127.0.0.1:${(server.address() as AddressInfo).port}/model.glb`;
});
beforeEach(() => {
  asked = [];
});
after(() => {
  server.closeAllConnections();
  server.close();
});

/** The square with a JSON of at least `jsonBytes` and `spare` bytes more of data. */
function model(jsonBytes = 0, spare = 0): Uint8Array {
  const { json, bin } = square();
  json.extras = 'x'.repeat(jsonBytes);
  const data = new Uint8Array(bin.length + spare);
  data.set(bin);
  return new Uint8Array(glb(json, data));
}

/** The media route's answer to a range, with `etag` and at most `most` bytes. */
function ranged(file: Uint8Array, etag: string | null = '"a"', most = Number.POSITIVE_INFINITY): Answer {
  return (request, response) => {
    const [, first, last] = /^bytes=(\d+)-(\d+)$/.exec(request.headers.range ?? '') ?? [];
    const start = Number(first);
    const end = Math.min(Number(last) + 1, file.length, start + most);
    if (etag) response.setHeader('ETag', etag);
    response.writeHead(206, { 'Content-Range': `bytes ${start}-${end - 1}/${file.length}`, 'Content-Length': end - start });
    response.end(file.subarray(start, end));
  };
}

const refusedWith = (code: RefusalCode, run: Promise<unknown>) => assert.rejects(run, (error) => isRefusal(error, code));

test('a small header takes one request and the rest of a big file is not read', async () => {
  const file = model(0, 1024 * 1024);
  answer = ranged(file);
  const header = await readGlbHeader(url);
  assert.equal(header.report.triangles, 2);
  assert.equal(header.bytes, file.length);
  assert.equal(header.etag, '"a"');
  assert.equal(header.decision, 'load');
  assert.deepEqual(asked, [`bytes=0-${FRONT_BYTES - 1}`]);
});

test('a file smaller than the front is read whole', async () => {
  answer = ranged(model());
  assert.equal((await readGlbHeader(url)).report.triangles, 2);
  assert.equal(asked.length, 1);
});

test('a longer JSON takes a second request for just the rest of it', async () => {
  answer = ranged(model(300_000, 1024 * 1024));
  assert.equal((await readGlbHeader(url)).report.triangles, 2);
  assert.equal(asked.length, 2);
  const [, first, last] = /^bytes=(\d+)-(\d+)$/.exec(asked[1] ?? '') ?? [];
  assert.equal(Number(first), FRONT_BYTES);
  assert.ok(Number(last) > 300_000 && Number(last) < 302_000, asked[1]);
});

test('a server that ignores the range works, and is cut off', async () => {
  const file = model(300_000, 64 * 1024 * 1024);
  const closed: Promise<number>[] = [];
  answer = (_, response) => {
    closed.push(new Promise((resolve) => response.on('close', () => resolve(response.socket?.bytesWritten ?? 0))));
    response.writeHead(200, { 'Content-Length': file.length, ETag: '"a"' });
    response.end(file);
  };
  assert.equal((await readGlbHeader(url)).report.triangles, 2);
  assert.equal(closed.length, 2);
  for (const sent of await Promise.all(closed)) assert.ok(sent < file.length, `${sent} bytes were sent`);
});

test('short answers are put together, up to a point', async () => {
  const file = model(100_000);
  answer = ranged(file, '"a"', 30_000);
  assert.equal((await readGlbHeader(url)).report.triangles, 2);
  assert.ok(asked.length > 3);
  answer = ranged(file, '"a"', 1_000);
  await refusedWith('short-answer', readGlbHeader(url));
  answer = (_, response) => {
    response.writeHead(206, { 'Content-Range': `bytes 0-65535/${file.length}`, 'Content-Length': 0 });
    response.end();
  };
  await refusedWith('short-answer', readGlbHeader(url));
});

test('a file that changes between two reads is refused', async () => {
  const file = model(100_000);
  const thenServe = (second: Answer) => {
    asked = [];
    answer = (request, response) => (asked.length === 1 ? ranged(file) : second)(request, response);
  };
  thenServe(ranged(file, '"b"'));
  await refusedWith('changed', readGlbHeader(url));
  thenServe(ranged(file, null));
  await refusedWith('changed', readGlbHeader(url));
  thenServe(ranged(model(100_000, 4)));
  await refusedWith('changed', readGlbHeader(url));
});

test('an answer that does not say what it is, is refused', async () => {
  const file = model();
  const with206 = (headers: Record<string, string>): Answer => (_, response) => {
    response.writeHead(206, headers);
    response.end(file);
  };
  const answers: Answer[] = [
    with206({}),
    with206({ 'Content-Range': 'bytes 0-99/*' }),
    with206({ 'Content-Range': `bytes 7-99/${file.length}` }),
    with206({ 'Content-Range': `bytes 0-99/${file.length}`, 'Content-Encoding': 'x-unknown' }),
    // No Content-Length: the size of the file is not known.
    (_, response) => {
      response.writeHead(200);
      response.write(file);
      response.end();
    },
  ];
  for (const one of answers) {
    answer = one;
    await refusedWith('bad-answer', readGlbHeader(url));
  }
});

test('an error status, a redirect and a broken connection are refused', async () => {
  for (const status of [403, 404, 416, 500]) {
    answer = (_, response) => response.writeHead(status).end('no');
    await refusedWith('http-status', readGlbHeader(url));
  }
  answer = (request, response) => {
    if (request.url === '/elsewhere') ranged(model())(request, response);
    else response.writeHead(302, { Location: '/elsewhere' }).end();
  };
  asked = [];
  await refusedWith('network', readGlbHeader(url));
  assert.equal(asked.length, 1);
  answer = (request) => request.socket.destroy();
  await refusedWith('network', readGlbHeader(url));
  answer = (_, response) => {
    response.writeHead(200, { 'Content-Length': 5_000 });
    response.write(new Uint8Array(100), () => response.destroy());
  };
  await refusedWith('network', readGlbHeader(url));
});

test('a refused answer is not downloaded to its end', async () => {
  let cancelled = false;
  const body = new ReadableStream({ cancel: () => void (cancelled = true) });
  await refusedWith('http-status', readGlbHeader(url, { fetch: async () => new Response(body, { status: 404 }) }));
  assert.ok(cancelled);
});

test('a refusal of the check comes through', async () => {
  answer = ranged(new TextEncoder().encode('version https://git-lfs.github.com/spec/v1'));
  await refusedWith('not-glb', readGlbHeader(url));
  answer = (_, response) => response.writeHead(200, { 'Content-Length': 0 }).end();
  await refusedWith('not-glb', readGlbHeader(url));
});

test('it can be aborted before, while waiting and while reading', async () => {
  const reason = new Error('the page was left');
  const aborted = (run: Promise<unknown>) => assert.rejects(run, (error) => error === reason);
  answer = ranged(model());
  await aborted(readGlbHeader(url, { signal: AbortSignal.abort(reason) }));
  assert.equal(asked.length, 0);
  for (const start of [
    () => {},
    (response: ServerResponse) => {
      response.writeHead(200, { 'Content-Length': 5_000_000 });
      response.write(new Uint8Array(100));
    },
  ]) {
    const controller = new AbortController();
    const closed = new Promise<void>((resolve) => {
      answer = (_, response) => {
        response.on('close', resolve);
        start(response);
        setTimeout(() => controller.abort(reason), 50);
      };
    });
    await aborted(readGlbHeader(url, { signal: controller.signal }));
    await closed;
  }
});

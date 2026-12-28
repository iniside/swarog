/** How both clients read a refused answer: the status always, the words only where the server wrote them. */
import { afterEach, describe, expect, it, vi } from 'vitest';
import { send } from '../src/live/account/api';
import { session } from '../src/live/account/session';
import { connect } from '../src/live/client';
import { json, refuse } from './live-fixtures';

const typed = (type: string, body: BodyInit | null = 'words: more') => new Response(body, { status: 409, headers: { 'Content-Type': type } });
const broken = () => new ReadableStream({ start: (controller) => controller.error(new Error('cut off')) });

const ANSWERS: [string, () => Response, string][] = [
  ['the bare text of an operation', () => refuse(409, 'no_invitation: this invitation was used\n'), 'no_invitation: this invitation was used'],
  ['the envelope of a session route', () => json({ status: 'Conflict', err: 'email already registered' }, 409), 'email already registered'],
  ['JSON without words', () => json({ status: 'Conflict' }, 409), ''],
  ['JSON whose words are no text', () => json({ err: 5 }, 409), ''],
  ['null', () => json(null, 409), ''],
  ['a page of a proxy', () => typed('text/html', '<html>no_invitation: x</html>'), ''],
  ['an empty body', () => typed('text/plain', ''), ''],
  ['no body and no type', () => new Response(null, { status: 409 }), ''],
  ['a body that breaks off', () => typed('text/plain', broken()), ''],
  ['a very long text', () => refuse(409, 'x'.repeat(9000)), 'x'.repeat(500)],
];

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

describe.each(ANSWERS)('%s', (_name, answer, reason) => {
  it('is read by the client without a session', async () => {
    vi.stubGlobal('fetch', async (url: string) => (url === 'config.json' ? json({ api_key: 'k' }) : answer()));
    const { post } = await connect();
    await expect(post('/x', {})).rejects.toMatchObject({ kind: 'Conflict', status: 409, reason });
  });

  it('is read by the client of the signed-in customer', async () => {
    vi.stubGlobal('fetch', async () => json({ api_key: 'k' }));
    vi.spyOn(session, 'authorized').mockResolvedValue(answer());
    await expect(send('POST', '/x', {})).rejects.toMatchObject({ name: 'Refused', status: 409, reason });
  });
});

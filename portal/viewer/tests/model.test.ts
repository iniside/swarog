import assert from 'node:assert/strict';
import { test } from 'node:test';
import { parseModel } from '../src/model.ts';
import { type Any, glb, isRefusal, square } from './fixture.ts';

test('the loader reaches no address even with a file the check never saw', async (t) => {
  const asked = t.mock.method(globalThis, 'fetch', async () => new Response(new Uint8Array(124)));
  const { json, bin } = square();
  json.buffers = [{ byteLength: 124, uri: 'http://127.0.0.1:9/part.bin' }];
  await assert.rejects(parseModel(glb(json, bin)), (error) => isRefusal(error, 'cannot-draw'));
  assert.equal(asked.mock.callCount(), 0);
});

test('vertices that are not finite do not count, and a model of nothing else is refused', async () => {
  const { json, bin } = square();
  const places = new Float32Array(bin.buffer, 0, 12);
  json.accessors[1].count = 3;
  places.set([Number.NaN, 0, Number.POSITIVE_INFINITY], 9);
  const { bounds } = await parseModel(glb(json, bin));
  assert.deepEqual([...bounds.min, ...bounds.max], [0, 0, 0, 1, 1, 0]);
  places.fill(Number.NaN);
  await assert.rejects(parseModel(glb(json, bin)), (error) => isRefusal(error, 'nothing-to-draw'));
});

test('lights that would overexpose the model are dimmed together, others stay', async () => {
  const intensities = async (...given: Any[]): Promise<number[]> => {
    const { json, bin } = square();
    json.extensionsUsed = ['KHR_lights_punctual'];
    json.extensions = { KHR_lights_punctual: { lights: given } };
    given.forEach((_, light) => json.nodes.push({ translation: [0, 0, 6], extensions: { KHR_lights_punctual: { light } } }));
    json.scenes[0].nodes = json.nodes.map((_: Any, i: number) => i);
    const found: number[] = [];
    (await parseModel(glb(json, bin))).root.traverse((object: Any) => object.isLight && found.push(object.intensity));
    return found;
  };
  const sun = { type: 'directional', intensity: 3 };
  assert.deepEqual(await intensities({ type: 'point', intensity: 100 }, sun), [100, 3]);
  const [lamp = 0, dimmed = 0] = await intensities({ type: 'point', intensity: 54_351 }, sun);
  assert.ok(Math.abs(lamp / 36 - Math.PI) < 1e-9, String(lamp));
  assert.ok(Math.abs(lamp / dimmed - 54_351 / 3) < 1e-6);
  // Out of its own range it does not count.
  assert.deepEqual(await intensities({ type: 'point', intensity: 54_351, range: 5 }, sun), [54_351, 3]);
});

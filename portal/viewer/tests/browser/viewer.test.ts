// The built viewer in headless Chrome, on a page with the portal's own policy: npm run test:browser
// VIEWER_PICTURES=<folder> keeps the pictures the checks look at.
import assert from 'node:assert/strict';
import { mkdir, writeFile } from 'node:fs/promises';
import { after, test } from 'node:test';
import { type Any, glb } from '../fixture.ts';
import { rich } from '../rich.ts';
import { Chrome, type Page, sleep, until } from './chrome.ts';
import { Builder, COLOURS, quarters, skinned } from './models.ts';
import { greyPng, packed, type Pixels, read } from './png.ts';
import { type Media, Site } from './site.ts';

const site = await Site.start();
after(() => site.stop());
const chrome = await Chrome.start();
after(() => chrome.stop());

/** Counts what is drawn and what the policy stops, ahead of the page's scripts. */
const WATCH = `
  window.draws = 0; window.blocked = [];
  document.addEventListener('securitypolicyviolation', (event) => blocked.push(event.violatedDirective + ' ' + event.blockedURI));
  for (const name of ['drawElements', 'drawArrays', 'drawElementsInstanced', 'drawArraysInstanced']) {
    const own = WebGL2RenderingContext.prototype[name];
    WebGL2RenderingContext.prototype[name] = function (...given) { draws++; return own.apply(this, given); };
  }`;
const REGION = '[role=application]';
const text = (page: Page): Promise<string> => page.evaluate("document.querySelector('.asset')?.firstElementChild?.innerText ?? ''");
const press = (page: Page, name: string): Promise<void> =>
  page.evaluate(`[...document.querySelectorAll('button')].find((button) => button.innerText === '${name}').click()`);
const has = (page: Page, selector: string): Promise<boolean> =>
  page.evaluate(`document.querySelector('${selector}') !== null`);
/** The addresses the page itself asked for, without its styles and scripts; Chrome looks for the icon. */
const asked = (page: Page): string[] => page.requests().filter((url) => !/\/assets\/|\/favicon\.ico$/.test(url));
const model = (page: Page) => until('the model', () => has(page, REGION));
const says = (page: Page, words: RegExp) =>
  until(String(words), async () => words.test(await text(page))).catch(async (error: Error) => {
    throw new Error(`${error.message}: ${await text(page)}`);
  });

/** Waits until a few frames went by without a draw; returns how many draws there were. */
const settled = (page: Page): Promise<number> =>
  page.evaluate(`(async () => {
    for (let quiet = 0, seen = draws; quiet < 5; quiet = seen === draws ? quiet + 1 : 0, seen = draws) {
      await new Promise((done) => requestAnimationFrame(done));
    }
    return draws;
  })()`);

async function visit(name: string, media: Media | Uint8Array, before = ''): Promise<Page> {
  const url = site.add(name, media instanceof Uint8Array ? { file: media } : media);
  return chrome.open(url, WATCH + before);
}

/** What the reader sees of the model. */
async function look(page: Page, name: string): Promise<Pixels> {
  const clip = await page.evaluate<Any>(
    `(({ x, y, width, height }) => ({ x, y, width, height }))(document.querySelector('${REGION}').getBoundingClientRect())`,
  );
  const picture = await page.screenshot(clip);
  const folder = process.env.VIEWER_PICTURES;
  if (folder) {
    await mkdir(folder, { recursive: true });
    await writeFile(`${folder}/${name}.png`, await page.screenshot());
  }
  return read(picture);
}

/** The pixels `of` takes: how many, and their middle and extent as parts of the picture. */
function find({ width, height, rgb }: Pixels, of: (r: number, g: number, b: number) => boolean) {
  const found = { count: 0, x: 0, y: 0, left: 1, right: 0, top: 1, bottom: 0 };
  for (let i = 0; i < width * height; i++) {
    if (!of(rgb[i * 3] as number, rgb[i * 3 + 1] as number, rgb[i * 3 + 2] as number)) continue;
    const [x, y] = [(i % width) / width, Math.floor(i / width) / height];
    found.count += 1;
    found.x += x;
    found.y += y;
    found.left = Math.min(found.left, x);
    found.right = Math.max(found.right, x);
    found.top = Math.min(found.top, y);
    found.bottom = Math.max(found.bottom, y);
  }
  return { ...found, x: found.x / found.count, y: found.y / found.count };
}

/** All that is not the empty box, whose colour is found near the corner: the outermost pixels may be half its border. */
function drawn(picture: Pixels) {
  const [r = 0, g = 0, b = 0] = picture.rgb.subarray((picture.width * 3 + 3) * 3);
  return find(picture, (...at) => Math.abs(at[0] - r) + Math.abs(at[1] - g) + Math.abs(at[2] - b) > 24);
}

/** Tone mapping darkens the weak channels a little. */
const like = (colour: number[]) => (...at: number[]) =>
  at.every((value, i) => Math.abs(value - (colour[i] as number)) < ((colour[i] as number) > 100 ? 14 : 45));

function hasTexture(picture: Pixels): void {
  const [topLeft, topRight, bottomLeft, bottomRight] = COLOURS.map((colour) => find(picture, like(colour))) as Any[];
  for (const part of [topLeft, topRight, bottomLeft, bottomRight]) assert.ok(part.count > 500, `${part.count} pixels`);
  assert.ok(topLeft.x < topRight.x && bottomLeft.x < bottomRight.x, 'left is left');
  assert.ok(topLeft.y < bottomLeft.y && topRight.y < bottomRight.y, 'top is top');
}

/** The model fills the picture without touching its edge. */
function framed(picture: Pixels, name: string): void {
  const { left, right, top, bottom, count } = drawn(picture);
  const place = `${name}: ${JSON.stringify({ left, right, top, bottom, count })}`;
  assert.ok(count > 500, place);
  assert.ok(left > 0.005 && top > 0.005 && right < 0.995 && bottom < 0.995, place);
  assert.ok(Math.max(right - left, bottom - top) > 0.6, place);
}

test('a textured model shows the colours of its texture, and asks no address but its own', async () => {
  const page = await visit('textured.glb', quarters());
  await model(page);
  hasTexture(await look(page, 'textured'));
  assert.match(await text(page), /Drag or arrows to orbit .*\s2 triangles\s+Reset\s+Full screen$/s);
  const own = new Set(asked(page));
  assert.deepEqual([...own], [`${site.origin}/page/textured.glb`, `${site.origin}/media/textured.glb`]);
  assert.deepEqual(await page.evaluate('blocked'), []);
  await page.close();
});

test('a hostile file draws nothing, asks no other address and is quoted as text', async () => {
  const uri = `${site.origin}/stolen.png?<img src=/stolen.png>`;
  const image = quarters(({ json }) => {
    json.images[0] = { uri };
  });
  const buffer = quarters(({ json }) => json.buffers.push({ uri, byteLength: 4 }));
  const extension = quarters(({ json }) => {
    json.extensionsRequired = ['<img src=/stolen.png>'];
  });
  const cut = quarters(({ json }) => {
    json.accessors[0].count = 1e9;
  });
  const cases = { image, buffer, extension, cut };
  for (const [name, file] of Object.entries(cases)) {
    const page = await visit(`${name}.glb`, file);
    await says(page, /No preview\. .*(another file, "|extension "<img|The file is damaged).*Download/s);
    await sleep(200);
    assert.deepEqual(await page.evaluate("[draws, document.querySelectorAll('canvas, img').length, blocked]"), [0, 0, []]);
    assert.deepEqual(asked(page), [`${site.origin}/page/${name}.glb`, `${site.origin}/media/${name}.glb`]);
    await page.close();
  }
});

test('a texture that cannot be decoded is named, and the rest is shown', async () => {
  const page = await visit(
    'broken-texture.glb',
    quarters((file) => {
      file.square(file.picture(packed(64, 64, 2, Buffer.from('no pixels')), 'hull <b>'), 1.2);
      file.json.nodes[0].children = [1];
      file.json.nodes.push({ mesh: 1 });
    }),
  );
  await model(page);
  assert.match(await text(page), /^1 of 2 textures could not be shown\. "hull <b>": the browser cannot decode it\./);
  const picture = await look(page, 'broken-texture');
  hasTexture(picture);
  assert.ok(find(picture, (r, g, b) => Math.min(r, g, b) > 215).count > 500, 'the square without its texture is white');
  await page.close();
});

test('skins: a joint that is not there is an error, and a mesh with and without a skin shows both', async () => {
  const bad = await visit('bad-joints.glb', skinned(9));
  await says(bad, /No preview\. The file is damaged: a vertex follows a joint/);
  assert.equal(await has(bad, 'canvas'), false);
  await bad.close();

  const good = await visit('joints.glb', skinned(1, 1000));
  await model(good);
  const picture = await look(good, 'joints');
  hasTexture(picture);
  framed(picture, 'a skin far from its mesh');
  await good.close();

  const both = quarters((into) => {
    const joints = into.accessor('VEC4', 5121, new Uint8Array(16));
    const weights = into.floats('VEC4', ...Array.from({ length: 4 }, () => [1, 0, 0, 0]).flat());
    into.square(0, 0, 0, 1, { JOINTS_0: joints, WEIGHTS_0: weights });
    into.json.nodes = [{ children: [1, 2] }, { mesh: 1, skin: 0 }, { mesh: 1, translation: [1.5, 0, 0] }];
    into.json.skins = [{ joints: [0] }];
  });
  const page = await visit('half-skinned.glb', both);
  await model(page);
  const squares = await look(page, 'half-skinned');
  const red = find(squares, like(COLOURS[0] as number[]));
  const all = drawn(squares);
  assert.ok(red.right - red.left > (all.right - all.left) / 2, 'both squares have their red quarter');
  await page.close();
});

test('any size, place and shape fills the picture', async () => {
  const placed = (node: Any) => quarters(({ json }) => Object.assign(json.nodes[0], node));
  const sizes: Record<string, Uint8Array> = {
    tiny: placed({ scale: [1e-7, 1e-7, 1e-7] }),
    huge: placed({ scale: [1e9, 1e9, 1e9] }),
    'off-centre': placed({ translation: [5e4, -2e4, 9e4] }),
    lying: placed({ rotation: [-Math.SQRT1_2, 0, 0, Math.SQRT1_2] }),
    wide: placed({ scale: [40, 1, 1] }),
    tall: placed({ scale: [1, 40, 1] }),
    'false-bounds': quarters(({ json }) => Object.assign(json.accessors[0], { min: [-900, 0, 0], max: [-800, 1, 1] })),
  };
  for (const [name, file] of Object.entries(sizes)) {
    const page = await visit(`${name}.glb`, file);
    await model(page);
    framed(await look(page, name), name);
    await page.close();
  }
});

test('mouse, wheel, touch and keys move the view, Reset brings it back, and nothing is drawn without a change', async () => {
  const page = await visit('turned.glb', quarters());
  await model(page);
  await settled(page);
  const { devtools } = page;
  const first = await look(page, 'before');
  const differs = (picture: Pixels): boolean => Buffer.compare(picture.rgb, first.rgb) !== 0;
  const [x, y] = await page.evaluate<number[]>(
    `(({ x, y, width, height }) => [x + width / 2, y + height / 2])(document.querySelector('${REGION}').getBoundingClientRect())`,
  );
  const mouse = (type: string, more: Any) => devtools.send('Input.dispatchMouseEvent', { type, x, y, button: 'left', ...more });
  const key = async (name: string) => {
    for (const type of ['keyDown', 'keyUp']) await devtools.send('Input.dispatchKeyEvent', { type, key: name });
  };
  const touch = (type: string, points: number[]) =>
    devtools.send('Input.dispatchTouchEvent', { type, touchPoints: points.map((dx) => ({ x: (x as number) + dx, y })) });
  const moves: Record<string, () => Promise<unknown>> = {
    drag: async () => {
      await mouse('mousePressed', { clickCount: 1 });
      await mouse('mouseMoved', { x: (x as number) + 60, buttons: 1 });
      await mouse('mouseReleased', { x: (x as number) + 60 });
    },
    wheel: () => mouse('mouseWheel', { button: 'none', deltaX: 0, deltaY: 200 }),
    pinch: async () => {
      await touch('touchStart', [-20, 20]);
      await touch('touchMove', [-50, 50]);
      await touch('touchEnd', []);
    },
    ArrowLeft: () => key('ArrowLeft'),
    ArrowUp: () => key('ArrowUp'),
    '+': () => key('+'),
    '-': () => key('-'),
  };
  await page.evaluate(`document.querySelector('${REGION}').focus()`);
  for (const [name, move] of Object.entries(moves)) {
    await move();
    await until(`${name} to change the picture`, async () => differs(await look(page, name)));
    await press(page, 'Reset');
    await until(`Reset after ${name}`, async () => !differs(await look(page, 'after')));
  }
  const before = await settled(page);
  await sleep(500);
  assert.equal(await page.evaluate('draws'), before);
  await page.close();
});

test('the picture follows the size of the page, a dense screen and the theme', async () => {
  const page = await visit('sized.glb', quarters(({ json }) => Object.assign(json.nodes[0], { scale: [3, 1, 1] })));
  await model(page);
  const ratio = (): Promise<number> => page.evaluate("(({ width, clientWidth }) => width / clientWidth)(document.querySelector('canvas'))");
  assert.equal(await ratio(), 1);
  await page.evaluate("document.documentElement.dataset.theme = 'dark'");
  hasTexture(await look(page, 'dark'));
  await page.evaluate("document.querySelector('.asset').style.gridTemplateColumns = '150px 1fr'");
  await sleep(200);
  framed(await look(page, 'narrow'), 'narrow');
  await page.devtools.send('Emulation.setDeviceMetricsOverride', { width: 800, height: 600, deviceScaleFactor: 3, mobile: false });
  await until('a denser canvas', async () => (await ratio()) === 2);
  await page.close();
});

test('full screen takes the whole view and leaves it as it was, by keyboard too', async () => {
  const page = await visit('full.glb', quarters(({ json }) => Object.assign(json.nodes[0], { scale: [3, 1, 1] })));
  await model(page);
  const state = (): Promise<{ on: boolean; label: string; width: number; height: number; drawn: boolean }> =>
    page.evaluate(`(() => {
      const canvas = document.querySelector('canvas');
      return {
        on: document.fullscreenElement === document.querySelector('.asset').firstElementChild,
        label: document.querySelector('.asset .row button:last-child').innerText,
        width: canvas.clientWidth,
        height: canvas.clientHeight,
        drawn: canvas.width === Math.floor(canvas.clientWidth * devicePixelRatio),
      };
    })()`);
  await page.devtools.send('Emulation.setDeviceMetricsOverride', { width: 500, height: 900, deviceScaleFactor: 1, mobile: false });
  await settled(page);
  // Turned, so a new size must keep this view and not frame the model afresh.
  await page.evaluate(`document.querySelector('${REGION}').focus()`);
  await page.devtools.send('Input.dispatchKeyEvent', { type: 'keyDown', key: 'ArrowLeft', windowsVirtualKeyCode: 37 });
  await page.devtools.send('Input.dispatchKeyEvent', { type: 'keyUp', key: 'ArrowLeft', windowsVirtualKeyCode: 37 });
  await settled(page);
  const before = await state();
  assert.equal(before.label, 'Full screen');
  const picture = await look(page, 'full-before');
  const enter = async (): Promise<void> => {
    await page.devtools.send('Input.dispatchKeyEvent', { type: 'keyDown', key: 'Enter', text: '\r' });
    await page.devtools.send('Input.dispatchKeyEvent', { type: 'keyUp', key: 'Enter' });
  };
  await page.evaluate("document.querySelector('.asset .row button:last-child').focus()");
  await enter();
  const full = await until('full screen', async () => {
    const now = await state();
    return now.on && now.height > before.height && now.drawn && now;
  });
  assert.equal(full.label, 'Exit full screen');
  await enter();
  await until('the page again', async () => {
    const now = await state();
    return !now.on && now.label === 'Full screen' && now.width === before.width && now.height === before.height && now.drawn;
  });
  await settled(page);
  // Not deepEqual: the report of two differing pictures takes minutes to write.
  assert.ok(Buffer.from((await look(page, 'full-after')).rgb).equals(picture.rgb), 'the view is kept');
  await page.close();
});

test('in a narrow column the lock box keeps its words whole', async () => {
  const page = await visit('locked.glb', quarters());
  await model(page);
  const lines = await page.evaluate<number>(`(() => {
    const column = document.querySelector('.asset-info');
    column.style.width = '220px';
    column.innerHTML = '<div class="lockbox mine"><svg></svg><div class="grow"><div><b>Locked by you</b></div></div>'
      + '<button class="btn sm">Release</button></div>';
    return column.querySelector('b').getClientRects().length;
  })()`);
  assert.equal(lines, 1);
  await page.close();
});

test('a refused full screen leaves the view and its button as they were', async () => {
  const before = `; window.unhandled = 0; window.refused = 0;
    addEventListener('unhandledrejection', () => unhandled++);
    Element.prototype.requestFullscreen = () => (refused++, Promise.reject(new TypeError('refused')));`;
  const page = await visit('refused.glb', quarters(), before);
  await model(page);
  await press(page, 'Full screen');
  await sleep(200);
  assert.deepEqual(await page.evaluate('[refused, unhandled]'), [1, 0]);
  assert.match(await text(page), /Reset\s+Full screen$/);
  await page.close();
});

test('the box of a model has its height before the script takes over, and keeps it', async () => {
  // A window high enough that the height is not its smallest.
  const height = async (page: Page): Promise<number> => {
    await page.devtools.send('Emulation.setDeviceMetricsOverride', { width: 1500, height: 900, deviceScaleFactor: 1, mobile: false });
    return page.evaluate("document.querySelector('.asset').firstElementChild.offsetHeight");
  };
  // With no viewer to replace it, the server's box stays: the module's look for it finds nothing.
  const plain = await visit('server.glb', quarters(), '; Document.prototype.querySelector = new Proxy(Document.prototype.querySelector, { apply: (own, on, given) => given[0] === "[data-glb-viewer]" ? null : Reflect.apply(own, on, given) });');
  await until('the page', () => has(plain, '[data-glb-viewer]:last-child, .asset-info'));
  await until('the styles', () => plain.evaluate<boolean>("document.readyState === 'complete'"));
  const server = await height(plain);
  assert.ok(server > 300, `${server}`);
  await plain.close();
  const shown = await visit('shown.glb', quarters());
  await model(shown);
  assert.equal(await height(shown), server);
  await shown.close();
  const failed = await visit('failed.glb', quarters(), '; HTMLCanvasElement.prototype.getContext = () => null;');
  await says(failed, /no WebGL/);
  assert.equal(await height(failed), server);
  await failed.close();
});

test('a browser without full screen has no button for it', async () => {
  const none = "; Object.defineProperty(Document.prototype, 'fullscreenEnabled', { get: () => false });";
  const page = await visit('no-full.glb', quarters(), none);
  await model(page);
  assert.doesNotMatch(await text(page), /full screen/i);
  assert.match(await text(page), /Reset/);
  await page.close();
});

test('an animated model stands still and says so', async () => {
  const file = quarters((into) => {
    const input = into.floats('SCALAR', 0, 1);
    const output = into.floats('VEC3', 0, 0, 0, 9, 9, 9);
    const target = { node: 0, path: 'translation' };
    into.json.animations = [{ channels: [{ sampler: 0, target }], samplers: [{ input, output }] }];
  });
  const page = await visit('animated.glb', file);
  await model(page);
  assert.match(await text(page), /^Animations do not play\. The model is shown in its rest pose\./);
  hasTexture(await look(page, 'animated'));
  await page.close();
});

test('copies, morph targets, lights, points, lines and every material extension are drawn, also after the first picture', async () => {
  const { json, bin } = rich();
  delete json.skins[0].inverseBindMatrices;
  const page = await visit('rich.glb', new Uint8Array(glb(json, bin)));
  await model(page);
  assert.match(await text(page), /3 of 3 textures could not be shown\. .*; .*; /);
  assert.ok(drawn(await look(page, 'rich')).count > 500);
  await page.evaluate(`document.querySelector('${REGION}').dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowUp' }))`);
  await sleep(300);
  assert.ok(drawn(await look(page, 'rich-turned')).count > 500);
  await page.close();
});

test('morph targets that share a buffer with the vertices they move are drawn', async () => {
  const file = quarters((into) => {
    const { json } = into;
    // Each vertex, then its move: together the square of the other tests.
    const rows = [[0, 0], [1, 0], [1, 1], [0, 1]].flatMap(([x = 0, y = 0]) => [x / 2, y / 2, 0, x / 2, y / 2, 0]);
    const bufferView = into.view(new Uint8Array(new Float32Array(rows).buffer));
    json.bufferViews[bufferView].byteStride = 24;
    const accessor = (byteOffset: number) =>
      json.accessors.push({ bufferView, byteOffset, componentType: 5126, type: 'VEC3', count: 4 }) - 1;
    const [primitive] = json.meshes[0].primitives;
    primitive.attributes.POSITION = accessor(0);
    primitive.targets = [{ POSITION: accessor(12) }];
    json.meshes[0].weights = [1];
  });
  const page = await visit('shared-buffer.glb', file);
  await model(page);
  const picture = await look(page, 'shared-buffer');
  hasTexture(picture);
  framed(picture, 'shared-buffer');
  await page.close();
});

test('a strong lamp of the file does not wash out the model', async () => {
  const file = quarters(({ json }) => {
    json.materials[0].extensions = {};
    json.extensions = { KHR_lights_punctual: { lights: [{ type: 'point', intensity: 54_351 }] } };
    json.nodes.push({ translation: [0.5, 0.5, 6], extensions: { KHR_lights_punctual: { light: 0 } } });
    json.scenes[0].nodes.push(1);
  });
  const page = await visit('lamp.glb', file);
  await model(page);
  const picture = await look(page, 'lamp');
  for (const red of [true, false]) {
    const { count } = find(picture, (r, g, b) => (red ? r - Math.max(g, b) : b - Math.max(r, g)) > 60);
    assert.ok(count > 500, `${count} pixels are ${red ? 'red' : 'blue'}`);
  }
  await page.close();
});

test('the focus follows Try again to the model, and stays where the reader takes it', async () => {
  const file = quarters((into) => into.view(new Uint8Array(200_000)));
  for (const leaves of [false, true]) {
    const page = await visit(`focus-${leaves}.glb`, { file, breaksAt: 100_000 });
    await says(page, /The download broke off/);
    site.media.set(`focus-${leaves}.glb`, { file });
    const focused = (selector: string): Promise<boolean> => page.evaluate(`document.activeElement.matches('${selector}')`);
    await page.evaluate("document.querySelector('.asset button').focus()");
    await page.devtools.send('Input.dispatchKeyEvent', { type: 'keyDown', key: 'Enter', text: '\r' });
    await page.devtools.send('Input.dispatchKeyEvent', { type: 'keyUp', key: 'Enter' });
    if (leaves) await page.evaluate('document.activeElement.blur()');
    await model(page);
    assert.ok(await focused(leaves ? 'body' : REGION), leaves ? 'not taken back' : 'on the model');
    await page.close();
  }
});

test('a lost graphics context is an error, and Try again shows the model', async () => {
  const page = await visit('lost.glb', quarters());
  await model(page);
  await page.evaluate("document.querySelector('canvas').getContext('webgl2').getExtension('WEBGL_lose_context').loseContext()");
  await says(page, /No preview\. The graphics context was lost\.\s+Try again\s+Download/);
  assert.equal(await has(page, 'canvas'), false);
  await press(page, 'Try again');
  await model(page);
  hasTexture(await look(page, 'again'));
  await page.close();
});

test('without WebGL nothing is asked of the server', async () => {
  const page = await visit('no-webgl.glb', quarters(), '; HTMLCanvasElement.prototype.getContext = () => null;');
  await says(page, /No preview\. This browser cannot draw 3D \(no WebGL\)\.\s+Download/);
  assert.ok(!page.requests().some((url) => url.includes('/media/')));
  await page.close();
});

test('a download that breaks off or brings another version can be tried again', async () => {
  // Longer than the front of the file, which the browser may take out of its cache.
  const file = quarters((into) => into.view(new Uint8Array(200_000)));
  const media: Record<string, [Media, RegExp]> = {
    broken: [{ file, breaksAt: 100_000 }, /The download broke off/],
    changed: [{ file, wholeTag: '"two"' }, /The file changed while it was being read/],
  };
  for (const [name, [answer, reason]] of Object.entries(media)) {
    const page = await visit(`${name}.glb`, answer);
    await says(page, reason);
    site.media.set(`${name}.glb`, { file });
    await press(page, 'Try again');
    await model(page);
    await page.close();
  }
});

/** A model over the size that loads by itself. */
const large = quarters((into) => into.view(new Uint8Array(11 * 1024 * 1024)));

test('a large file waits for the reader; Cancel ends its download, and it can be loaded after that', async () => {
  const page = await visit('large.glb', { file: large, hangsAt: 4_000_000 });
  await says(page, /^Load 3D preview\s+11\.0 MB · 2 triangles$/);
  assert.equal(page.requests().filter((url) => url.includes('/media/')).length, 1);
  const ended = site.ended;
  await press(page, 'Load 3D preview');
  await says(page, /^Loading 3D preview…\s+3\.8 MB of 11\.0 MB\s+Cancel$/);
  await press(page, 'Cancel');
  await until('the end of the download', async () => site.ended === ended + 1);
  await says(page, /^Load 3D preview/);
  site.media.set('large.glb', { file: large });
  await press(page, 'Load 3D preview');
  await model(page);
  hasTexture(await look(page, 'large'));
  await page.close();
});

test('leaving the page ends the download and frees the model; coming back starts again', async () => {
  const page = await visit('left.glb', { file: large, hangsAt: 1_000_000 });
  await says(page, /^Load 3D preview/);
  const ended = site.ended;
  await press(page, 'Load 3D preview');
  await says(page, /1000 KB|976 KB|977 KB/);
  await page.evaluate("window.dispatchEvent(new PageTransitionEvent('pagehide', { persisted: true }))");
  await until('the end of the download', async () => site.ended === ended + 1);
  await page.evaluate("window.dispatchEvent(new PageTransitionEvent('pageshow', { persisted: true }))");
  await says(page, /^Load 3D preview/);
  site.media.set('left.glb', { file: large });
  await press(page, 'Load 3D preview');
  await model(page);
  await page.evaluate(`
    window.gl = document.querySelector('canvas').getContext('webgl2');
    window.dispatchEvent(new PageTransitionEvent('pagehide', { persisted: true }))`);
  assert.equal(await page.evaluate('gl.isContextLost()'), true);
  await page.close();
});

test('small files whose textures are large when unpacked are warned about', async () => {
  const file = new Builder();
  for (let i = 0; i < 2; i++) file.square(file.picture(greyPng(8192, 8192), `grey ${i}`), i);
  file.json.nodes = [{ children: [1], mesh: 0 }, { mesh: 1 }];
  const page = await visit('unpacked.glb', file.build());
  await says(page, /^Large model\s+\d+ KB, 4 triangles, 512 MB of textures when unpacked\. It may be slow.*Load anyway$/s);
  await press(page, 'Load anyway');
  await model(page);
  framed(await look(page, 'unpacked'), 'unpacked');
  await page.close();
});

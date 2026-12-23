import type { MissingTexture } from './textures.ts';
import { count, size } from './refusal.ts';

/** What the server's box says about the file (`data-src`, `data-download`, `data-name`). */
export interface FileFacts {
  src: string;
  download: string | undefined;
  name: string;
}

type Child = HTMLElement | string;
const LABEL = 'Loading 3D preview';
// The height is bundle.css's, one for the server's box and every state here.
const FRAME = 'min-width: 0; background: var(--bg-sunken); display: flex; flex-direction: column';
const CENTRED = '; justify-content: center; align-items: center; gap: 10px; padding: 16px; text-align: center';

/** An element of the mockup. Children that are text stay text: they may quote the file. */
function element(tag: string, attributes: Record<string, string>, ...children: Child[]): HTMLElement {
  const made = document.createElement(tag);
  for (const [name, value] of Object.entries(attributes)) {
    if (name === 'style') made.style.cssText = value;
    else made.setAttribute(name, value);
  }
  made.append(...children);
  return made;
}

function button(classes: string, text: string, onClick: () => void): HTMLElement {
  const made = element('button', { class: classes, type: 'button' }, text);
  made.addEventListener('click', onClick);
  return made;
}

const centred = (...children: Child[]): HTMLElement => element('div', { style: FRAME + CENTRED }, ...children);
const triangles = (n: number): string => `${count(n)} triangles`;

export const reading = (): HTMLElement =>
  centred(element('div', { class: 'dim', role: 'status', 'aria-live': 'polite' }, 'Reading the file header…'));

export const offer = (bytes: number, shapes: number, onLoad: () => void): HTMLElement =>
  centred(
    button('btn primary', 'Load 3D preview', onLoad),
    element('div', { class: 'dim small' }, `${size(bytes)} · ${triangles(shapes)}`),
  );

/** The warning of D5; `unpacked` is what the textures take on the graphics card, where they are the reason. */
export function warning(bytes: number, shapes: number, unpacked: number | undefined, onLoad: () => void): HTMLElement {
  const textures = unpacked === undefined ? '' : `, ${size(unpacked)} of textures when unpacked`;
  const detail = `${size(bytes)}, ${triangles(shapes)}${textures}. It may be slow or run out of memory.`;
  return centred(
    element(
      'div',
      { class: 'state denied compact', style: 'padding: 0' },
      element('div', { class: 'state-title' }, 'Large model'),
      element('div', { class: 'state-detail', role: 'status' }, detail),
      element('div', { class: 'row' }, button('btn sm', 'Load anyway', onLoad)),
    ),
  );
}

export function loading(bytes: number, onCancel: () => void): { box: HTMLElement; progress: (done: number) => void } {
  const bar = element('progress', { max: '100', 'aria-label': LABEL, style: 'width: 70%; accent-color: var(--accent)' });
  const line = element('div', { class: 'dim small mono' });
  const progress = (done: number): void => {
    const text = `${size(done)} of ${size(bytes)}`;
    if (line.textContent === text) return;
    line.textContent = text;
    bar.setAttribute('value', String(Math.floor((100 * done) / bytes)));
    bar.setAttribute('aria-valuetext', text);
  };
  progress(0);
  const title = element('div', { role: 'status', 'aria-live': 'polite' }, `${LABEL}…`);
  return { box: centred(title, bar, line, button('btn sm', 'Cancel', onCancel)), progress };
}

/** The box with the reason and Download; `onRetry` where another try may help. */
export function failed(facts: FileFacts, reason: string, onRetry: (() => void) | undefined): HTMLElement {
  const actions: HTMLElement[] = [];
  if (onRetry) actions.push(button('btn sm', 'Try again', onRetry));
  if (facts.download) actions.push(element('a', { class: 'btn sm', href: facts.download }, 'Download'));
  if (actions[0]) actions[0].style.marginLeft = 'auto';
  return element(
    'div',
    { class: 'asset-prev' },
    element('span', { class: 'kind' }, 'glb'),
    element(
      'div',
      {
        style:
          'position: absolute; left: 12px; right: 12px; bottom: 10px; display: flex; gap: 8px; align-items: flex-end; flex-wrap: wrap',
      },
      element('span', { class: 'cap', role: 'alert', style: 'position: static' }, `No preview. ${reason}`),
      ...actions,
    ),
  );
}

/** A button that puts `box` on the whole screen and back; none where the browser cannot. Escape leaves by itself. */
function fullScreen(box: HTMLElement): HTMLElement | undefined {
  if (!document.fullscreenEnabled) return undefined;
  const on = (): boolean => document.fullscreenElement === box;
  const toggle = button('btn sm', 'Full screen', () => {
    // A browser may refuse either call; the view stays as it is, and so does the label, which follows the event.
    (on() ? document.exitFullscreen() : box.requestFullscreen()).catch(() => undefined);
  });
  box.addEventListener('fullscreenchange', () => {
    toggle.textContent = on() ? 'Exit full screen' : 'Full screen';
  });
  return toggle;
}

/** The model's box: `region` is what the reader turns it in. */
export function shown(
  facts: FileFacts,
  canvas: HTMLElement,
  model: { triangles: number; textures: number; animated: boolean; missing: MissingTexture[] },
  onReset: () => void,
): { box: HTMLElement; region: HTMLElement } {
  const notices: string[] = [];
  if (model.animated) notices.push('Animations do not play. The model is shown in its rest pose.');
  if (model.missing.length > 0) notices.push(missingTextures(model.missing, model.textures));
  canvas.style.cssText = 'position: absolute; inset: 0; width: 100%; height: 100%; display: block';
  const region = element(
    'div',
    {
      tabindex: '0',
      role: 'application',
      'aria-label': `3D model of ${facts.name}. Drag or use the arrow keys to orbit, scroll or use plus and minus to zoom.`,
      style: 'flex: 1; min-height: 0; position: relative; cursor: grab',
    },
    canvas,
  );
  const actions = element(
    'span',
    { class: 'row', style: 'gap: 8px; margin-left: auto' },
    element('span', { class: 'mono small' }, triangles(model.triangles)),
    button('btn sm', 'Reset', onReset),
  );
  const bar = element(
    'div',
    {
      class: 'row',
      style: 'gap: 8px; flex-wrap: wrap; padding: 8px 12px; border-top: 1px solid var(--border)',
    },
    element('span', { class: 'dim small' }, 'Drag or arrows to orbit · scroll or + − to zoom'),
    actions,
  );
  const banners = notices.map((text) => element('div', { class: 'banner info', role: 'status' }, text));
  const box = element('div', { style: FRAME }, ...banners, region, bar);
  const toggle = fullScreen(box);
  if (toggle) actions.append(toggle);
  return { box, region };
}

/** The first ones by name: a model may have hundreds. */
function missingTextures(missing: MissingTexture[], all: number): string {
  const named = missing.slice(0, 3).map(({ name, why }) => `${name}: ${why}`);
  const more = missing.length > named.length ? `; and ${missing.length - named.length} more` : '';
  return `${count(missing.length)} of ${count(all)} textures could not be shown. ${named.join('; ')}${more}.`;
}

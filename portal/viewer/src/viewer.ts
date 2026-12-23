import { type CheckedGlb, checkGlb } from './check.ts';
import { downloadGlb } from './download.ts';
import { decideTextures } from './limits.ts';
import { failed, type FileFacts, loading, offer, reading, shown, warning } from './page.ts';
import { type GlbHeader, readGlbHeader } from './read-header.ts';
import { GlbRefusal, type RefusalCode, tooLarge } from './refusal.ts';
import { hasWebGl, noWebGl, View } from './view.ts';

/** Refusals that say something about the moment and not about the file. */
const PASSING: RefusalCode[] = [
  'network',
  'http-status',
  'bad-answer',
  'short-answer',
  'changed',
  'no-memory',
  'cannot-draw',
  'context-lost',
];

/** The preview in the place of the server's box, one state of the page after another. */
export class Viewer {
  readonly #facts: FileFacts;
  #box: HTMLElement;
  #work = new AbortController();
  #view: View | undefined;

  constructor(box: HTMLElement) {
    this.#box = box;
    const { src = '', download, name = '' } = box.dataset;
    this.#facts = { src, download, name };
  }

  /** From the header on, as at the first visit of the page. */
  start(): Promise<void> {
    return this.#attempt(async (signal) => {
      if (!hasWebGl()) throw noWebGl();
      this.#show(reading());
      const header = await readGlbHeader(this.#facts.src, { signal });
      const { triangles, drawn } = header.report;
      if (header.decision === 'refuse') throw tooLarge(header.bytes, drawn);
      if (header.decision === 'load') return this.#load(header, false);
      this.#show(
        header.decision === 'ask'
          ? offer(header.bytes, triangles, () => this.#load(header, false))
          : warning(header.bytes, triangles, undefined, () => this.#load(header, true)),
      );
    });
  }

  /** Ends a download and frees the model. The box stays as it is. */
  stop(): void {
    this.#work.abort();
    this.#view?.dispose();
    this.#view = undefined;
  }

  #load(header: GlbHeader, warned: boolean): Promise<void> {
    return this.#attempt(async (signal) => {
      const { bytes, report } = header;
      const progress = this.#showLoading(header, warned);
      const file = await downloadGlb(this.#facts.src, header, { signal, onProgress: progress });
      await painted();
      signal.throwIfAborted();
      const checked = checkGlb(file);
      if (warned || decideTextures(checked.pixels) === 'load') return this.#open(checked, signal);
      this.#show(warning(bytes, report.triangles, checked.pixels * 4, () => this.#unpack(header, checked)));
    });
  }

  /** Goes on with a model whose textures the reader was warned about. */
  #unpack(header: GlbHeader, checked: CheckedGlb): Promise<void> {
    return this.#attempt(async (signal) => {
      this.#showLoading(header, false)(header.bytes);
      await painted();
      signal.throwIfAborted();
      await this.#open(checked, signal);
    });
  }

  /** Shows the progress of a download, with Cancel; returns what moves it on. */
  #showLoading(header: GlbHeader, warned: boolean): (done: number) => void {
    const { bytes, report } = header;
    const { box, progress } = loading(bytes, () => {
      this.stop();
      this.#show(offer(bytes, report.triangles, () => this.#load(header, warned)));
    });
    this.#show(box);
    return progress;
  }

  async #open(checked: CheckedGlb, signal: AbortSignal): Promise<void> {
    const { triangles, animated, images } = checked.report;
    const view = await View.open(checked, signal, (error) => this.#fail(error));
    this.#view = view;
    const { box, region } = shown(
      this.#facts,
      view.canvas,
      { triangles, animated, textures: images.length, missing: view.missing },
      () => view.reset(),
    );
    this.#show(box);
    view.start(region);
  }

  /** Ends what is under way and does `work`, whose errors the page shows. */
  async #attempt(work: (signal: AbortSignal) => Promise<void>): Promise<void> {
    this.stop();
    const { signal } = (this.#work = new AbortController());
    try {
      await work(signal);
    } catch (error) {
      if (!signal.aborted) this.#fail(error);
    }
  }

  #fail(error: unknown): void {
    this.stop();
    const refusal =
      error instanceof GlbRefusal ? error : new GlbRefusal('cannot-draw', 'The preview could not show this model.');
    const retry = PASSING.includes(refusal.code) ? () => this.start() : undefined;
    this.#show(failed(this.#facts, refusal.text, retry));
  }

  #show(box: HTMLElement): void {
    const focused = this.#box.contains(document.activeElement);
    this.#box.replaceWith(box);
    this.#box = box;
    if (!focused) return;
    // Whoever pressed a button of the old box goes on in the new one. A box without a control holds the focus itself
    // for the next one, unless the reader takes it elsewhere before that.
    let next = box.querySelector<HTMLElement>('[tabindex], button, a');
    if (!next) {
      next = box;
      box.tabIndex = -1;
      box.style.outline = 'none';
    }
    next.focus({ preventScroll: true });
  }
}

/** Resolves when the page has shown its last change; soon in a hidden page, which shows nothing. */
const painted = (): Promise<void> =>
  new Promise((done) => {
    requestAnimationFrame(() => setTimeout(done));
    setTimeout(done, 100);
  });

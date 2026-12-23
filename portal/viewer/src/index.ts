import { Viewer } from './viewer.ts';

const box = document.querySelector<HTMLElement>('[data-glb-viewer]');
if (box) {
  const viewer = new Viewer(box);
  void viewer.start();
  // A page kept for the back button starts again when the reader comes back to it.
  window.addEventListener('pagehide', () => viewer.stop());
  window.addEventListener('pageshow', (event) => {
    if (event.persisted) void viewer.start();
  });
}

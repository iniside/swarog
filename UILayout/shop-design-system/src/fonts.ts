/*
  The design system's font faces, bundled with the app: no network request leaves the page.
  Each file declares the latin and latin-ext subsets (plus others) with unicode-range, so Polish
  diacritics load the latin-ext file only when a page shows them, and every face uses font-display: swap.
  The packages live in the consuming app's node_modules (this folder has none); the app's Vite config
  lists them in resolve.dedupe so these imports resolve there. Import once from the app entry:
    import '@kovan/ds/fonts';
*/
import '@fontsource-variable/instrument-sans/wght.css';
import '@fontsource-variable/bricolage-grotesque/wght.css';
import '@fontsource-variable/jetbrains-mono/wght.css';
import '@fontsource/barlow-condensed/600.css';
import '@fontsource/barlow-condensed/700.css';
import '@fontsource/barlow-condensed/800.css';

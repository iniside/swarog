# KOVAN design system

KOVAN is the design system of the demo shop in `UILayout/shop`. It holds the
design tokens, three skins, the Tailwind theme built from them, the icon set,
the procedural 3D viewer and the React components the shop is made of. The shop
app holds pages, state and mock data; everything visual that can be reused
lives here.

The live library page is the `/library` route of the shop app. It shows every
component, and with the "all skins" switch on it shows each specimen in Forge,
Paper and Pop side by side.

Further reading:

- [docs/components.md](docs/components.md): the component catalogue.
- [docs/accessibility.md](docs/accessibility.md): the accessibility commitments.
- [docs/patterns.md](docs/patterns.md): the product patterns built from the components.

## Folder layout

| Path | What it is |
| --- | --- |
| `tokens.json` | Skin-independent tokens: spacing, radius, border, elevation, duration, easing, transition, breakpoint, z and type scales. |
| `skins/forge.json`, `skins/paper.json`, `skins/pop.json` | One file per skin: colour roles for dark and light mode, font families, display case, the skin's radius and border width. |
| `build-tokens-css.mjs` | Generates `tokens.css` and `theme.generated.css` from the JSON files. |
| `tokens.css` | Generated. CSS custom properties (`--ds-*`) on `:root`, one block per skin and mode, and the reduced-motion overrides. |
| `theme.generated.css` | Generated. The Tailwind `@theme` that maps `--ds-*` to utilities, plus the generated `@utility` rules. |
| `theme.css` | Hand-written. Base styles, `focus-ring`, the per-side border utilities and the `skin-*` variants. |
| `fonts.css`, `src/fonts.ts` | Font faces and fallback faces. |
| `index.css` | Imports `tokens.css`, `theme.generated.css`, `theme.css` and `fonts.css` in that order. |
| `src/components/*.tsx` | The components, one file per area. |
| `src/icons.ts` | The `Icon` component and the named icon set (lucide). |
| `src/three/` | The 3D scene: procedural models, palette, engraving texture and the sample `models/chef-knife.gltf`. |
| `src/lib/cx.ts` | Class name joiner. |
| `reference/canvas/` | Reference design canvases (HTML). |

## How an app consumes it

The design system has no `package.json` and no `node_modules`. The app compiles
its source directly.

1. **Alias.** `UILayout/shop/vite.config.ts` maps `@kovan/ds` to
   `shop-design-system/src`, lets the dev server read the folder
   (`server.fs.allow`) and dedupes React, motion, three, lucide-react and the font
   packages so the design system uses the app's copies. Imports look like
   `import { Button } from '@kovan/ds/components/Button'`.
2. **CSS.** The app's `src/styles.css` does:

   ```css
   @import "tailwindcss";
   @import "../../shop-design-system/index.css";
   @source "../../shop-design-system/src";
   ```

   The `@source` line makes Tailwind scan the component source for class names.
3. **Fonts.** `src/main.tsx` imports `@kovan/ds/fonts` before anything else. The
   fonts come from the app's `@fontsource` packages.
4. **Tokens.** After editing `tokens.json` or a skin file, run `npm run tokens`
   in `UILayout/shop`. It runs `build-tokens-css.mjs`, which rewrites
   `tokens.css` and `theme.generated.css`. Do not edit the generated files by
   hand. The script checks that every skin defines every colour, type and shape
   token in every mode it lists, and names the missing or unknown ones.

## Token model

There are three layers.

1. **Scales (`tokens.json`).** Values that do not change with the skin. Each
   family has a `tokens` list of `{ name, value, usage }`. Families: `spacing`
   (`ds-space-1` to `ds-space-32`), `radius` (`none`, `sm`, `md`, `lg`, `pill`),
   `border` (`hairline`, `strong`, `focus`, `focus-offset`), `elevation`
   (`1`, `2`, `3`, `glow`), `duration`, `easing`, `transition`, `breakpoint`, `z`
   and `type`. A type token is a composite (`size`, `line`, `weight`, `family`,
   `case`); the script writes one variable per part, for example
   `--ds-type-body-size`. A family with a `reduced` value (`duration`,
   `transition`) gets that value under `prefers-reduced-motion: reduce`.
2. **Roles (`skins/*.json`).** Values that a skin chooses. Colour roles:
   `ground`, `surface`, `raised`, `line`, `text`, `muted`, `accent`,
   `on-accent`, `success`, `warning`, `danger`, `info`, each with a `dark` and a
   `light` value. Type: `ds-font-display`, `ds-font-body`, `ds-font-mono`,
   `ds-display-case`. Shape: `ds-radius` and `ds-border`, which point at a scale
   step (Forge uses `{ds-radius-sm}`, a 2 px corner).
3. **Utilities (`theme.generated.css`, `theme.css`).** The Tailwind vocabulary
   that components use. Components read roles and scales only through these
   utilities. There is no separate per-component token file.

A `{name}` inside a value is a reference; the script turns it into
`var(--name)`. A scale value that reads a skin variable (for example
`ds-elevation-glow`, which mixes in the accent) is declared again in every skin
block, so a nested skin resolves it with its own accent.

## Skins and modes

There are three skins, each in dark and light:

- **Forge** (default): near-black ground, one hot orange accent, condensed
  uppercase display type, 2 px corners, slow glow motion.
- **Paper**: light and minimal, square corners, short fades, no glow.
- **Pop**: bold colour blocks, ink outlines, 20 px corners, bouncy motion.

The skin and mode are attributes: `data-skin="forge|paper|pop"` and
`data-mode="dark|light"`. `tokens.css` declares a block for each pair, and
`:root` falls back to Forge dark. The shop sets both on `<html>` from its
settings (`src/state/settings.ts`, `applySettings`), together with `lang`.

Any subtree can be re-skinned: put both attributes on an element and everything
inside it uses that skin. The library's "all skins" view works this way.

## Utility vocabulary

Tailwind's default colours, fonts, radii, shadows, easings and text sizes are
cleared (`--color-*: initial` and so on), so only KOVAN names exist.

| Group | Utilities |
| --- | --- |
| Colour | `bg-`, `text-`, `border-`, `outline-` and the rest with `ground`, `surface`, `raised`, `line`, `text`, `muted`, `accent`, `on-accent`, `success`, `warning`, `danger`, `info`. |
| Type | `type-display-2xl`, `type-display-xl`, `type-display-lg`, `type-heading`, `type-title`, `type-body-lg`, `type-body`, `type-small`, `type-caption`, `type-mono`; `display-case`; `font-display`, `font-body`, `font-mono`. |
| Spacing | Steps `1`, `2`, `3`, `4`, `6`, `8`, `12`, `16`, `24`, `32` in `p-`, `m-`, `gap-` and the rest. |
| Radius | `rounded-skin` (the skin's own corner), `rounded-none`, `rounded-sm`, `rounded-md`, `rounded-lg`, `rounded-pill`. |
| Border width | `border-skin`, `border-hairline`, `border-strong`, `border-focus`; per side `border-{t,b,l,r}-{skin,strong,hairline}`. Matching `outline-*` and `outline-offset-*`. |
| Elevation | `shadow-1`, `shadow-2`, `shadow-3`, `shadow-glow`. |
| Motion | `motion-strike`, `motion-drop`, `motion-heat`, `motion-cool` (duration and easing together); `duration-instant`, `-quick`, `-base`, `-slow`, `-heavy`, `-cool`; `ease-strike`, `ease-drop`, `ease-heat`, `ease-cool`. |
| Layers | `z-sticky`, `z-header`, `z-demobar`, `z-drawer`, `z-modal`, `z-toast`, `z-tooltip`. |
| Breakpoints | `sm` 30rem, `md` 48rem, `lg` 64rem, `xl` 80rem, `2xl` 96rem. |
| Focus | `focus-ring`: an accent outline of `ds-border-focus` width with `ds-border-focus-offset` gap, on `:focus-visible` only. |
| Skin variants | `skin-forge:`, `skin-paper:`, `skin-pop:` apply a class only inside that skin. |

## Adding a skin

1. Copy `skins/forge.json` to `skins/<id>.json`. Set `id`, `name`, `note`,
   `modes`, `motion` and `imagery`.
2. Give every colour role a value for each mode you list. Keep text roles at
   WCAG AA contrast on `ground`, `surface` and `raised` (see
   [docs/accessibility.md](docs/accessibility.md)).
3. Set the font families, `ds-display-case`, `ds-radius` and `ds-border`. A new
   font family also needs its faces in `fonts.css` / `src/fonts.ts` and the
   package in the app.
4. Run `npm run tokens` in `UILayout/shop`. Fix any missing or unknown token it
   reports.
5. Add a `@custom-variant skin-<id>` line to `theme.css` if components need
   skin-specific classes, and add the skin to the shop's skin setting and the
   library page.

## Adding a component

1. Put it in the `src/components/<Area>.tsx` file of its area, or start a new
   area file if none fits.
2. Style it only with the utilities above. No hex or `rgb()` colours, no
   arbitrary values (`w-[13px]`, `bg-(--x)`), no inline `style`.
3. Take all visible text as props (labels, hints, button names). Components hold
   no copy, so the app can pass English or Polish.
4. Meet the commitments in [docs/accessibility.md](docs/accessibility.md):
   44 px targets, `focus-ring`, a label for every control, status not by colour
   alone, reduced motion respected.
5. Add a specimen to the library page in the shop (`src/features/library/`) and
   a line to [docs/components.md](docs/components.md).

## Rules

- **Tokens only.** App code and components use the utility vocabulary. The
  shop's `tests/no-raw-styles.test.ts` fails on raw colours (`#abc`, `rgb()`,
  `oklch()` and the rest), arbitrary-value utilities (`x-[...]`, `x-(--...)`,
  arbitrary variants and properties, `/[...]` modifiers) and inline styles
  (`style=`, `.style.x =`, `style.setProperty`).
- **No fake photographs.** Product imagery is an `ImageSlot` placeholder (a
  silhouette of the product's shape) or the procedural 3D model in `Viewer3D`. A
  real glTF/GLB model can be dropped in; see
  [docs/patterns.md](docs/patterns.md).
- **No copy in components.** Text comes in through props.

Swarog Admin is the operator portal of one Swarog deployment: one studio, one isolated install, one operator team. It is an ops tool in the line of Linear, Grafana and Retool: dense, quiet, and built so that whatever needs attention is visible at a glance. There is no marketing surface, no tenant switcher and no decoration.

The portal knows nothing about game domains. Every screen is assembled from **panel primitives** that modules contribute through named **extension points**. Each panel loads, lags or fails on its own. Design every new screen from the primitives below; if one is missing, add it here first.

## Content fundamentals

- **Write from the operator's side.** Name things by what the operator manages: "Locks", "Mail outbox", "API keys", not "LockService" or "outbox rows".
- **Sentence case everywhere**: page titles, panel titles, buttons, menu items. Section labels (sidebar sections, timeline day dividers, menu group headers) are the only uppercase text, and they get it from CSS (`nav-title`, `tl-day`, `menu-group`; type style `ts-section-label`).
- **Buttons say exactly what happens**: "Force unlock", "Revoke key", "Skip and resume". The toast confirms in the past tense: "Lock released", "Key revoked".
- **Confirmation titles are questions**: "Force unlock this file?", "Revoke horde-agents?".
- **Errors name the module and the next step**: "wallet module unavailable", then the detail ("wallet-svc did not answer within 2 s. The rest of this page is unaffected.") and a Retry. Never "Something went wrong".
- **Identifiers stay verbatim and in mono**: `c41f9e2`, `ak_c4a8`, `lorehub.branch.pushed`, `0 7 * * *`. Entity references are written `kind:id`: `user:7f3a9c21`, `repository:ashfall-game`, `apikey:ak_9f2c`.
- **Numbers carry units**: "13.29 TB", "lag 273", "p99 38 ms", "held 22 d". Use tabular figures in every column of digits.
- **No emoji, no exclamation marks, no filler stats.**

## Visual foundations

Calm, precise and dense, on black. A developer tool that feels made of objects: solid panels resting on a dark ground lit by a few soft pools of light, real glass for the chrome and everything that floats, one monochrome accent. Refined in the line of Linear and Raycast: no skeuomorphism, no neon.

**Color.** Neutral greys with no blue tint, and no purple, violet or indigo anywhere. The accent is monochrome: `accent` is near-white in dark and near-black in light, so the primary button is a white button with black text in dark and the mirror in light; `accent-soft` and `selected` are neutral tints, and `accent-fg` (links, the active nav label) is the strongest text color. Because the accent has no hue, plain links inside running text (paragraphs, list items, modal bodies, help, banners, comments) carry a quiet underline; links in tables, crumbs and lists underline on hover. Text selection is a 26% accent tint. Four status hues keep their meaning and are never decoration: `ok` (running, sent, active), `warn` (degraded, lagging, retrying, stale), `err` (down, failed, paused, destructive), `info` (pending, read-only). Each status appears as text on its `*-soft` fill or as a solid dot or bar, always with a word or icon too. Charts lead with `chart-1`, an ember orange kept apart from info blue and ok green, and `chart-2` teal. Text uses `text` / `text-2` / `text-3`; every pair meets 4.5:1 and `control-border` holds 3:1 against every surface it sits on, in both themes, the worst-case floating glass included. `text-3` never goes on a soft status fill.

**Themes.** Dark is the flagship; light is a full second palette, not an inversion. Dark steps by clear elevation levels on neutral black: `bg-sunken` #000 < `bg` #070708 < `panel` #0e0e10 (lit to `panel-top` #151518) < `panel-2` < `hover` < `selected`. Light runs the same ladder from `bg` #f3f3f5 up to white panels. In dark, labels on the accent and on the danger fill are dark (`accent-text`, `on-err`).

**Type.** Inter (the woff2 files live in `fonts/`, weights 400/500–600/700, with a system sans fallback). The design-system frame loads them from `tokens.json`; `tokens.css` carries no `@font-face`, because the portal, admin and accounts binaries compile it in and serve no font routes yet, so those surfaces use Inter only where it is available and otherwise the system sans. Base 14px (`ts-body`, 14/20). Hierarchy: KPI value 24/30, page and entity title 20/28, modal title 16/22, panel title 14/20 semibold, body 14/20, tables 13.5/20 (`ts-table`), metadata 12.5/18 (`ts-meta`), labels 12/16 (`ts-label`), section labels 11.5/16 uppercase (`ts-section-label`). Titles take a slight negative tracking. Mono (`ts-mono`, `ts-tag`, 12.5px) is for identifiers only: hashes, branches, keys, topics, paths.

**Spacing and density.** A 4px scale (`space-1` … `space-8`). Controls are 34px tall (`control-height`), small controls 28px (`control-height-sm`). Table rows are 40px (`row-height`) in both products, with 16px cell padding and 36px headers. Panels pad 16px (head 12px 16px), sit 16px apart, and the page gutter is 24px (`space-6`); 16px/14px on phone. Lists inside panels (timeline, file tree, merge checks, comments) use 16–18px side padding to line up with the panel head.

**Ambient ground.** Behind the frame, fixed to the viewport, the body carries three large, soft, low-saturation light pools on `bg`: `ambient-1` cool slate top left, `ambient-2` warm ember top right, `ambient-3` grey teal at the bottom. They are never purple. They are what the glass blurs, and they show in the gaps between panels and in the frame gutters.

**Surfaces and depth.** Everything sits on one of four levels:
- *Sunken*: `bg-sunken` wells (code blocks, merge commands) and controls you type into (inputs, selects, the search trigger, toggle and bar tracks) take `shadow-inset`. File-tree heads and diff thread rows are flat `bg-sunken` strips.
- *Resting*: panels, merge boxes and comment threads fade from `panel-top` down to `panel`, with a 1px inner top highlight (`edge-highlight`), a `border` hairline, `radius-lg` and `shadow-panel`. Panels are never glass, so tables, code and diffs inside them stay calm. KPI tiles are panels; the entity and repository header adds two faint ambient glows and the top highlight. Diff files rest flat on `panel` with `shadow-panel` and a lit head strip.
- *Raised*: buttons, filter chips, the ref picker and the pressed width-switch segment are lit the same way (gradient, top highlight, `shadow-raise`); pressing a button sinks it (`shadow-inset`, a half-pixel drop). The primary and danger buttons are lit fills of `accent` and `err`.
- *Floating*: the glass layers below, with `shadow-pop`, clearly deeper than `shadow-panel`, so they read as lying above the panels.

Controls use `control-border`. Keyboard focus is a solid 2px `accent` outline offset 2px; a focused input, select or textarea turns its border `accent` and gets a 3px `focus-ring` halo.

**Glass.** Glass is for chrome and for what floats, and it is real: translucent fills over a backdrop blur (`glass-blur`, `blur(22px) saturate(1.6)`), a `glass-border` hairline and a lit top edge.
- The sidebar: `glass` (62–64% opaque) over the ambient pools. Nothing but the pools passes behind it, so it takes no tone.
- The sticky topbar: `glass`, plus `glass-tone`, because page content scrolls under it.
- Menus and dropdowns (the branch menu too), popovers, the search palette, modals and toasts: `glass-float` (85% opaque in dark, 86% in light), `glass-blur`, `glass-tone`, `glass-highlight` and `shadow-pop`. The tablet nav drawer takes the same fill, blur, tone and shadow, with the sidebar's own edge highlight.

`glass-tone` compresses whatever is behind toward the theme before the fill goes on (`brightness(.5)` in dark, `contrast(.5) brightness(1.35)` in light). Contrast is measured against the worst case, a pure white backdrop in dark and pure black in light, after the tone: on the topbar and the floating layers `text-3` is lifted to `text-2` (a local override of the variable), and `text`, `text-2` and `accent-fg` hold 4.5:1 on both; the status hues hold 4.5:1 on the floating layers and appear on the topbar only as dots (3:1). Every control on the topbar has an opaque fill, so its edge is measured against that fill; on the floating glass `control-border` also holds 3:1 against the worst-case backdrop. The topbar's and sidebar's blur sit on a `::before` layer, so menus and popovers that open inside them keep their own glass. Without `backdrop-filter` support every glass layer falls back to a solid fill (`panel`, or `panel-2` for the sidebar).

**Radii.** `radius-sm` 5px for tags, cells and small chips, `radius-item` 6px for controls, nav and menu items, `radius` 8px for icon wells and toasts, `radius-lg` 10px for panels, menus, popovers, diff files and merge boxes, `radius-xl` 14px for modals and the search palette, `radius-pill` for badges, filter chips, toggles and bars.

**Motion.** Short and snappy: `dur-fast` 120ms for hover, press and color changes, `dur` 160ms for toggles, tab underline, modals and toasts, `dur-slow` 180ms for the tablet drawer and page transitions, all on `ease` (`cubic-bezier(.2,0,0,1)`). Menus, popovers, the palette and modals open with a 4px fade-and-rise; nothing else animates in. Page-to-page navigation uses cross-document View Transitions (`@view-transition { navigation: auto; }`). Under `prefers-reduced-motion: reduce` every animation, transition and view transition is turned off; the skeleton shimmer stops.

**Layout and frame.** The frame — a 240px glass sidebar (`sidebar-width`) plus a 52px sticky glass topbar (`topbar-height`) and the content — is one centered block over the ambient ground. Its width is global and set once on `<html>` with `data-width`: `standard` (default, `frame-standard` 1440px), `wide` (`frame-wide` 1920px) or `full` (no limit). The `WidthSwitch` segmented control belongs in the topbar; placing it on each page and persisting the choice (a cookie) is page wiring, outside this system. Every page uses the same width — no page, diff, code or table view widens itself. Content is a grid of panels (`g-tiles` for KPI rows, `g-21`, `g-2`, `stack`). Under 1080px the sidebar becomes a floating glass drawer and multi-column grids stack. Wide tables scroll inside their panel, never the page.

## Panel states (owned by the portal, never by a module)

Every primitive renders inside `Panel`, which owns seven states. Modules return data or a typed failure; they never draw their own error UI.

| state | when | looks like |
| --- | --- | --- |
| ok | data returned | the primitive |
| loading | fetch over 150 ms | skeleton bars shaped like the primitive |
| empty | zero items | icon well, title, one line, optional action |
| stale | module slow or flapping, cached copy exists | `warn-soft` banner with the data's age and Refresh; data stays visible; writes disabled if the module is unreachable |
| error | module unavailable, nothing cached | `err-soft` icon well, "<module> module unavailable", detail, Retry for this panel only |
| readonly | module declares no remote writes | `info-soft` banner and a dashed "read-only" chip; read actions stay enabled |
| denied | operator lacks the panel's permission | `warn-soft` lock well naming the permission; nothing is fetched |

## Using this system

Load `tokens.css`, then `components/bundle.css`, then `components/bundle.js`. The bundle needs no framework: it defines `window.Swarog` (also `window.UI`), whose primitives are functions that **return HTML strings**. Insert them with `innerHTML`:

```js
root.innerHTML = Swarog.Panel({ title: "Open locks", flush: true,
  c: { module: "lorehub", point: "page", prim: "DataTable" },
  body: Swarog.DataTable({ cols: [{ label: "File" }, { label: "Owner" }], rows: [["Hub.umap", "sam.o"]] }) });
```

Pass `c: { module, point, prim }` on every contributed fragment. It feeds the annotation layer (`Annotation`): with `document.body.classList.add("annot")` each fragment is outlined in its module's color and labelled with module, extension point and primitive. Set the panel state with `state` (`"loading"`, `"empty"`, `"stale"`, `"error"`, `"denied"`) or `readonly: true`.

Status badges come only from `Swarog.status(value)`, so one value always gets one tone. Icons come from `Swarog.icon(name)`: a 1.6px-stroke line set drawn inline at 16px with `currentColor` (home, users, repo, lock, unlock, shield, server, activity, chart, key, mail, clock, sliders, list, zap, coins, search, bell, alert, info, check, x, more, refresh, branch, trash, edit, ban, gift, send and more). No icon font, no emoji.

## Brand mark

There is no logo file. The portal shows a typographic monogram: a 24px `radius` square in `text` with a bold "S" in `bg`, beside "Swarog Admin" and the deployment id in mono (`emberline-prod`).


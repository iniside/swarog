# Restyle rollout: width switch, toast, Inter font, deploy

Status: done

Owner go: 2026-12-15 ("ok zaczynaj"). The design-system restyle (commits 65bcfd4a, 91d80c55, 9ad35f42,
f531ed16, bf036b38) already reaches the admin (`core/admin/src/assets.rs:7-8`), the accounts login pages
(`modules/accounts/src/web/mod.rs:46-47`) and the LoreHub portal (`portal/src/assets.rs:13-14`) through
`include_str!`; no class was removed. This plan wires what the restyle left to the consumers and deploys.

Owner decision (2026-12-15): one global width for every page, chosen by a Standard / Wide / Full switch; no page
widens itself (`UILayout/design-system/components/WidthSwitch/README.md`).

Invariants: no new feature beyond the switch, no copy change, no class rename, no design-system CSS edit
(`tokens.json`, `tokens.css`, `bundle.css` stay as Claude Design wrote them). No schema or gateway-op change.

### Step 1: width switch and toast [sonnet, mockup-implementer]

- Markup, exactly the WidthSwitch preview's: `div.width-switch[role=group][aria-label="Page width"]` with three
  `button[type=button][data-w=standard|wide|full][aria-pressed]` labelled Standard, Wide, Full.
- Admin: the switch sits in the topbar of `core/admin/src/templates/shell.html.tmpl` right before the theme button.
  `core/admin/src/admin.js` (loaded in head without defer) sets `document.documentElement` `data-width` from
  localStorage key `swg.width` at load, next to the theme (`admin.js:5-15`), and handles a click on a
  `.width-switch button` in the delegated click handler (`admin.js:483` pattern): sets the attribute, stores it,
  updates `aria-pressed`. A missing or unknown stored value means standard. The mockup topbar
  (`UILayout/redesign/assets/registry.js:166-175`) gets the same switch before its theme button.
- Portal: `UILayout/portal/assets/boot.js` (served as `/assets/boot.js`, also used by the portal mockups) sets
  `data-width` from localStorage key `lore.width` at its top, next to the theme, and at DOMContentLoaded inserts the
  switch into `.topbar` before the theme button it already inserts, with the same click behaviour. The portal pages
  load boot.js without `defer` so theme and width apply before first paint: `portal/src/templates/shell.html`,
  `sign-in.html`, `finishing-sign-in.html`; update the assertion at `portal/src/auth/tests.rs:357`.
- Toast: `core/admin/src/templates/primitives.html.tmpl:172` drops its inline look for the design system's
  `.toast` (`bundle.css:346`); keep only what `.toast` does not set.

### Step 2: self-hosted Inter [sonnet, mockup-implementer]

- New `UILayout/design-system/fonts.css`: three `@font-face` rules for Inter 400/500/700, `font-display: swap`,
  `url("fonts/Inter-*.woff2")` relative to the stylesheet, the family name `--font-sans` uses.
- Each app serves `fonts.css` and the three `.woff2` (`font/woff2`, `include_bytes!`) under its asset prefix, so the
  relative URL resolves: admin `/admin/assets/` (`core/admin/src/assets.rs`, `session.rs:85-87`), portal
  `/assets/` (`portal/src/assets.rs`), accounts `/accounts/oidc/assets/` (`modules/accounts/src/web/mod.rs:288-289`).
  Every page head that links `tokens.css` links `fonts.css` first; the mockup pages may link
  `../design-system/fonts.css` too.

### Step 3: review [core-reviewer]

One pass over the cumulative diff of steps 1-2.

### Step 4: deploy to the Hetzner host [inline, main session]

Whole-tree `git archive HEAD` to `/opt/swarog-src`, build `swarog` with the host's `SWAROG_FEATURES` and the portal,
back up the binaries as `.prev`, restart `swarog` then `swarog-portal`, check both pages answer.

Outcome: steps 1-2 landed as f0cb458f and 625b27be, the review fix as 5bf4ba96; deployed 2026-12-15 16:12 host time
(server and portal built from 5bf4ba96, both active, fonts and boot.js served).

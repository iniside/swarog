# Accessibility

KOVAN targets WCAG 2.1 AA. This page lists the commitments and how the
components meet them. Components hold no copy; every accessible name, hint and
announcement is a prop, so the app is responsible for passing good text in both
languages.

## Contrast

- Text roles (`text`, `muted`, `accent`, `success`, `warning`, `danger`, `info`,
  `on-accent` on `accent`) meet AA contrast (4.5:1 for body text, 3:1 for large
  text) on `ground`, `surface` and `raised`, in every skin and in both modes.
  Each skin file sets a separate `dark` and `light` value for this reason; the
  light accent is darker than the dark one (Forge: `#B93A08` light,
  `#FF5A1F` dark).
- **Known limit:** the `line` colour on `ground` is decorative and below 3:1 in
  the skins. A control is therefore never identified by its outline alone. Each
  control carries a second cue: a visible label, a fill (`surface` on
  `ground`), an icon, or a change of border to `accent` or `text` on hover,
  focus and selection (`has-checked:border-accent` on payment methods,
  `aria-invalid:border-danger` on fields, plus the error text).
- When you add a skin, check every text role against all three surfaces in both
  modes before you ship it.

## Target size

- Interactive targets are at least 44 by 44 px: `Button` `md` (`min-h-11`),
  fields (`min-h-11`), accordion summaries, the 3D viewer controls
  (`min-h-11 min-w-11`), the close button of a source mark.
- **Exceptions:** `Button size="sm"` is 36 px (`min-h-9`) and `Chip` is 36 px.
  They are used only inside dense rows (filters, list toolbars, inline choices)
  where the row itself gives spacing. Do not use them as the main action of a
  page or a dialog.

## Visible focus

- Every focusable part uses the `focus-ring` utility: a 2 px accent outline with
  a 2 px offset, on `:focus-visible` only, so mouse clicks do not show it.
- Where the real input is visually hidden (payment method cards), the wrapping
  label shows the ring with `has-focus-visible:`.
- Headings that receive focus after a route change (`h1`, `h2`, `h3` with
  `tabindex="-1"`) show no outline, because they are not controls.

## Keyboard patterns

| Component type | Keyboard |
| --- | --- |
| `Modal`, `Drawer` | Opening moves focus to the first focusable element in the dialog. Tab and Shift+Tab wrap inside it (focus trap). Escape closes. On close, focus returns to the element that opened it. Page scroll is locked while open. `role="dialog"`, `aria-modal="true"`, labelled by its title. |
| `Popover` | Escape closes and returns focus to the trigger (the `ignore` element). Clicks outside close it; clicks on `ignore` elements do not. |
| `Tooltip` | Shows on hover and on focus; Escape hides it. Never holds the only copy of important text. |
| `Tabs`, `TabStrip` | `role="tablist"`/`tab`/`tabpanel` with `aria-selected`. Left and Right arrows move between tabs (`TabStrip` also Home and End). The panel is focusable (`tabIndex={0}`). |
| `Accordion` | Native `<details>`/`<summary>`: Enter or Space toggles. |
| Radio groups (`Radio`, `PaymentMethodPicker`, the locker list, `Segmented`) | Native radio inputs inside a `fieldset` with a `legend`: Tab enters the group, arrows move the choice. |
| `MegaMenu` | The trigger has `aria-expanded`. Arrow Down on the trigger opens the menu and focuses its first link. Up and Down arrows move between links and wrap. Escape closes and returns focus to the trigger. |
| State picker (demo bar, `src/app/shell/StatePicker.tsx`) | Opens with focus in the search field. Arrow Down moves from the field into the list; Up and Down move through it, Up from the first option returns to the field; Home and End jump; Enter in the field picks the first match. |
| Map and locker list (`MapFrame`) | Each pin is a button with `aria-pressed` inside a labelled group, so the map is usable by Tab and Enter. Where the map picks a locker, the checkout also lists the lockers as radio inputs, which is the main way to choose. |
| `Viewer3D` | The canvas area is focusable. Left and Right arrows turn the model, Up and Down tilt it (Shift turns further), `+`/`=` zooms in, `-`/`_` zooms out, Home or `0` resets. Zoom in, zoom out and reset are also buttons with labels. |
| `Stepper` | Up and Down arrows change the value; Escape restores it. |
| `ProofTicker` | A pause button (`aria-pressed`) stops the rotation. |

## Live regions

- **Toasts:** the toast stack is an `aria-live="polite"` region and each toast
  is `role="status"`. A toast with an action (undo) stays long enough to reach
  it with the keyboard (`ttlMs`).
- **Countdown:** `ReservationBar` does not announce every second. A hidden
  polite region speaks only when the time crosses a threshold: 5 minutes left,
  1 minute left and expired.
- **Streaming agent text:** `ChatConversation` is `role="log"` with
  `aria-live="polite"` and `aria-relevant="additions"`. `StreamedText` shows the
  text as it streams but the full message is read once, not word by word.
  `Thinking` is `role="status"`.
- **Values that change in place:** the quantity (`QuantityControl`), slider
  value, configured price (`PriceLines`), free shipping message, rule list,
  copy feedback and helpful counts are polite live regions. Payment outcome
  (`ConfirmSeal`) is `role="status"`.
- Errors that must interrupt (stepper error) use `role="alert"`.

## Reduced motion

With `prefers-reduced-motion: reduce`:

- Every `ds-duration-*` and `ds-transition-*` token becomes `1ms`, so all
  transitions in every skin end at once (set in `tokens.css`).
- The 3D viewer renders a still model and does not spin.
- Overlays (`Modal`, `Drawer`) appear without the slide and drop.
- Streaming text and thinking delays in the shop are reduced-motion safe
  (`useStream`, `useThinking` in `src/features/agent/useStream.ts`).
- The glow (`motion-heat`, `motion-cool`) does not animate.

## Forms

- Every field has a visible label (`label` prop). `hideLabel` hides it
  visually only, for a field whose purpose is clear from its context (search).
- Hints and errors are tied to the field with `aria-describedby`; an error sets
  `aria-invalid` and turns the border to `danger`, and always has text.
- Errors show when a field loses focus (`onBlur`, as in `AddressForm`) and on
  submit. On a failed submit, focus moves to the first invalid field.
- Address fields set `autocomplete` values, so browsers can fill them.
- Related choices are grouped in a `fieldset` with a `legend`.

## Language

- The shop sets `lang` on `<html>` to `en` or `pl` together with the skin and
  mode (`applySettings` in `src/state/settings.ts`).
- All copy exists in English and Polish. Polish copy addresses the customer in a
  gender-neutral way.
- Numbers, prices and dates are formatted with `Intl` for `en-GB` or `pl-PL`.

## Route changes

- After a client-side navigation, the page scrolls to the top and focus moves to
  the page's `h1` inside `#main` (`src/app/shell/RouteEffects.tsx`). If the
  heading renders later (data still loading), it waits up to 4 seconds for it.
  The first load keeps the browser's normal focus.

## Status never by colour alone

- `StatusPill`, `StockIndicator`, `InvoiceStatus`, `Badge`, `Banner` and
  `ConfirmSeal` always carry a text label; the colour and dot repeat it.
- `Banner` shows a tone icon by default.
- `RuleList` names each rule as met or missing with text (`metLabel`,
  `missingLabel`), not only a tick colour.
- Scores and meters (`ScoreBar`, `Progress`, `CreditMeter`, `BudgetMeter`) show
  the number as text beside the bar.
- Selected states use `aria-pressed`, `aria-selected` or `checked` as well as
  the accent colour.

# Product patterns

How the components are put together in the shop. Paths starting with `src/`
are in `UILayout/shop` unless they say otherwise.

## Loading, empty and error states

- Every view that loads data goes through `StateView` (`src/app/StateView.tsx`):
  `state` (the async result), `skeleton`, `children(data)` and `reload`. It
  shows the skeleton while loading, an error with a retry that calls `reload`,
  and the content when ready.
- Skeletons match the layout they stand in for, so the page does not jump when
  data arrives. `GridSkeleton({ count })` draws product card shapes; other
  views compose `Skeleton` blocks sized like the real content. A `Skeleton`
  with a `label` is announced as loading.
- Empty states use `Empty` (`title`, `body`, `action`, `illustration`) with an
  `Illustration` scene (`empty-cart`, `no-results`, `no-orders`, `empty-list`).
  An empty state always says what to do next.
- Errors use the `error` or `offline` scene, say what happened in plain words
  and offer a retry. `NotFound` is the 404 page.

## Optimistic actions with undo

- Reversible actions (add to cart, remove a line, swap an item, change a
  limit) apply at once and confirm with a toast. The toast carries the undo:
  `toast({ title, tone, actionLabel: undo, onAction })` through `useToast()`.
- The undo restores the state from before the action. It does not ask again.
- An action that cannot be undone (pay, delete an account) asks first and uses
  the `danger` or `primary` button with clear text. It does not get an undo
  toast.

## The reservation countdown

- When checkout starts, stock is held for a fixed time. `ReservationBar` shows
  the time left from `startedAt` to `endsAt`.
- Under `warnUnderMs` (5 minutes by default) it switches to the warning tone and
  can show `warnSlot` (for example "extend").
- At expiry it shows `expiredLabel` and calls `onExpire`; the app releases the
  hold and tells the customer what changed.
- Screen readers hear it only at 5 minutes, 1 minute and expiry (see
  [accessibility.md](accessibility.md)).

## Pending until confirmed

- A payment is not paid when the customer returns from the provider. It is paid
  when the backend confirms it. `ConfirmSeal` shows `waiting` until then, then
  `confirmed` or `failed`.
- The provider's own step is wrapped in `ProviderFrame`, so it reads as another
  party's page, not as the shop.
- The order page never shows "paid" from the client's own guess. A failed
  payment keeps the order and offers to pay again.

## Agent output

- Everything an agent writes sits in an `AgentBlock` (or a `ChatCard` in the
  chat), with a visible title and badge, so it is never mistaken for shop copy
  or a human answer. `Thinking` shows while it works.
- Claims point to their sources. `SourceCitation` shows the passage and, on
  `onOpen`, the page scrolls to the `SourceFrame` that holds it and marks it;
  the mark has a clear button. Search results explain their rank with
  `ReasonCard`, `ScoreBar` and `RetrievalTrace`.
- Actions are visible and reversible. Each thing the agent does is listed in
  `ActionLog` with an undo per item (`ActionLogItem`), and each change it makes
  to the cart or a limit raises an undo toast.
- The person confirms payment. An agent can fill a cart and propose a checkout,
  but placing and paying the order is a human step. Agent purchases over a
  limit wait in an `ApprovalCard`.

## "Under the hood"

- The demo can show the backend at work. When the "Under the hood" setting is
  on (`hood` in `src/state/settings.ts`, hosted by
  `src/features/hood/HoodHost.tsx`), `HoodMarker` outlines the parts of the
  page each backend system serves, and an `EventCard` appears for each platform
  event the action caused: its name, a plain-words line, source, destination
  and the path through `SystemDiagram`, with the payload on request.
- An event that the Swarog backend does not emit yet is marked `proposed: true`
  and shows a warning badge with the "planned" / proposed label. Components that
  serve capabilities the backend does not have yet are marked **Proposed** in
  [components.md](components.md).

## B2C and B2B prices

- Catalog prices are stored gross, with the product's `vat_rate`.
- A consumer (B2C) sees the gross price only.
- A business buyer (B2B) sees the net price first and the gross price beside
  it, passed as `Price`'s `secondary`. The configurator total and the bundle and
  cart totals follow the same rule. Invoices group net amounts by VAT rate.
- `Price` also shows `reduction` when a price is reduced: the lowest price of
  the 30 days before the reduction, struck through and labelled as that. A
  percentage is counted from it and rounded down; at 0 there is none.

## Bilingual text

- All copy exists in English and Polish. Data carries text as `{ en, pl }`
  (`Text` in `src/api/contract/catalog.ts`); UI copy lives in `src/i18n/` and in
  per-feature `{ en, pl }` text objects read with the app's text hooks.
- Components never contain copy; they take it as props.
- Polish copy is gender-neutral towards the customer. Use impersonal forms or
  forms like "przez ciebie", never "zrobiłaś" / "zrobiłeś".
- Numbers, money and dates are formatted with `Intl` for `en-GB` or `pl-PL`.
  The language is a setting; changing it also sets `lang` on `<html>`.

## Demo bar and demo states

- The `DemoBar` sits above the shop header (`z-demobar`) and says the shop is a
  demo (`DemoTag`). It holds the demo controls in `DemoControlGroup`s: skin,
  mode, language, "Under the hood", and the state picker.
- The state picker (`src/app/shell/StatePicker.tsx`) jumps to any prepared demo
  state (an empty cart, a failed payment, an order with an issue, a B2B buyer
  and so on), grouped and searchable in both languages.
- `DemoStrip` carries a caption under the bar when a guided demo plays.
- Demo state is mock data; nothing in the demo reaches a real payment provider
  or a real person.

## Placeholders instead of photos

- The shop uses no photographs. Product imagery is an `ImageSlot`: a silhouette
  of the product's `shape` (`knife`, `pan`, `axe`, `tool`, `hook`, `candle`,
  `bottle`, or `neutral` when the kind is unknown) in the chosen `ratio`, with real `alt` text. `lit` adds the skin's
  glow to the one element being acted on.
- Empty and error states use `Illustration` line art.
- A real photograph would make the demo look like a real catalog of real goods;
  the placeholder keeps it honest and themeable in every skin.

## The 3D viewer

- `Viewer3D` renders the product in WebGL. By default the model is
  procedural: built in code from the product's `shape`
  (`shop-design-system/src/three/procedural.ts`), coloured from the skin
  palette, with the chosen `wood`, `finish` and engraving.
- **Drop-in models.** A product family can carry a glTF/GLB model. The URL goes
  in the `model` field of the family in
  `UILayout/shop/src/api/mock/seed/catalog.ts`. Today that file imports
  `shop-design-system/src/three/models/chef-knife.gltf` with `?url` and maps it
  by family id in `const models` (`{ 'chef-210': chefKnife }`); add an import
  and an entry there for another family. The field is `model?: string` in
  `src/api/contract/catalog.ts`, and the product page passes it to
  `Viewer3D`'s `model` prop.
- **Fallbacks.** While the file loads, and if it fails to load or parse, the
  viewer shows the procedural model; a failed model is not retried for that
  view. If WebGL is missing or the scene itself fails, the viewer shows an
  `ImageSlot` with the `unavailable` caption.
- With reduced motion the model is still and does not spin. Keyboard and button
  controls are listed in [accessibility.md](accessibility.md).
